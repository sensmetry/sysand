// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

use std::error::Error;

use assert_cmd::prelude::*;
use camino::{Utf8Path, Utf8PathBuf};
use camino_tempfile::Utf8TempDir;
use indexmap::IndexMap;
use mockito::Matcher;
use predicates::prelude::*;

// pub due to https://github.com/rust-lang/rust/issues/46379
mod common;
pub use common::*;
use sysand_core::{config::local_fs, project::utils::wrapfs, utils::sha256_lowercase_hex};

/// Register a `sysand-index-config.json` 404 mock on `server`.
/// Configured index URLs go through the discovery step, which fetches this
/// URL first. These tests don't exercise the discovery-document path; they
/// just want the client to proceed with `index_root` defaulting to the
/// discovery root (these reads need only `index_root`; `api_root` stays
/// unset).
fn mock_index_config_absent(server: &mut mockito::Server, expected_count: usize) -> mockito::Mock {
    server
        .mock("GET", "/sysand-index-config.json")
        .with_status(404)
        .expect(expected_count)
        .create()
}

/// A project manifest format, for tests that run on both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    ModelToml,
    ProjectJson,
}

impl Kind {
    const ALL: [Self; 2] = [Self::ModelToml, Self::ProjectJson];

    const fn arg(self) -> &'static str {
        match self {
            Self::ModelToml => "model-toml",
            Self::ProjectJson => "project-json",
        }
    }
}

/// `sysand init --kind <kind>` of an SysML project in the existing directory
/// `dir`.
fn init_kind_in(
    dir: &Utf8Path,
    kind: Kind,
    publisher: &str,
    name: &str,
    version: &str,
) -> Result<(), Box<dyn Error>> {
    run_sysand_in(
        dir,
        [
            "init",
            "--kind",
            kind.arg(),
            "--metamodel",
            SYSML,
            "--publisher",
            publisher,
            "--name",
            name,
            "--version",
            version,
            ".",
        ],
        None,
    )?
    .assert()
    .success();
    Ok(())
}

/// [`init_kind_in`] in a fresh temporary directory.
fn init_kind(
    kind: Kind,
    publisher: &str,
    name: &str,
    version: &str,
) -> Result<(Utf8TempDir, Utf8PathBuf), Box<dyn Error>> {
    let (temp_dir, cwd) = new_temp_cwd()?;
    init_kind_in(&cwd, kind, publisher, name, version)?;
    Ok((temp_dir, cwd))
}

#[test]
fn info_basic_in_cwd() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd, _) = cli_init_project_basic("acme", "info-basic", "1.2.3")?;

    let out = run_sysand_in(&cwd, ["info"], None)?;

    out.assert()
        .success()
        .stdout(predicate::str::contains("Name: info-basic"))
        .stdout(predicate::str::contains("Version: 1.2.3"));

    Ok(())
}

#[test]
fn info_prints_every_model_toml_key() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = init_kind(Kind::ModelToml, "acme", "widgets", "1.2.3")?;
    std::fs::write(cwd.join("A.sysml"), "package A;")?;
    std::fs::write(cwd.join("B.sysml"), "package B;")?;
    std::fs::write(
        cwd.join("model.toml"),
        r#"manifest-version = "1.0"

[project]
publisher = "acme"
name = "widgets"
version = "1.2.3"
description = "Widgets."
license = "MIT"
metamodel = "https://www.omg.org/spec/SysML/20250201"
maintainers = ["Ada <ada@example.com>"]
topics = ["parts"]
sources = ["A.sysml", "B.sysml"]

[project.urls]
website = "https://example.com/"
documentation = "https://example.com/docs"
repository = "https://example.com/repo"
"#,
    )?;

    let out = run_sysand_in(&cwd, ["info"], None)?;

    out.assert().success().stdout(
        "Name: widgets\n\
         Publisher: acme\n\
         Description: Widgets.\n\
         Version: 1.2.3\n\
         License: MIT\n\
         Website: https://example.com/\n\
         Maintainer(s): Ada <ada@example.com>\n\
         Topics: parts\n\
         Documentation: https://example.com/docs\n\
         Repository: https://example.com/repo\n\
         Metamodel: https://www.omg.org/spec/SysML/20250201\n\
         Sources: 2 files\n\
         No usages.\n",
    );

    Ok(())
}

#[test]
fn info_prints_every_meta_json_field() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    let zip_path = cwd.join("test.kpar");
    std::fs::write(
        &zip_path,
        kpar_bytes(&[
            (
                "root/.project.json",
                br#"{"name":"info-meta","version":"1.2.3"}"#,
            ),
            (
                "root/.meta.json",
                br#"{
  "index": {"A": "A.sysml", "B": "A.sysml"},
  "created": "2025-01-01T00:00:00Z",
  "metamodel": "https://www.omg.org/spec/SysML/20250201",
  "includesDerived": false,
  "includesImplied": true,
  "checksum": {"A.sysml": {"value": "0000000000000000000000000000000000000000000000000000000000000000", "algorithm": "SHA256"}}
}"#,
            ),
            ("root/A.sysml", b"package A; package B;"),
        ]),
    )?;

    let out = run_sysand_in(&cwd, ["info", "--kpar-path", zip_path.as_str()], None)?;

    out.assert().success().stdout(
        "Name: info-meta\n\
         Version: 1.2.3\n\
         Metamodel: https://www.omg.org/spec/SysML/20250201\n\
         Created: 2025-01-01T00:00:00Z\n\
         Includes derived: false\n\
         Includes implied: true\n\
         Index: 2 symbols\n\
         Checksums: 1 file\n\
         No usages.\n",
    );

    Ok(())
}

#[test]
/// Json fixture: the setup uses `sysand add` or an `info` write verb.
fn info_prints_all_usage_types() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = init_kind(Kind::ProjectJson, "pub1", "info-all-usage-types", "1.2.3")?;

    // One usage of each shape: legacy `resource` (with and without a version
    // constraint), `dir`, and `kpar_path`.
    std::fs::write(
        cwd.join(".project.json"),
        r#"{
  "name": "info-all-usage-types",
  "version": "1.2.3",
  "usage": [
    {
      "resource": "urn:kpar:constrained_dep",
      "versionConstraint": "^1.0.0"
    },
    {
      "resource": "urn:kpar:unconstrained_dep"
    },
    {
      "dir": "deps/dir_dep",
      "publisher": "acme",
      "name": "dir_dep"
    },
    {
      "kparPath": "deps/kpar_dep.kpar",
      "publisher": "acme",
      "name": "kpar_dep"
    }
  ]
}
"#,
    )?;

    let out = run_sysand_in(&cwd, ["info"], None)?;

    out.assert()
        .success()
        .stdout(predicate::str::contains("Usages:"))
        .stdout(predicate::str::contains(
            "IRI `urn:kpar:constrained_dep` (^1.0.0)",
        ))
        .stdout(predicate::str::contains("IRI `urn:kpar:unconstrained_dep`"))
        .stdout(predicate::str::contains(
            "`acme/dir_dep` from `deps/dir_dep`",
        ))
        .stdout(predicate::str::contains(
            "`acme/kpar_dep` in `deps/kpar_dep.kpar`",
        ));

    Ok(())
}

fn info_basic(use_iri: bool) -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd, _) = cli_init_project(
        Some("info-basic"),
        "acme",
        Some("info-basic"),
        Some("1.2.3"),
        None,
    )?;

    if !use_iri {
        // FIXME: Relative file IRIs are currently not supported because
        // according to https://datatracker.ietf.org/doc/html/rfc8089:
        //
        // > The path component represents the absolute path to the file in the
        // > file system.
        //
        // We could potentially allow relative references here
        // (https://www.rfc-editor.org/rfc/rfc3986#section-4.2). However, this
        // decision would effectively relax the requirement in the KerML 10.3
        // saying that the project is identified by IRI and we need to have a
        // deeper discussion about this.
        let out_relative = {
            let mut args = vec!["info"];
            if use_iri {
                args.extend(["--iri", "file://info-basic"]);
            } else {
                args.extend(["--dir", "info-basic"]);
            }
            run_sysand_in(&cwd, args, None)?
        };

        out_relative
            .assert()
            .success()
            .stdout(predicate::str::contains("Name: info-basic"))
            .stdout(predicate::str::contains("Version: 1.2.3"));
    }

    let project_path: Utf8PathBuf = cwd.join("info-basic");
    let out_absolute = {
        let mut args = vec!["info"];
        #[expect(clippy::branches_sharing_code, reason = "does not compile otherwise")]
        if use_iri {
            let project_path_uri = url::Url::from_file_path(project_path).unwrap().to_string();
            args.extend(["--iri", &project_path_uri]);
            run_sysand_in(&cwd, args, None)?
        } else {
            args.extend(["--dir", project_path.as_str()]);
            run_sysand_in(&cwd, args, None)?
        }
    };

    out_absolute
        .assert()
        .success()
        .stdout(predicate::str::contains("Name: info-basic"))
        .stdout(predicate::str::contains("Version: 1.2.3"));

    Ok(())
}

#[test]
fn info_basic_path_explicit() -> Result<(), Box<dyn Error>> {
    info_basic(false)
}

#[test]
fn info_basic_iri_explicit() -> Result<(), Box<dyn Error>> {
    info_basic(true)
}

/// The positional argument is a `<publisher>/<name>` identifier, never an
/// IRI or a path
#[test]
fn info_positional_is_identifier() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd, _) = cli_init_project(
        Some("info-positional"),
        "acme",
        Some("info-positional"),
        Some("0.0.1"),
        None,
    )?;

    run_sysand_in(&cwd, ["info", "acme/some-project", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "`acme/some-project` (*) was not found",
        ));
    // Only spellings an index can route are accepted
    run_sysand_in(&cwd, ["info", "Foo & Bar/some-project", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "invalid value 'Foo & Bar/some-project' for '[IDENTIFIER]': publisher must be 3-50",
        ));

    for invalid_identifier in [
        "name",
        "urn:kpar:test",
        "info-positional",
        "c:/foo",
        "a/b/c",
    ] {
        run_sysand_in(&cwd, ["info", invalid_identifier], None)?
            .assert()
            .failure()
            .stderr(predicate::str::contains(format!(
                "invalid value '{invalid_identifier}' for '[IDENTIFIER]'"
            )))
            .stderr(predicate::str::contains(
                "`--dir`, `--kpar-path` or `--iri`",
            ))
            .stderr(predicate::str::contains("`--get <FIELD>`"));
    }

    Ok(())
}

#[test]
fn info_dir_and_kpar_path_are_not_interchangeable() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd, _) = cli_init_project(
        Some("info-kinds"),
        "acme",
        Some("info-kinds"),
        Some("0.0.1"),
        None,
    )?;
    let project = cwd.join("info-kinds");
    let file = project.join("A.sysml");
    std::fs::write(&file, "package A;")?;

    run_sysand_in(&cwd, ["info", "--kpar-path", project.as_str()], None)?
        .assert()
        .failure()
        .stderr(predicate::str::contains("is not a file"))
        .stderr(predicate::str::contains("use `--dir`"));

    run_sysand_in(&cwd, ["info", "--dir", file.as_str()], None)?
        .assert()
        .failure()
        .stderr(predicate::str::contains("is not a directory"))
        .stderr(predicate::str::contains("use `--kpar-path`"));

    Ok(())
}

/// `info --dir` on a directory with no project and no workspace around it
/// says so, rather than suggesting `--dir`.
#[test]
fn info_dir_outside_a_project_says_it_is_not_inside_one() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    std::fs::create_dir(cwd.join("empty"))?;

    run_sysand_in(&cwd, ["info", "--dir", "empty"], None)?
        .assert()
        .failure()
        .stderr(predicate::str::contains("is not inside a project"))
        .stderr(predicate::str::contains("did you mean to use `--dir`").not());

    Ok(())
}

#[test]
fn info_basic_http_url_noauth() -> Result<(), Box<dyn Error>> {
    let mut server = mockito::Server::new();

    let git_mock = server
        .mock("GET", "/info/refs?service=git-upload-pack")
        .with_status(404)
        .expect(1)
        .create();

    let kpar_range_probe = server.mock("HEAD", "/").with_status(404).expect(0).create();

    // One call expected: the resolver tries the URL as a kpar once while
    // resolving it. It is not tried again for the local-cache match, since
    // with nothing installed there is nothing the candidate could match.
    // Pin the count; further reductions would be a resolver-level change.
    let kpar_download_try = server.mock("GET", "/").with_status(404).expect(1).create();

    let info_mock_head = server
        .mock("HEAD", "/.project.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"name":"info_basic_http_url","version":"1.2.3"}"#)
        .expect(1)
        .create();

    let info_mock = server
        .mock("GET", "/.project.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"name":"info_basic_http_url","version":"1.2.3"}"#)
        .expect(2) // TODO: Reduce this to 1
        .create();

    let meta_mock_head = server
        .mock("HEAD", "/.meta.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"index":{},"created":"2000-01-01T00:00:00.123456789Z"}"#)
        .expect(1)
        .create();

    let meta_mock = server
        .mock("GET", "/.meta.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"index":{},"created":"2000-01-01T00:00:00.123456789Z"}"#)
        .expect(2) // TODO: Reduce this to 1
        .create();

    let (_, _, out) = run_sysand(["info", "--iri", &server.url()], None)?;

    out.assert()
        .success()
        .stdout(predicate::str::contains("Name: info_basic_http_url"))
        .stdout(predicate::str::contains("Version: 1.2.3"));

    git_mock.assert();

    info_mock_head.assert();
    meta_mock_head.assert();

    kpar_range_probe.assert();
    kpar_download_try.assert();

    info_mock.assert();
    meta_mock.assert();

    Ok(())
}

#[test]
fn info_basic_http_url_irrelevant_auth() -> Result<(), Box<dyn Error>> {
    let mut server = mockito::Server::new();

    let git_mock = server
        .mock("GET", "/info/refs?service=git-upload-pack")
        .with_status(404)
        .expect(1)
        .create();

    let kpar_range_probe = server.mock("HEAD", "/").with_status(404).expect(0).create();

    let kpar_download_try = server
        .mock("GET", "/")
        .with_status(404)
        // As in the first HTTP test above.
        .expect(1)
        .create();

    let info_mock_head = server
        .mock("HEAD", "/.project.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"name":"info_basic_http_url","version":"1.2.3"}"#)
        .expect(1)
        .create();

    let info_mock = server
        .mock("GET", "/.project.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"name":"info_basic_http_url","version":"1.2.3"}"#)
        .expect(2) // TODO: Reduce this to 1
        .create();

    let meta_mock_head = server
        .mock("HEAD", "/.meta.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"index":{},"created":"2000-01-01T00:00:00.123456789Z"}"#)
        .expect(1)
        .create();

    let meta_mock = server
        .mock("GET", "/.meta.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"index":{},"created":"2000-01-01T00:00:00.123456789Z"}"#)
        .expect(2) // TODO: Reduce this to 1
        .create();

    let (_, _, out) = run_sysand_with(
        ["info", "--iri", &server.url()],
        None,
        &IndexMap::from([
            ("SYSAND_CRED_TEST", "http://irrelevant.example.com:*/**"),
            ("SYSAND_CRED_TEST_BASIC_USER", "user_1234"),
            ("SYSAND_CRED_TEST_BASIC_PASS", "pass_4321"),
        ]),
    )?;

    out.assert()
        .success()
        .stdout(predicate::str::contains("Name: info_basic_http_url"))
        .stdout(predicate::str::contains("Version: 1.2.3"));

    git_mock.assert();

    info_mock_head.assert();
    meta_mock_head.assert();

    kpar_range_probe.assert();
    kpar_download_try.assert();

    info_mock.assert();
    meta_mock.assert();

    Ok(())
}

#[test]
fn info_basic_http_url_auth() -> Result<(), Box<dyn Error>> {
    let mut server = mockito::Server::new();

    let git_mock = server
        .mock("GET", "/info/refs?service=git-upload-pack")
        .match_header("authorization", Matcher::Missing)
        .with_status(404)
        .expect(1)
        .create();

    let kpar_download_try = server
        .mock("GET", "/")
        .match_header("authorization", Matcher::Missing)
        .with_status(404)
        // As in the first HTTP test above.
        .expect(1)
        .create();

    let kpar_download_try_auth = server
        .mock("GET", "/")
        .match_header(
            "authorization",
            Matcher::Exact("Basic dXNlcl8xMjM0OnBhc3NfNDMyMQ==".to_owned()),
        )
        .with_status(404)
        .expect(1)
        .create();

    let info_mock_head = server
        .mock("HEAD", "/.project.json")
        .match_header("authorization", Matcher::Missing)
        .with_status(404)
        .with_header("content-type", "application/json")
        .with_body(r#"{"name":"info_basic_http_url","version":"1.2.3"}"#)
        .expect(1) // TODO: Reduce this
        .create();

    let info_mock_head_auth = server
        .mock("HEAD", "/.project.json")
        .match_header(
            "authorization",
            Matcher::Exact("Basic dXNlcl8xMjM0OnBhc3NfNDMyMQ==".to_owned()),
        )
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"name":"info_basic_http_url","version":"1.2.3"}"#)
        .expect(1) // TODO: Reduce this
        .create();

    let info_mock = server
        .mock("GET", "/.project.json")
        .match_header("authorization", Matcher::Missing)
        .with_status(404)
        .with_header("content-type", "application/json")
        .with_body(r#"{"name":"info_basic_http_url","version":"1.2.3"}"#)
        .expect(2) // TODO: Reduce this to 1
        .create();

    let info_mock_auth = server
        .mock("GET", "/.project.json")
        .match_header(
            "authorization",
            Matcher::Exact("Basic dXNlcl8xMjM0OnBhc3NfNDMyMQ==".to_owned()),
        )
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"name":"info_basic_http_url","version":"1.2.3"}"#)
        .expect(2) // TODO: Reduce this to 1
        .create();

    let meta_mock_head = server
        .mock("HEAD", "/.meta.json")
        .match_header("authorization", Matcher::Missing)
        .with_status(404)
        .with_header("content-type", "application/json")
        .with_body(r#"{"index":{},"created":"2000-01-01T00:00:00.123456789Z"}"#)
        .expect(1)
        .create();

    let meta_mock_head_auth = server
        .mock("HEAD", "/.meta.json")
        .match_header(
            "authorization",
            Matcher::Exact("Basic dXNlcl8xMjM0OnBhc3NfNDMyMQ==".to_owned()),
        )
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"index":{},"created":"2000-01-01T00:00:00.123456789Z"}"#)
        .expect(1)
        .create();

    let meta_mock = server
        .mock("GET", "/.meta.json")
        .with_status(404)
        .match_header("authorization", Matcher::Missing)
        .with_header("content-type", "application/json")
        .with_body(r#"{"index":{},"created":"2000-01-01T00:00:00.123456789Z"}"#)
        .expect(2) // TODO: Reduce this to 1
        .create();

    let meta_mock_auth = server
        .mock("GET", "/.meta.json")
        .with_status(200)
        .match_header(
            "authorization",
            Matcher::Exact("Basic dXNlcl8xMjM0OnBhc3NfNDMyMQ==".to_owned()),
        )
        .with_header("content-type", "application/json")
        .with_body(r#"{"index":{},"created":"2000-01-01T00:00:00.123456789Z"}"#)
        .expect(2) // TODO: Reduce this to 1
        .create();

    let (_, _, out) = run_sysand_with(
        ["info", "--iri", &server.url()],
        None,
        &IndexMap::from([
            ("SYSAND_CRED_TEST", "http://127.0.0.1:*/**"),
            ("SYSAND_CRED_TEST_BASIC_USER", "user_1234"),
            ("SYSAND_CRED_TEST_BASIC_PASS", "pass_4321"),
        ]),
    )?;

    out.assert()
        .success()
        .stdout(predicate::str::contains("Name: info_basic_http_url"))
        .stdout(predicate::str::contains("Version: 1.2.3"));

    git_mock.assert();

    info_mock_head.assert();
    info_mock_head_auth.assert();
    meta_mock_head.assert();
    meta_mock_head_auth.assert();

    kpar_download_try.assert();
    kpar_download_try_auth.assert();

    info_mock.assert();
    info_mock_auth.assert();

    meta_mock.assert();
    meta_mock_auth.assert();

    Ok(())
}

#[test]
fn info_bearer_http_url_auth() -> Result<(), Box<dyn Error>> {
    let mut server = mockito::Server::new();

    let git_mock = server
        .mock("GET", "/info/refs?service=git-upload-pack")
        .match_header("authorization", Matcher::Missing)
        .with_status(404)
        .expect(1)
        .create();

    let kpar_download_try = server
        .mock("GET", "/")
        .match_header("authorization", Matcher::Missing)
        .with_status(404)
        // As in the first HTTP test above.
        .expect(1)
        .create();

    let kpar_download_try_auth = server
        .mock("GET", "/")
        .match_header(
            "authorization",
            Matcher::Exact("Bearer this_is_a_token".to_owned()),
        )
        .with_status(404)
        .expect(1)
        .create();

    let info_mock_head = server
        .mock("HEAD", "/.project.json")
        .match_header("authorization", Matcher::Missing)
        .with_status(404)
        .with_header("content-type", "application/json")
        .with_body(r#"{"name":"info_basic_http_url","version":"1.2.3"}"#)
        .expect(1) // TODO: Reduce this
        .create();

    let info_mock_head_auth = server
        .mock("HEAD", "/.project.json")
        .match_header(
            "authorization",
            Matcher::Exact("Bearer this_is_a_token".to_owned()),
        )
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"name":"info_basic_http_url","version":"1.2.3"}"#)
        .expect(1) // TODO: Reduce this
        .create();

    let info_mock = server
        .mock("GET", "/.project.json")
        .match_header("authorization", Matcher::Missing)
        .with_status(404)
        .with_header("content-type", "application/json")
        .with_body(r#"{"name":"info_basic_http_url","version":"1.2.3"}"#)
        .expect(2) // TODO: Reduce this to 1
        .create();

    let info_mock_auth = server
        .mock("GET", "/.project.json")
        .match_header(
            "authorization",
            Matcher::Exact("Bearer this_is_a_token".to_owned()),
        )
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"name":"info_basic_http_url","version":"1.2.3"}"#)
        .expect(2) // TODO: Reduce this to 1
        .create();

    let meta_mock_head = server
        .mock("HEAD", "/.meta.json")
        .match_header("authorization", Matcher::Missing)
        .with_status(404)
        .with_header("content-type", "application/json")
        .with_body(r#"{"index":{},"created":"2000-01-01T00:00:00.123456789Z"}"#)
        .expect(1)
        .create();

    let meta_mock_head_auth = server
        .mock("HEAD", "/.meta.json")
        .match_header(
            "authorization",
            Matcher::Exact("Bearer this_is_a_token".to_owned()),
        )
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"index":{},"created":"2000-01-01T00:00:00.123456789Z"}"#)
        .expect(1)
        .create();

    let meta_mock = server
        .mock("GET", "/.meta.json")
        .with_status(404)
        .match_header("authorization", Matcher::Missing)
        .with_header("content-type", "application/json")
        .with_body(r#"{"index":{},"created":"2000-01-01T00:00:00.123456789Z"}"#)
        .expect(2) // TODO: Reduce this to 1
        .create();

    let meta_mock_auth = server
        .mock("GET", "/.meta.json")
        .with_status(200)
        .match_header(
            "authorization",
            Matcher::Exact("Bearer this_is_a_token".to_owned()),
        )
        .with_header("content-type", "application/json")
        .with_body(r#"{"index":{},"created":"2000-01-01T00:00:00.123456789Z"}"#)
        .expect(2) // TODO: Reduce this to 1
        .create();

    let (_, _, out) = run_sysand_with(
        ["info", "--iri", &server.url()],
        None,
        &IndexMap::from([
            ("SYSAND_CRED_TEST", "http://127.0.0.1:*/**"),
            ("SYSAND_CRED_TEST_BEARER_TOKEN", "this_is_a_token"),
        ]),
    )?;

    out.assert()
        .success()
        .stdout(predicate::str::contains("Name: info_basic_http_url"))
        .stdout(predicate::str::contains("Version: 1.2.3"));

    git_mock.assert();

    info_mock_head.assert();
    info_mock_head_auth.assert();
    meta_mock_head.assert();
    meta_mock_head_auth.assert();

    kpar_download_try.assert();
    kpar_download_try_auth.assert();

    info_mock.assert();
    info_mock_auth.assert();

    meta_mock.assert();
    meta_mock_auth.assert();

    Ok(())
}

#[test]
fn info_basic_local_kpar() -> Result<(), Box<dyn Error>> {
    let cwd = Utf8TempDir::new()?;
    let zip_path = wrapfs::canonicalize(cwd.path())?.join("test.kpar");

    std::fs::write(
        &zip_path,
        kpar_bytes(&[
            (
                "some_root_dir/.project.json",
                br#"{"name":"info_basic_local_kpar","version":"1.2.3"}"#,
            ),
            (
                "some_root_dir/.meta.json",
                br#"{"index":{},"created":"2000-01-01T00:00:00.123456789Z"}"#,
            ),
        ]),
    )?;

    let (_, _, out) = run_sysand(["info", "--kpar-path", zip_path.as_str()], None)?;
    out.assert()
        .success()
        .stdout(predicate::str::contains("Name: info_basic_local_kpar"))
        .stdout(predicate::str::contains("Version: 1.2.3"));

    Ok(())
}

#[cfg(feature = "alltests")]
#[test]
fn info_basic_file_git() -> Result<(), Box<dyn Error>> {
    let cwd = Utf8TempDir::new()?;

    git_commit_files(
        cwd.path(),
        &[
            (
                ".project.json",
                r#"{"name":"info_basic_file_git","version":"1.2.3"}"#,
            ),
            (
                ".meta.json",
                r#"{"index":{},"created":"2000-01-01T00:00:00Z"}"#,
            ),
        ],
    )?;

    let (_, _, out) = run_sysand(
        [
            "info",
            "--iri",
            url::Url::from_file_path(cwd.path()).unwrap().as_str(),
        ],
        None,
    )?;

    out.assert()
        .success()
        .stdout(predicate::str::contains("Name: info_basic_file_git"))
        .stdout(predicate::str::contains("Version: 1.2.3"));
    Ok(())
}

/// Render a minimal `.project.json` body for the given name/version.
fn project_json_for(name: &str, version: &str) -> String {
    format!(r#"{{"name":"{name}","version":"{version}"}}"#)
}

/// [`project_json_for`] for a project served under a `pkg:sysand` route,
/// which names a publisher the entry has to agree with.
fn project_json_with_publisher_for(publisher: &str, name: &str, version: &str) -> String {
    format!(r#"{{"name":"{name}","publisher":"{publisher}","version":"{version}"}}"#)
}

/// Render a minimal `.meta.json` body. The fixed timestamp keeps any test
/// that hashes the body reproducible.
const TEST_META_JSON_BODY: &str = r#"{"index":{},"created":"2026-01-01T00:00:00.000000000Z"}"#;

/// Build a `versions.json` body advertising a single entry. The kpar digest is a
/// placeholder; `sysand info` never downloads the archive.
fn versions_json_for(version: &str) -> String {
    versions_json_body(&[versions_json_entry_body(
        version,
        42,
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    )])
}

#[test]
fn info_basic_index_url() -> Result<(), Box<dyn Error>> {
    let mut server = mockito::Server::new();
    let config_mock = mock_index_config_absent(&mut server, 2);

    let iri_dir = "/_iri/e837859ce90bb1917c2698a6d62caa5786f67662fd1e35eb320f6e9da96939fe";

    let project_body = project_json_for("info_basic_index_url", "1.2.3");
    let versions_body = versions_json_for("1.2.3");

    let versions_mock = server
        .mock("GET", format!("{iri_dir}/versions.json").as_str())
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(&versions_body)
        .expect(1)
        .create();

    let project_json_mock = server
        .mock("GET", format!("{iri_dir}/1.2.3/.project.json").as_str())
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(&project_body)
        .expect(1)
        .create();

    let meta_json_mock = server
        .mock("GET", format!("{iri_dir}/1.2.3/.meta.json").as_str())
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(TEST_META_JSON_BODY)
        .expect(1)
        .create();

    // `info` reads per-version JSON directly; the kpar endpoint must not fire.
    let kpar_mock = server
        .mock("GET", format!("{iri_dir}/1.2.3/project.kpar").as_str())
        .expect(0)
        .create();

    let (_, _, out) = run_sysand(
        [
            "info",
            "--iri",
            "urn:kpar:info_basic_index_url",
            "--default-index",
            &server.url(),
        ],
        None,
    )?;

    out.assert()
        .success()
        .stdout(predicate::str::contains("Name: info_basic_index_url"))
        .stdout(predicate::str::contains("Version: 1.2.3"));

    versions_mock.assert();
    project_json_mock.assert();
    meta_json_mock.assert();
    kpar_mock.assert();

    // Catch-all for any _iri/<hash>/versions.json we didn't explicitly mock:
    // return 404 so the resolver treats the IRI as absent from this index.
    let missing_versions_mock = server
        .mock(
            "GET",
            Matcher::Regex(r"^/_iri/[a-f0-9]+/versions\.json$".to_owned()),
        )
        .with_status(404)
        .expect(1)
        .create();

    let (_, _, out) = run_sysand(
        [
            "info",
            "--iri",
            "urn:kpar:other",
            "--default-index",
            &server.url(),
        ],
        None,
    )?;

    out.assert().failure().stderr(predicate::str::contains(
        "IRI `urn:kpar:other` was not found: no resolver was able to resolve the project",
    ));
    config_mock.assert();
    missing_versions_mock.assert();

    Ok(())
}

/// Register `versions.json` plus the per-version `.project.json`/`.meta.json`
/// pair for every version of a project served under `project_dir`. `info`
/// reads the per-version JSON of *each* candidate before it picks one, so all
/// of them have to be mocked
fn mock_index_project(
    server: &mut mockito::Server,
    project_dir: &str,
    name: &str,
    versions: &[&str],
) -> Vec<mockito::Mock> {
    let versions_body = versions_json_body(
        &versions
            .iter()
            .map(|version| {
                versions_json_entry_body(
                    version,
                    42,
                    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                )
            })
            .collect::<Vec<_>>(),
    );

    let mut mocks = vec![
        server
            .mock("GET", format!("{project_dir}/versions.json").as_str())
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(&versions_body)
            .expect(1)
            .create(),
    ];

    // The route names the publisher, and an index entry is checked against
    // the identity that found it
    let publisher = project_dir
        .trim_start_matches('/')
        .split('/')
        .next()
        .unwrap();
    for version in versions {
        mocks.push(
            server
                .mock(
                    "GET",
                    format!("{project_dir}/{version}/.project.json").as_str(),
                )
                .with_status(200)
                .with_header("content-type", "application/json")
                .with_body(project_json_with_publisher_for(publisher, name, version))
                .create(),
        );
        mocks.push(
            server
                .mock(
                    "GET",
                    format!("{project_dir}/{version}/.meta.json").as_str(),
                )
                .with_status(200)
                .with_header("content-type", "application/json")
                .with_body(TEST_META_JSON_BODY)
                .create(),
        );
    }

    mocks
}

/// `info` must always describe the latest version, including pre-releases
#[test]
fn info_index_iri_takes_the_highest_version_including_a_prerelease() -> Result<(), Box<dyn Error>> {
    let mut server = mockito::Server::new();
    let config_mock = mock_index_config_absent(&mut server, 1);

    let iri = "urn:kpar:info_index_prerelease";
    let iri_dir = format!("/_iri/{}", sha256_lowercase_hex(iri));
    let mocks = mock_index_project(
        &mut server,
        &iri_dir,
        "info_index_prerelease",
        &["2.0.0-beta.1", "1.0.0"],
    );

    let (_, _, out) = run_sysand(
        ["info", "--iri", iri, "--default-index", &server.url()],
        None,
    )?;

    out.assert()
        .success()
        .stdout(predicate::str::contains("Name: info_index_prerelease"))
        .stdout(predicate::str::contains("Version: 2.0.0-beta.1"));

    config_mock.assert();
    mocks[0].assert();

    Ok(())
}

/// `info` must always describe the latest version, including pre-releases
#[test]
fn info_index_purl_takes_the_highest_version_including_a_prerelease() -> Result<(), Box<dyn Error>>
{
    let mut server = mockito::Server::new();
    let config_mock = mock_index_config_absent(&mut server, 1);

    let mocks = mock_index_project(
        &mut server,
        "/acme/widget",
        "widget",
        &["3.0.0-beta.1", "2.0.0"],
    );

    let (_, _, out) = run_sysand(
        [
            "info",
            "--iri",
            "pkg:sysand/acme/widget",
            "--default-index",
            &server.url(),
        ],
        None,
    )?;

    out.assert()
        .success()
        .stdout(predicate::str::contains("Name: widget"))
        .stdout(predicate::str::contains("Version: 3.0.0-beta.1"));

    config_mock.assert();
    mocks[0].assert();

    Ok(())
}

/// `info <publisher>/<name>` resolves the project as an index usage, in any
/// spelling that normalizes to it, and describes the highest version
#[test]
fn info_index_identifier_takes_the_highest_version_including_a_prerelease()
-> Result<(), Box<dyn Error>> {
    let mut server = mockito::Server::new();
    let config_mock = mock_index_config_absent(&mut server, 1);

    let mocks = mock_index_project(
        &mut server,
        "/acme/widget",
        "widget",
        &["3.0.0-beta.1", "2.0.0"],
    );

    let (_, _, out) = run_sysand(
        ["info", "ACME/Widget", "--default-index", &server.url()],
        None,
    )?;

    out.assert()
        .success()
        .stdout(predicate::str::contains("Name: widget"))
        .stdout(predicate::str::contains("Version: 3.0.0-beta.1"));

    config_mock.assert();
    mocks[0].assert();

    Ok(())
}

/// `info <publisher>/<name>` also finds a project installed in the local
/// environment, without any index
#[test]
fn info_identifier_from_local_env() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd, _) =
        cli_init_project(Some("main"), "acme", Some("main"), Some("0.0.1"), None)?;
    std::fs::create_dir_all(cwd.join("dep"))?;
    // A json dependency is installed into the environment by `add`; a
    // `model.toml` one is referenced in place.
    init_kind_in(
        &cwd.join("dep"),
        Kind::ProjectJson,
        "Acme Labs",
        "My Dep",
        "1.2.0",
    )?;
    let main = cwd.join("main");
    run_sysand_in(&main, ["add", "--dir", "../dep", "--no-index"], None)?
        .assert()
        .success();

    for identifier in ["Acme Labs/My Dep", "acme-labs/my-dep"] {
        run_sysand_in(&main, ["info", identifier, "--no-index"], None)?
            .assert()
            .success()
            .stdout(predicate::str::contains("Name: My Dep"))
            .stdout(predicate::str::contains("Version: 1.2.0"));
    }
    run_sysand_in(
        &main,
        [
            "info",
            "acme-labs/my-dep",
            "--no-index",
            "--get",
            "publisher",
        ],
        None,
    )?
    .assert()
    .success()
    .stdout("Acme Labs\n");

    Ok(())
}

#[test]
fn info_multi_index_url_noauth() -> Result<(), Box<dyn Error>> {
    let mut server = mockito::Server::new();
    let mut server_alt = mockito::Server::new();
    let config_mock = mock_index_config_absent(&mut server, 3);
    let config_mock_alt = mock_index_config_absent(&mut server_alt, 2);

    let iri_dir = "/_iri/f38ace6666fe279c9e856b2a25b14bf0a03b8c23ff1db524acf1afd78f66b042";
    let iri_dir_alt = "/_iri/f0f4203b967855590901dc5c90f525d732015ca10598e333815cc30600874565";

    let project_body = project_json_for("info_multi_index_url", "1.2.3");
    let project_alt_body = project_json_for("info_multi_index_url_alt", "1.2.3");
    let versions_body = versions_json_for("1.2.3");
    let versions_alt_body = versions_json_for("1.2.3");

    let versions_mock = server
        .mock("GET", format!("{iri_dir}/versions.json").as_str())
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(&versions_body)
        .expect(1)
        .create();

    let project_json_mock = server
        .mock("GET", format!("{iri_dir}/1.2.3/.project.json").as_str())
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(&project_body)
        .expect(1)
        .create();

    let meta_json_mock = server
        .mock("GET", format!("{iri_dir}/1.2.3/.meta.json").as_str())
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(TEST_META_JSON_BODY)
        .expect(1)
        .create();

    // `info` reads per-version JSON directly; the kpar endpoint must not fire.
    let kpar_mock = server
        .mock("GET", format!("{iri_dir}/1.2.3/project.kpar").as_str())
        .expect(0)
        .create();

    let versions_alt_mock = server_alt
        .mock("GET", format!("{iri_dir_alt}/versions.json").as_str())
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(&versions_alt_body)
        .expect(1)
        .create();

    let project_json_alt_mock = server_alt
        .mock("GET", format!("{iri_dir_alt}/1.2.3/.project.json").as_str())
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(&project_alt_body)
        .expect(1)
        .create();

    let meta_json_alt_mock = server_alt
        .mock("GET", format!("{iri_dir_alt}/1.2.3/.meta.json").as_str())
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(TEST_META_JSON_BODY)
        .expect(1)
        .create();

    let kpar_alt_mock = server_alt
        .mock("GET", format!("{iri_dir_alt}/1.2.3/project.kpar").as_str())
        .expect(0)
        .create();

    // 404 for IRIs not explicitly mocked: required for the cross-index miss
    // (server hit for `_alt`, server_alt hit for the primary) and for the
    // final "urn:kpar:other" lookup below.
    let server_missing_mock = server
        .mock(
            "GET",
            Matcher::Regex(r"^/_iri/[a-f0-9]+/versions\.json$".to_owned()),
        )
        .with_status(404)
        .expect(2)
        .create();
    let server_alt_missing_mock = server_alt
        .mock(
            "GET",
            Matcher::Regex(r"^/_iri/[a-f0-9]+/versions\.json$".to_owned()),
        )
        .with_status(404)
        .expect(1)
        .create();

    let (_, _, out) = run_sysand(
        [
            "info",
            "--iri",
            "urn:kpar:info_multi_index_url",
            "--index",
            &server.url(),
            "--default-index",
            &server_alt.url(),
        ],
        None,
    )?;

    out.assert()
        .success()
        .stdout(predicate::str::contains("Name: info_multi_index_url"))
        .stdout(predicate::str::contains("Version: 1.2.3"));

    let (_, _, out) = run_sysand(
        [
            "info",
            "--iri",
            "urn:kpar:info_multi_index_url_alt",
            "--index",
            &server.url(),
            "--default-index",
            &server_alt.url(),
        ],
        None,
    )?;

    out.assert()
        .success()
        .stdout(predicate::str::contains("Name: info_multi_index_url_alt"))
        .stdout(predicate::str::contains("Version: 1.2.3"));

    versions_mock.assert();
    project_json_mock.assert();
    meta_json_mock.assert();
    kpar_mock.assert();
    versions_alt_mock.assert();
    project_json_alt_mock.assert();
    meta_json_alt_mock.assert();
    kpar_alt_mock.assert();

    let (_, _, out) = run_sysand(
        [
            "info",
            "--iri",
            "urn:kpar:other",
            "--default-index",
            &server.url(),
        ],
        None,
    )?;

    out.assert().failure().stderr(predicate::str::contains(
        "IRI `urn:kpar:other` was not found: no resolver was able to resolve the project",
    ));
    config_mock.assert();
    config_mock_alt.assert();
    server_missing_mock.assert();
    server_alt_missing_mock.assert();

    Ok(())
}

#[test]
fn info_multi_index_url_auth() -> Result<(), Box<dyn Error>> {
    let mut server = mockito::Server::new();
    let mut server_alt = mockito::Server::new();
    let config_mock = mock_index_config_absent(&mut server, 6);
    let config_mock_alt = mock_index_config_absent(&mut server_alt, 2);

    let iri_dir = "/_iri/f38ace6666fe279c9e856b2a25b14bf0a03b8c23ff1db524acf1afd78f66b042";
    let iri_dir_alt = "/_iri/f0f4203b967855590901dc5c90f525d732015ca10598e333815cc30600874565";
    let basic_auth = "Basic dXNlcl8xMjM0OnBhc3NfNDMyMQ==";

    let project_body = project_json_for("info_multi_index_url", "1.2.3");
    let project_alt_body = project_json_for("info_multi_index_url_alt", "1.2.3");
    let versions_body = versions_json_for("1.2.3");
    let versions_alt_body = versions_json_for("1.2.3");

    let versions_mock = server
        .mock("GET", format!("{iri_dir}/versions.json").as_str())
        .match_header("authorization", Matcher::Missing)
        .with_status(404)
        .expect(1)
        .create();

    let versions_mock_auth = server
        .mock("GET", format!("{iri_dir}/versions.json").as_str())
        .match_header("authorization", Matcher::Exact(basic_auth.to_owned()))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(&versions_body)
        .expect(1)
        .create();

    // Unauthenticated 404 lets the auth policy retry with credentials,
    // as with the versions.json pair above.
    let project_json_mock_404 = server
        .mock("GET", format!("{iri_dir}/1.2.3/.project.json").as_str())
        .match_header("authorization", Matcher::Missing)
        .with_status(404)
        .expect(1)
        .create();

    let project_json_mock_auth = server
        .mock("GET", format!("{iri_dir}/1.2.3/.project.json").as_str())
        .match_header("authorization", Matcher::Exact(basic_auth.to_owned()))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(&project_body)
        .expect(1)
        .create();

    let meta_json_mock_404 = server
        .mock("GET", format!("{iri_dir}/1.2.3/.meta.json").as_str())
        .match_header("authorization", Matcher::Missing)
        .with_status(404)
        .expect(1)
        .create();

    let meta_json_mock_auth = server
        .mock("GET", format!("{iri_dir}/1.2.3/.meta.json").as_str())
        .match_header("authorization", Matcher::Exact(basic_auth.to_owned()))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(TEST_META_JSON_BODY)
        .expect(1)
        .create();

    // expect(0): info reads `.project.json` / `.meta.json` directly and never
    // hits the kpar endpoint, in either auth branch.
    let kpar_mock = server
        .mock("GET", format!("{iri_dir}/1.2.3/project.kpar").as_str())
        .expect(0)
        .create();

    let versions_alt_mock = server_alt
        .mock("GET", format!("{iri_dir_alt}/versions.json").as_str())
        .match_header("authorization", Matcher::Missing)
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(&versions_alt_body)
        .expect(1)
        .create();

    let project_json_alt_mock = server_alt
        .mock("GET", format!("{iri_dir_alt}/1.2.3/.project.json").as_str())
        .match_header("authorization", Matcher::Missing)
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(&project_alt_body)
        .expect(1)
        .create();

    let meta_json_alt_mock = server_alt
        .mock("GET", format!("{iri_dir_alt}/1.2.3/.meta.json").as_str())
        .match_header("authorization", Matcher::Missing)
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(TEST_META_JSON_BODY)
        .expect(1)
        .create();

    let kpar_alt_mock = server_alt
        .mock("GET", format!("{iri_dir_alt}/1.2.3/project.kpar").as_str())
        .expect(0)
        .create();

    // 404 for any other IRI's versions.json, on both servers.
    let server_missing_mock = server
        .mock(
            "GET",
            Matcher::Regex(r"^/_iri/[a-f0-9]+/versions\.json$".to_owned()),
        )
        .with_status(404)
        .expect(4)
        .create();
    let server_alt_missing_mock = server_alt
        .mock(
            "GET",
            Matcher::Regex(r"^/_iri/[a-f0-9]+/versions\.json$".to_owned()),
        )
        .with_status(404)
        .expect(1)
        .create();

    let server_pattern = format!("http://{}/**", server.host_with_port());
    let auth_env = IndexMap::from([
        ("SYSAND_CRED_TEST", server_pattern.as_ref()),
        ("SYSAND_CRED_TEST_BASIC_USER", "user_1234"),
        ("SYSAND_CRED_TEST_BASIC_PASS", "pass_4321"),
    ]);

    let (_, _, out) = run_sysand_with(
        [
            "info",
            "--iri",
            "urn:kpar:info_multi_index_url",
            "--index",
            &server.url(),
            "--default-index",
            &server_alt.url(),
        ],
        None,
        &auth_env,
    )?;

    versions_mock.assert();
    versions_mock_auth.assert();
    project_json_mock_404.assert();
    project_json_mock_auth.assert();
    meta_json_mock_404.assert();
    meta_json_mock_auth.assert();
    kpar_mock.assert();

    out.assert()
        .success()
        .stdout(predicate::str::contains("Name: info_multi_index_url"))
        .stdout(predicate::str::contains("Version: 1.2.3"));

    let (_, _, out) = run_sysand_with(
        [
            "info",
            "--iri",
            "urn:kpar:info_multi_index_url_alt",
            "--index",
            &server.url(),
            "--default-index",
            &server_alt.url(),
        ],
        None,
        &auth_env,
    )?;

    out.assert()
        .success()
        .stdout(predicate::str::contains("Name: info_multi_index_url_alt"))
        .stdout(predicate::str::contains("Version: 1.2.3"));

    versions_alt_mock.assert();
    project_json_alt_mock.assert();
    meta_json_alt_mock.assert();
    kpar_alt_mock.assert();

    let (_, _, out) = run_sysand_with(
        [
            "info",
            "--iri",
            "urn:kpar:other",
            "--default-index",
            &server.url(),
        ],
        None,
        &auth_env,
    )?;

    out.assert().failure().stderr(predicate::str::contains(
        "IRI `urn:kpar:other` was not found: no resolver was able to resolve the project",
    ));
    config_mock.assert();
    config_mock_alt.assert();
    server_missing_mock.assert();
    server_alt_missing_mock.assert();

    Ok(())
}

#[test]
fn info_multi_index_url_config() -> Result<(), Box<dyn Error>> {
    let mut server = mockito::Server::new();
    let mut server_alt = mockito::Server::new();
    let config_mock = mock_index_config_absent(&mut server, 2);
    let config_mock_alt = mock_index_config_absent(&mut server_alt, 2);

    let iri_dir = "/_iri/1206faf209922d2c3c3ce220d5b78b6001b1ec42ab1304d65590d1749453c5b5";
    let iri_dir_alt = "/_iri/bf1998eaeb56282e6dd62686b1ea51dfeffded6964aa53cc89cf70a9a2627c97";

    let project_body = project_json_for("info_multi_index_url_config", "1.2.3");
    let project_alt_body = project_json_for("info_multi_index_url_config_alt", "1.2.3");
    let versions_body = versions_json_for("1.2.3");
    let versions_alt_body = versions_json_for("1.2.3");

    let versions_mock = server
        .mock("GET", format!("{iri_dir}/versions.json").as_str())
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(&versions_body)
        .expect(1)
        .create();

    let project_json_mock = server
        .mock("GET", format!("{iri_dir}/1.2.3/.project.json").as_str())
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(&project_body)
        .expect(1)
        .create();

    let meta_json_mock = server
        .mock("GET", format!("{iri_dir}/1.2.3/.meta.json").as_str())
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(TEST_META_JSON_BODY)
        .expect(1)
        .create();

    // expect(0): info reads `.project.json` / `.meta.json` and never hits
    // the kpar endpoint.
    let kpar_mock = server
        .mock("GET", format!("{iri_dir}/1.2.3/project.kpar").as_str())
        .expect(0)
        .create();

    let versions_alt_mock = server_alt
        .mock("GET", format!("{iri_dir_alt}/versions.json").as_str())
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(&versions_alt_body)
        .expect(1)
        .create();

    let project_json_alt_mock = server_alt
        .mock("GET", format!("{iri_dir_alt}/1.2.3/.project.json").as_str())
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(&project_alt_body)
        .expect(1)
        .create();

    let meta_json_alt_mock = server_alt
        .mock("GET", format!("{iri_dir_alt}/1.2.3/.meta.json").as_str())
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(TEST_META_JSON_BODY)
        .expect(1)
        .create();

    let kpar_alt_mock = server_alt
        .mock("GET", format!("{iri_dir_alt}/1.2.3/project.kpar").as_str())
        .expect(0)
        .create();

    let server_missing_mock = server
        .mock(
            "GET",
            Matcher::Regex(r"^/_iri/[a-f0-9]+/versions\.json$".to_owned()),
        )
        .with_status(404)
        .expect(1)
        .create();
    let server_alt_missing_mock = server_alt
        .mock(
            "GET",
            Matcher::Regex(r"^/_iri/[a-f0-9]+/versions\.json$".to_owned()),
        )
        .with_status(404)
        .expect(1)
        .create();

    let (_temp_dir, cwd) = new_temp_cwd()?;

    let cfg = format!(
        r#"
    [[index]]
    url = "{}"

    [[index]]
    url = "{}"
    default = true
    "#,
        server.url(),
        server_alt.url()
    );

    let cfg_path = cwd.join(local_fs::CONFIG_FILE);
    std::fs::write(&cfg_path, cfg)?;

    let (_, _, out) = run_sysand(
        ["info", "--iri", "urn:kpar:info_multi_index_url_config"],
        Some(cfg_path.as_str()),
    )?;

    out.assert()
        .success()
        .stdout(predicate::str::contains(
            "Name: info_multi_index_url_config",
        ))
        .stdout(predicate::str::contains("Version: 1.2.3"));

    let (_, _, out) = run_sysand(
        ["info", "--iri", "urn:kpar:info_multi_index_url_config_alt"],
        Some(cfg_path.as_str()),
    )?;

    out.assert()
        .success()
        .stdout(predicate::str::contains(
            "Name: info_multi_index_url_config_alt",
        ))
        .stdout(predicate::str::contains("Version: 1.2.3"));

    versions_mock.assert();
    project_json_mock.assert();
    meta_json_mock.assert();
    kpar_mock.assert();
    versions_alt_mock.assert();
    project_json_alt_mock.assert();
    meta_json_alt_mock.assert();
    kpar_alt_mock.assert();
    config_mock.assert();
    config_mock_alt.assert();
    server_missing_mock.assert();
    server_alt_missing_mock.assert();

    Ok(())
}

#[test]
fn info_get_and_edit_fields_in_a_model_toml_project() -> Result<(), Box<dyn Error>> {
    info_get_and_edit_fields(Kind::ModelToml)
}

#[test]
fn info_get_and_edit_fields_in_a_project_json_project() -> Result<(), Box<dyn Error>> {
    info_get_and_edit_fields(Kind::ProjectJson)
}

fn info_get_and_edit_fields(kind: Kind) -> Result<(), Box<dyn Error>> {
    let (_tmp, project_path) = init_kind(kind, "acme", "info-fields", "1.2.3")?;
    let project_path = &project_path;

    let get = |field: &str| -> Result<String, Box<dyn Error>> {
        let out = run_sysand_in(project_path, ["info", "--get", field], None)?;
        let stdout = out.assert().success().get_output().stdout.clone();
        Ok(String::from_utf8(stdout)?)
    };
    let edit = |args: &[&str]| -> Result<(), Box<dyn Error>> {
        run_sysand_in(
            project_path,
            std::iter::once("edit").chain(args.iter().copied()),
            None,
        )?
        .assert()
        .success();
        Ok(())
    };

    assert_eq!(get("name")?, "info-fields\n");
    edit(&["--name", "info-fields-alt"])?;
    assert_eq!(get("name")?, "info-fields-alt\n");

    assert_eq!(get("publisher")?, "acme\n");
    edit(&["--publisher", "a-alt"])?;
    assert_eq!(get("publisher")?, "a-alt\n");

    assert_eq!(get("version")?, "1.2.3\n");
    edit(&["--version", "3.2.1"])?;
    assert_eq!(get("version")?, "3.2.1\n");

    assert_eq!(get("description")?, "");
    edit(&["--description", "description"])?;
    assert_eq!(get("description")?, "description\n");
    edit(&["--clear-description"])?;
    assert_eq!(get("description")?, "");

    for (set, clear) in [
        ("--license", "--clear-license"),
        ("--licence", "--clear-licence"),
    ] {
        edit(&[set, "BSD-4-Clause"])?;
        assert_eq!(get("license")?, "BSD-4-Clause\n");
        assert_eq!(get("licence")?, "BSD-4-Clause\n");
        edit(&[clear])?;
        assert_eq!(get("license")?, "");
    }

    for (value, expected) in [
        ("www.example.com", "https://www.example.com\n"),
        ("http://www.example.com", "http://www.example.com\n"),
        ("https://www.example.com", "https://www.example.com\n"),
    ] {
        edit(&["--website", value])?;
        assert_eq!(get("website")?, expected);
    }
    edit(&["--clear-website"])?;
    assert_eq!(get("website")?, "");

    for (field, add, remove, clear) in [
        (
            "maintainer",
            "--add-maintainer",
            "--remove-maintainer",
            "--clear-maintainers",
        ),
        ("topic", "--add-topic", "--remove-topic", "--clear-topics"),
    ] {
        // A manifest maintainer is `name <email>`
        let item = |n: &str| {
            if field == "maintainer" {
                format!("{n} <{n}@example.com>")
            } else {
                n.to_owned()
            }
        };
        let (x1, x2, x3, y) = (item("x1"), item("x2"), item("x3"), item("y"));
        assert_eq!(get(field)?, "");
        edit(&[add, &x1, add, &x2, add, &x3])?;
        assert_eq!(get(field)?, format!("{x1}\n{x2}\n{x3}\n"));
        edit(&[remove, &x2])?;
        assert_eq!(get(field)?, format!("{x1}\n{x3}\n"));
        // Clearing is applied before adding, replacing the list
        edit(&[clear, add, &y])?;
        assert_eq!(get(field)?, format!("{y}\n"));
        // Removing a value that is not there fails and changes nothing
        let nope = item("nope");
        run_sysand_in(project_path, ["edit", remove, &nope], None)?
            .assert()
            .failure()
            .stderr(predicate::str::contains(format!(
                "project has no {field} `{nope}`"
            )));
        assert_eq!(get(field)?, format!("{y}\n"));
        edit(&[clear])?;
        assert_eq!(get(field)?, "");
    }

    // A `model.toml` has no room for the fields a build computes
    if kind == Kind::ProjectJson {
        for (field, value) in [("includes-derived", "true"), ("includes-implied", "false")] {
            assert_eq!(get(field)?, "");
            edit(&[&format!("--{field}"), value])?;
            assert_eq!(get(field)?, format!("{value}\n"));
            edit(&[&format!("--clear-{field}")])?;
            assert_eq!(get(field)?, "");
        }
    }

    // Several fields at once
    edit(&["--description", "d", "--add-topic", "t"])?;
    assert_eq!(get("description")?, "d\n");
    assert_eq!(get("topic")?, "t\n");
    if kind == Kind::ProjectJson {
        edit(&["--includes-implied", "true"])?;
        assert_eq!(get("includes-implied")?, "true\n");
    }

    // Fields that are not edited directly; the fixture declares a metamodel.
    // A `model.toml` has no `index` or `checksum`.
    let readonly: &[&str] = match kind {
        Kind::ModelToml => &["usage"],
        Kind::ProjectJson => &["usage", "index", "checksum"],
    };
    for field in readonly {
        assert_eq!(get(field)?, "", "field: {field}");
    }
    assert_eq!(
        get("metamodel")?,
        "https://www.omg.org/spec/SysML/20250201\n"
    );
    if kind == Kind::ProjectJson {
        assert_ne!(get("created")?, "");
    }
    for flag in ["--usage", "--index", "--created", "--checksum"] {
        run_sysand_in(project_path, ["edit", flag, "x"], None)?
            .assert()
            .failure()
            .stderr(predicate::str::contains("unexpected argument"));
    }

    // A mistyped field is rejected by clap
    run_sysand_in(project_path, ["info", "--get", "naem"], None)?
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "invalid value 'naem' for '--get <FIELD>'",
        ));

    Ok(())
}

/// A `--dir` that is inside a project is refused: the project is named by
/// its own directory.
#[test]
fn dir_inside_a_project_is_refused() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = cli_init_json_project(Some("proj"), "acme", "proj", "0.0.1", None)?;
    std::fs::create_dir(cwd.join("proj/src"))?;

    for command in [
        vec!["edit", "--dir", "proj/src", "--version", "2.0.0"],
        vec!["info", "--dir", "proj/src"],
    ] {
        run_sysand_in(&cwd, command, None)?
            .assert()
            .failure()
            .stderr(predicate::str::contains("is inside the project at"));
    }
    run_sysand_in(&cwd, ["info", "--dir", "proj"], None)?
        .assert()
        .success();

    Ok(())
}

/// `sysand edit --dir` edits the project in the given directory
#[test]
fn edit_dir() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd, _) = cli_init_project(
        Some("edit-dir"),
        "acme",
        Some("edit-dir"),
        Some("0.0.1"),
        None,
    )?;
    let file = cwd.join("edit-dir").join("A.sysml");
    std::fs::write(&file, "package A;")?;

    run_sysand_in(
        &cwd,
        ["edit", "--dir", "edit-dir", "--version", "2.0.0"],
        None,
    )?
    .assert()
    .success();
    run_sysand_in(
        &cwd,
        ["info", "--dir", "edit-dir", "--get", "version"],
        None,
    )?
    .assert()
    .success()
    .stdout("2.0.0\n");

    run_sysand_in(
        &cwd,
        ["edit", "--dir", file.as_str(), "--version", "3.0.0"],
        None,
    )?
    .assert()
    .failure()
    .stderr(predicate::str::contains("is not a directory"));

    Ok(())
}

/// A `.meta.json` accepts any metamodel string, including a custom one; a
/// `model.toml` holds one of a fixed set (see
/// `edit_refuses_an_unrecognized_metamodel_on_a_toml_project`).
#[test]
fn edit_metamodel_on_a_json_project() -> Result<(), Box<dyn Error>> {
    let (_tmp, project_path) =
        init_kind(Kind::ProjectJson, "acme", "info-custom-metamodel", "1.2.3")?;
    let project_path = &project_path;

    let get_metamodel = |expected: Option<String>| -> Result<String, Box<dyn Error>> {
        let out = run_sysand_in(project_path, ["info", "--get", "metamodel"], None)?;
        let stdout = out.stdout.clone();
        if let Some(v) = expected {
            out.assert().success().stdout(v);
        }
        Ok(String::from_utf8(stdout)?)
    };

    let try_set = |flags_values: &[&str],
                   expected_value_err: Result<&str, &str>|
     -> Result<(), Box<dyn Error>> {
        let before = get_metamodel(None)?;
        let out = run_sysand_in(
            project_path,
            std::iter::once("edit").chain(flags_values.iter().copied()),
            None,
        )?;
        match expected_value_err {
            Ok(v) => {
                out.assert().success();
                let mut expected_output = v.to_owned();
                expected_output.push('\n');
                get_metamodel(Some(expected_output))?;
            }
            Err(e) => {
                out.assert().failure().stderr(predicates::str::contains(e));
                get_metamodel(Some(before))?;
            }
        }
        Ok(())
    };

    // Default release
    try_set(
        &["--metamodel", "sysml"],
        Ok("https://www.omg.org/spec/SysML/20250201"),
    )?;
    try_set(
        &["--metamodel", "kerml"],
        Ok("https://www.omg.org/spec/KerML/20250201"),
    )?;
    // Explicitly specified release
    try_set(
        &["--metamodel", "sysml", "--metamodel-release", "20250201"],
        Ok("https://www.omg.org/spec/SysML/20250201"),
    )?;
    try_set(
        &["--metamodel", "kerml", "--metamodel-release", "20250201"],
        Ok("https://www.omg.org/spec/KerML/20250201"),
    )?;
    // Unknown release
    try_set(
        &["--metamodel", "sysml", "--metamodel-release", "20230201"],
        Err("invalid value '20230201'"),
    )?;
    // Custom release
    try_set(
        &[
            "--metamodel",
            "sysml",
            "--metamodel-release-custom",
            "20260301",
        ],
        Ok("https://www.omg.org/spec/SysML/20260301"),
    )?;
    try_set(
        &[
            "--metamodel",
            "kerml",
            "--metamodel-release-custom",
            "20231299",
        ],
        Ok("https://www.omg.org/spec/KerML/20231299"),
    )?;
    // Invalid custom release
    for release in ["abc", "123", "2025020", "20251301", "19990101"] {
        try_set(
            &[
                "--metamodel",
                "kerml",
                "--metamodel-release-custom",
                release,
            ],
            Err(&format!(
                "invalid value '{release}' for '--metamodel-release-custom"
            )),
        )?;
    }
    // Custom metamodel
    try_set(
        &["--custom-metamodel", "https://example.com/mm1"],
        Ok("https://example.com/mm1"),
    )?;
    try_set(&["--custom-metamodel", "mm1"], Err("`mm1` is not a URL"))?;
    // Release without a metamodel
    try_set(
        &["--metamodel-release", "20250201"],
        Err("the following required arguments were not provided"),
    )?;

    // Flag conflicts
    try_set(
        &["--metamodel", "kerml", "--custom-metamodel", "abc123"],
        Err("the argument '--metamodel <KIND>' cannot be used with '--custom-metamodel"),
    )?;
    try_set(
        &[
            "--metamodel",
            "kerml",
            "--metamodel-release",
            "20250201",
            "--metamodel-release-custom",
            "20260301",
        ],
        Err(
            "the argument '--metamodel-release <YYYYMMXX>' cannot be used with '--metamodel-release-custom",
        ),
    )?;
    try_set(
        &[
            "--custom-metamodel",
            "abc123",
            "--metamodel-release-custom",
            "20260301",
        ],
        Err(
            "the argument '--custom-metamodel <METAMODEL>' cannot be used with '--metamodel-release-custom <YYYYMMXX>'",
        ),
    )?;
    try_set(
        &[
            "--custom-metamodel",
            "abc123",
            "--metamodel-release",
            "20250201",
        ],
        Err(
            "the argument '--custom-metamodel <METAMODEL>' cannot be used with '--metamodel-release <YYYYMMXX>'",
        ),
    )?;

    run_sysand_in(project_path, ["edit", "--clear-metamodel"], None)?
        .assert()
        .success();
    // An unset field prints nothing at all
    get_metamodel(Some(String::new()))?;

    Ok(())
}

/// `sysand edit --name` and `--publisher` should reject invalid values and
/// leave the project unchanged
#[test]
fn edit_rejects_invalid_name_and_publisher() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd, _) = cli_init_project_basic("acme", "info-set-invalid", "1.2.3")?;
    let original = run_sysand_in(&cwd, ["info"], None)?.stdout;

    for (field, value_name, value, msg) in [
        ("name", "NAME", "", "name cannot be empty"),
        ("name", "NAME", "a/b", "name cannot contain `/`"),
        ("name", "NAME", "a:b", "name cannot contain `:`"),
        ("name", "NAME", "a\tb", "name cannot contain `\\t`"),
        ("publisher", "PUBLISHER", "", "publisher cannot be empty"),
        (
            "publisher",
            "PUBLISHER",
            "a/b",
            "publisher cannot contain `/`",
        ),
        (
            "publisher",
            "PUBLISHER",
            "a:b",
            "publisher cannot contain `:`",
        ),
        (
            "publisher",
            "PUBLISHER",
            "a\nb",
            "publisher cannot contain `\\n`",
        ),
    ] {
        let out = run_sysand_in(&cwd, ["edit", &format!("--{field}"), value], None)?;

        out.assert().failure().stderr(
            predicate::str::contains(format!(
                "invalid value '{value}' for '--{field} <{value_name}>'"
            ))
            .and(predicate::str::contains(msg)),
        );
        assert_eq!(
            run_sysand_in(&cwd, ["info"], None)?.stdout,
            original,
            "field: {field}, value: {value:?}"
        );
    }

    Ok(())
}

/// `sysand edit --name` and `--publisher` should accept values containing
/// spaces
#[test]
fn edit_accepts_spaces_in_name_and_publisher() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd, _) = cli_init_project_basic("acme", "info-set-spaces", "1.2.3")?;

    run_sysand_in(
        &cwd,
        ["edit", "--name", "My Project", "--publisher", "Acme Labs"],
        None,
    )?
    .assert()
    .success();

    for (field, expected) in [
        ("name", "My Project\n"),
        ("publisher", "Acme Labs\n"),
        ("version", "1.2.3\n"),
    ] {
        run_sysand_in(&cwd, ["info", "--get", field], None)?
            .assert()
            .success()
            .stdout(expected);
    }

    Ok(())
}

/// A directory holding only a `model.toml` is a project: discovery finds
/// it, and `info` reads it through the KPAR view synthesized from the
/// manifest.
#[test]
fn info_reads_a_model_toml_project() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    write_toml_project(
        &cwd,
        "widgets",
        "1.2.3",
        "sources = []\n\
            metamodel = \"https://www.omg.org/spec/SysML/20250201\"\n",
    )?;

    let out = run_sysand_in(&cwd, ["info"], None)?;

    out.assert()
        .success()
        .stdout(predicate::str::contains("Name: widgets"))
        .stdout(predicate::str::contains("Version: 1.2.3"));

    Ok(())
}

/// Write a bare `model.toml` project into a fresh directory.
fn toml_project_cwd() -> Result<(Utf8TempDir, Utf8PathBuf), Box<dyn Error>> {
    let (temp_dir, cwd) = new_temp_cwd()?;
    write_toml_project(
        &cwd,
        "widgets",
        "1.2.3",
        "sources = []\n\
            metamodel = \"https://www.omg.org/spec/SysML/20250201\"\n",
    )?;
    Ok((temp_dir, cwd))
}

/// The verbs on the fields a build computes error on a toml project. A
/// `model.toml` has no room for these, so unlike every other key the
/// refusal is permanent.
#[test]
fn edit_includes_derived_is_refused_on_a_toml_project() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = toml_project_cwd()?;

    let out = run_sysand_in(&cwd, ["edit", "--includes-derived", "true"], None)?;

    out.assert().failure().stderr(predicate::str::contains(
        "`includes-derived` is computed when the KPAR is built\n         \
         and cannot be set on a `model.toml` project",
    ));

    Ok(())
}

#[test]
fn edit_clear_includes_implied_is_refused_on_a_toml_project() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = toml_project_cwd()?;

    let out = run_sysand_in(&cwd, ["edit", "--clear-includes-implied"], None)?;

    out.assert().failure().stderr(predicate::str::contains(
        "`includes-implied` is computed when the KPAR is built\n         \
         and cannot be cleared on a `model.toml` project",
    ));

    Ok(())
}

/// `info index get` computes the map on the fly, through the KPAR view.
#[test]
fn info_index_get_works_on_a_toml_project() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = toml_project_cwd()?;

    run_sysand_in(&cwd, ["info", "--get", "index"], None)?
        .assert()
        .success();

    Ok(())
}

/// The other side of the distinction: `metamodel` is a real `[project]`
/// key, so it is written rather than refused.
#[test]
fn edit_sets_and_clears_metamodel_on_a_toml_project() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = toml_project_cwd()?;

    run_sysand_in(&cwd, ["edit", "--metamodel", "sysml"], None)?
        .assert()
        .success();
    // The shorthand expands to the canonical IRI before it reaches the
    // manifest, as it does for a json project.
    assert!(
        std::fs::read_to_string(cwd.join("model.toml"))?
            .contains("metamodel = \"https://www.omg.org/spec/SysML/")
    );

    // But it cannot be *cleared*: every project declares a metamodel,
    // so clearing it would write a file Sysand refuses to read.
    run_sysand_in(&cwd, ["edit", "--clear-metamodel"], None)?
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "`metamodel` cannot be cleared from a `model.toml` project",
        ));
    assert!(std::fs::read_to_string(cwd.join("model.toml"))?.contains("metamodel"));

    Ok(())
}

/// The other half of the same rule: `--custom-metamodel` can spell
/// anything, and a `model.toml` holds one of four values.
#[test]
fn edit_refuses_an_unrecognized_metamodel_on_a_toml_project() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = toml_project_cwd()?;
    let before = std::fs::read_to_string(cwd.join("model.toml"))?;

    run_sysand_in(
        &cwd,
        ["edit", "--custom-metamodel", "urn:example:metamodel"],
        None,
    )?
    .assert()
    .failure()
    .stderr(predicate::str::contains(
        "`--metamodel` is not a metamodel Sysand recognizes",
    ));
    assert_eq!(std::fs::read_to_string(cwd.join("model.toml"))?, before);

    run_sysand_in(
        &cwd,
        [
            "edit",
            "--metamodel",
            "sysml",
            "--metamodel-release-custom",
            "123",
        ],
        None,
    )?
    .assert()
    .failure()
    .stderr(predicate::str::contains(
        "invalid value '123' for '--metamodel-release-custom",
    ));
    assert_eq!(std::fs::read_to_string(cwd.join("model.toml"))?, before);

    Ok(())
}

/// The compatibility fixture: a json pair written by hand, read through
/// the CLI to prove Sysand accepts it as a project.
#[test]
fn a_hand_written_json_project_is_read() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    write_hand_written_json_project(&cwd, "acme", "widgets", "1.2.3")?;

    let out = run_sysand_in(&cwd, ["info"], None)?;

    out.assert()
        .success()
        .stdout(predicate::str::contains("widgets"))
        .stdout(predicate::str::contains("acme"))
        .stdout(predicate::str::contains("1.2.3"));

    Ok(())
}

/// A project written into a directory that already exists, of each kind.
#[test]
fn a_project_can_be_written_into_an_existing_directory() -> Result<(), Box<dyn Error>> {
    for kind in Kind::ALL {
        let (_temp_dir, cwd) = new_temp_cwd()?;
        let nested = cwd.join("member");
        std::fs::create_dir_all(&nested)?;

        init_kind_in(&nested, kind, "acme", "widgets", "1.2.3")?;

        let out = run_sysand_in(&nested, ["info"], None)?;
        out.assert()
            .success()
            .stdout(predicate::str::contains("widgets"));
    }
    Ok(())
}

/// The verbs are named after `.project.json`'s fields, and three of
/// them are spelled differently in a manifest. Writing the json
/// spelling is silent (an unknown key is a warning and the value reads
/// back as absent), so this asserts the text *and* that reading it back
/// says nothing.
#[test]
fn edit_writes_the_manifest_spelling_of_each_key() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = toml_project_cwd()?;

    run_sysand_in(
        &cwd,
        ["edit", "--add-maintainer", "Ada <ada@example.com>"],
        None,
    )?
    .assert()
    .success();
    run_sysand_in(&cwd, ["edit", "--add-topic", "widgets"], None)?
        .assert()
        .success();
    run_sysand_in(&cwd, ["edit", "--website", "https://example.com"], None)?
        .assert()
        .success();

    let manifest = std::fs::read_to_string(cwd.join("model.toml"))?;
    assert!(manifest.contains("maintainers = ["), "manifest: {manifest}");
    assert!(manifest.contains("topics = ["), "manifest: {manifest}");
    assert!(manifest.contains("[project.urls]"), "manifest: {manifest}");
    assert!(manifest.contains("website = \"https://example.com\""));

    // The json spellings would have been unknown keys: a warning, and
    // a value that reads back as absent.
    let out = run_sysand_in(&cwd, ["info", "--get", "maintainer"], None)?;
    out.assert()
        .success()
        .stdout(predicate::str::contains("Ada <ada@example.com>"))
        .stderr(predicate::str::contains("unknown key").not());

    Ok(())
}

/// A manifest validates more than the json documents do. Each of these is
/// accepted by a `.project.json` and would make a `model.toml` unreadable.
#[test]
fn edit_refuses_values_a_manifest_cannot_hold() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = toml_project_cwd()?;

    for (args, expected) in [
        (vec!["edit", "--version", "2023-12"], "2023-12"),
        (vec!["edit", "--license", "notspdx"], "SPDX"),
        (
            vec!["edit", "--name", "my_project"],
            "name must be 3-50 ASCII alphanumeric chars",
        ),
        (
            vec!["edit", "--publisher", "ab"],
            "publisher must be 3-50 ASCII alphanumeric chars",
        ),
        (vec!["edit", "--add-maintainer", "Ada"], "maintainer"),
    ] {
        run_sysand_in(&cwd, args.clone(), None)?
            .assert()
            .failure()
            .stderr(predicate::str::contains(expected));
    }

    Ok(())
}

/// A list key keeps its shape and its comments through `--add` and
/// `--remove`, which is the property the whole editor exists for.
#[test]
fn edit_add_and_remove_keep_the_list_formatting() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = toml_project_cwd()?;
    let manifest = std::fs::read_to_string(cwd.join("model.toml"))?.replace(
        "sources = []",
        "sources = []\n# who to blame\nmaintainers = [\n    \"Ada <ada@example.com>\",\n]",
    );
    std::fs::write(cwd.join("model.toml"), &manifest)?;

    run_sysand_in(
        &cwd,
        ["edit", "--add-maintainer", "Bob <bob@example.com>"],
        None,
    )?
    .assert()
    .success();

    let after = std::fs::read_to_string(cwd.join("model.toml"))?;
    assert!(after.contains("# who to blame"), "manifest: {after}");
    assert!(
        after.contains("    \"Bob <bob@example.com>\",\n"),
        "manifest: {after}"
    );

    run_sysand_in(
        &cwd,
        ["edit", "--remove-maintainer", "Ada <ada@example.com>"],
        None,
    )?
    .assert()
    .success();
    let after = std::fs::read_to_string(cwd.join("model.toml"))?;
    assert!(!after.contains("Ada"), "manifest: {after}");
    assert!(after.contains("# who to blame"), "manifest: {after}");

    Ok(())
}

/// The value rules apply to a project given by path too.
#[test]
fn edit_dir_validates_a_version_too() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd, _) = cli_init_project_basic("acme", "widgets", "1.2.3")?;

    run_sysand(
        ["edit", "--dir", cwd.as_str(), "--version", "2023-12"],
        None,
    )?
    .2
    .assert()
    .failure()
    .stderr(predicate::str::contains("2023-12"));
    run_sysand_in(&cwd, ["info", "--get", "version"], None)?
        .assert()
        .success()
        .stdout("1.2.3\n");

    Ok(())
}

/// A hand-commented `model.toml` survives `edit` of a scalar field with
/// comments and key order intact.
#[test]
fn edit_keeps_the_comments_and_key_order() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = init_kind(Kind::ModelToml, "acme", "widgets", "1.0.0")?;
    let path = cwd.join("model.toml");
    let commented = wrapfs::read_to_string(&path)?
        .replace("[project]", "# who ships it\n[project]")
        .replace("sources = []", "sources = []  # the files\n");
    wrapfs::write(&path, &commented)?;

    let key_names = |text: &str| -> Vec<String> {
        text.lines()
            .filter_map(|line| {
                let line = line.trim();
                (!line.starts_with('#') && line.contains(" = "))
                    .then(|| line.split(" = ").next().unwrap_or_default().to_owned())
            })
            .collect()
    };
    let before = key_names(&commented);

    run_sysand_in(&cwd, ["edit", "--description", "A widget."], None)?
        .assert()
        .success();

    let after = wrapfs::read_to_string(&path)?;
    assert!(
        after.contains("# who ships it") && after.contains("# the files"),
        "`edit` keeps comments:\n{after}"
    );
    assert!(
        after.contains("A widget."),
        "the value is written:\n{after}"
    );
    // `description` is new, so it may appear; every key that was there
    // must still be there, in the order it was written.
    let after_keys = key_names(&after);
    let kept: Vec<String> = after_keys
        .iter()
        .filter(|k| before.contains(k))
        .cloned()
        .collect();
    assert_eq!(before, kept, "`edit` must not reorder the keys");
    Ok(())
}

/// `info --dir` on a member that inherits its `metamodel`.
///
/// A project read at a path the command was *given* is read with the
/// workspace table, so a member is not refused as "not a member of any
/// workspace".
#[test]
fn info_at_a_member_path_reads_the_inherited_metamodel() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    write_workspace_root(
        &cwd,
        &["app"],
        "\n[workspace.group.sysml]\n\
            metamodel = \"https://www.omg.org/spec/SysML/20250201\"\n",
    )?;
    wrapfs::create_dir_all(cwd.join("app"))?;
    write_toml_project(
        cwd.join("app"),
        "member",
        "1.0.0",
        "sources = []\nmetamodel.workspace = \"sysml\"\n",
    )?;

    run_sysand_in(&cwd, ["info", "--dir", cwd.join("app").as_str()], None)?
        .assert()
        .success()
        .stdout(predicate::str::contains("member"));
    Ok(())
}

const SYSIDE_SYSML: &str = "https://www.sysand.com/spec/SysML/20250201";

/// `init` with a Syside metamodel writes a project the same binary reads.
#[test]
fn init_with_a_syside_metamodel_writes_a_readable_project() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    run_sysand_in(
        &cwd,
        [
            "init",
            "--publisher",
            "acme",
            "--name",
            "widgets",
            "--version",
            "1.0.0",
            "--metamodel",
            SYSIDE_SYSML,
        ],
        None,
    )?
    .assert()
    .success();

    run_sysand_in(&cwd, ["info"], None)?
        .assert()
        .success()
        .stderr(predicate::str::contains("warning").not());
    Ok(())
}

/// From outside: a hand-written Syside `model.toml` reads with no
/// warning.
#[test]
fn a_syside_project_reads_with_no_warning_from_the_cli() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    write_toml_project(
        &cwd,
        "widgets",
        "1.0.0",
        &format!(
            r#"metamodel = "{SYSIDE_SYSML}"
root = "main.sysml"
"#
        ),
    )?;
    std::fs::write(cwd.join("main.sysml"), "package Widgets;\n")?;

    run_sysand_in(&cwd, ["info"], None)?
        .assert()
        .success()
        .stderr(predicate::str::contains("warning").not())
        .stdout(predicate::str::contains("widgets"));
    Ok(())
}

/// `info index` on a project whose `.meta.json` has the Syside shape prints
/// no symbols, as there is no `index`, and says why on stderr.
#[cfg(feature = "syside-kpar")]
#[test]
fn info_index_get_on_a_root_shaped_project_prints_nothing_and_warns() -> Result<(), Box<dyn Error>>
{
    let (_temp_dir, cwd) = new_temp_cwd()?;
    std::fs::write(
        cwd.join(".project.json"),
        r#"{"name": "widgets", "publisher": "acme", "version": "1.0.0", "usage": []}"#,
    )?;
    std::fs::write(
        cwd.join(".meta.json"),
        format!(
            r#"{{"root": "main.sysml", "exports": ["Widgets"], "created": "2026-01-01T00:00:00Z",
                "metamodel": "{SYSIDE_SYSML}",
                "checksum": {{"main.sysml": {{"value": "{}", "algorithm": "SHA256"}}}}}}"#,
            "0".repeat(64)
        ),
    )?;
    std::fs::write(cwd.join("main.sysml"), "package Widgets;\n")?;

    run_sysand_in(&cwd, ["info", "--get", "index"], None)?
        .assert()
        .success()
        .stdout(predicate::str::is_empty().or(predicate::str::is_match(r"^\s*$")?))
        .stderr(predicate::str::contains(
            "the project has no `index`; a Syside KPAR carries `root` and `exports`",
        ));
    Ok(())
}

/// A Syside `model.toml` project with two sources and a root, for the
/// `root`, `exports` and metamodel-switch tests.
fn syside_toml_project_cwd() -> Result<(Utf8TempDir, Utf8PathBuf), Box<dyn Error>> {
    let (temp_dir, cwd) = new_temp_cwd()?;
    write_toml_project(
        &cwd,
        "widgets",
        "1.0.0",
        &format!(
            r#"metamodel = "{SYSIDE_SYSML}"
root = "main.sysml"
"#
        ),
    )?;
    wrapfs::write(cwd.join("main.sysml"), "package Main;\n")?;
    wrapfs::write(cwd.join("lib.sysml"), "package Lib;\n")?;
    Ok((temp_dir, cwd))
}

/// `root` is author-written, so `info --get root` reads it and
/// `edit --root`/`--clear-root` set and clear it on a `model.toml`
/// project.
#[test]
fn info_root_gets_sets_and_clears_on_a_toml_project() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = syside_toml_project_cwd()?;

    run_sysand_in(&cwd, ["info", "--get", "root"], None)?
        .assert()
        .success()
        .stdout(predicate::str::contains("main.sysml"));
    run_sysand_in(&cwd, ["edit", "--root", "lib.sysml"], None)?
        .assert()
        .success();
    assert!(std::fs::read_to_string(cwd.join("model.toml"))?.contains("root = \"lib.sysml\""));
    run_sysand_in(&cwd, ["info", "--get", "root"], None)?
        .assert()
        .success()
        .stdout(predicate::str::contains("lib.sysml"));
    // A Syside project requires `root`, so clearing it alone would leave a
    // manifest that does not read; it is refused and the file is kept.
    let before = std::fs::read_to_string(cwd.join("model.toml"))?;
    run_sysand_in(&cwd, ["edit", "--clear-root"], None)?
        .assert()
        .failure()
        .stderr(predicate::str::contains("missing key `root`"));
    assert_eq!(std::fs::read_to_string(cwd.join("model.toml"))?, before);
    Ok(())
}

/// `edit --root` refuses a value every later read would refuse, and
/// leaves the manifest as it was.
#[test]
fn edit_root_refuses_an_invalid_path() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = syside_toml_project_cwd()?;
    let before = std::fs::read_to_string(cwd.join("model.toml"))?;
    for (root, problem) in [
        ("/abs/main.sysml", "is absolute"),
        (
            "../main.sysml",
            "is not in the form a `sources` entry takes",
        ),
        ("dir/", "names a directory"),
        ("a\\b.sysml", "contains a backslash"),
        (
            "main.txt",
            "is not a KerML (`.kerml`) or SysML (`.sysml`) file",
        ),
    ] {
        run_sysand_in(&cwd, ["edit", "--root", root], None)?
            .assert()
            .failure()
            .stderr(predicate::str::contains(problem));
    }
    assert_eq!(std::fs::read_to_string(cwd.join("model.toml"))?, before);
    Ok(())
}

/// On a json project `root` lives in `.meta.json`, and `edit` edits it
/// as it edits `metamodel`.
#[cfg(feature = "syside-kpar")]
#[test]
fn info_root_gets_and_sets_on_a_json_project() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    std::fs::write(
        cwd.join(".project.json"),
        r#"{"name": "widgets", "publisher": "acme", "version": "1.0.0", "usage": []}"#,
    )?;
    std::fs::write(
        cwd.join(".meta.json"),
        format!(
            r#"{{"root": "main.sysml", "exports": ["Main"], "created": "2026-01-01T00:00:00Z", "metamodel": "{SYSIDE_SYSML}"}}"#
        ),
    )?;
    run_sysand_in(&cwd, ["info", "--get", "root"], None)?
        .assert()
        .success()
        .stdout(predicate::str::contains("main.sysml"));
    run_sysand_in(&cwd, ["edit", "--root", "other.sysml"], None)?
        .assert()
        .success();
    assert!(std::fs::read_to_string(cwd.join(".meta.json"))?.contains(r#""root": "other.sysml""#));
    Ok(())
}

/// The exports of a Syside `model.toml` project are the symbols of the
/// files its `root` reaches, which cannot be found yet, so `info --get
/// exports` is refused.
#[test]
fn info_exports_is_refused_on_a_syside_toml_project() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = syside_toml_project_cwd()?;
    run_sysand_in(&cwd, ["info", "--get", "exports"], None)?
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "`acme/widgets` is a Syside-metamodel project, whose files are reached from its \
             `root` `main.sysml`; finding them is not supported yet",
        ));
    Ok(())
}

/// A Syside json project lists its `exports` array.
#[cfg(feature = "syside-kpar")]
#[test]
fn info_exports_lists_a_syside_projects_exports() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    write_syside_json_project(
        &cwd,
        "widgets",
        "1.0.0",
        serde_json::json!([]),
        &["Lib", "Main"],
        &[
            ("main.sysml", b"package Main;\n"),
            ("lib.sysml", b"package Lib;\n"),
        ],
    )?;
    run_sysand_in(&cwd, ["info", "--get", "exports"], None)?
        .assert()
        .success()
        .stdout(predicate::str::contains("Lib"))
        .stdout(predicate::str::contains("Main"))
        .stderr(predicate::str::contains("warning").not());
    Ok(())
}

#[test]
fn info_exports_on_an_omg_project_prints_nothing_and_warns() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = toml_project_cwd()?;
    run_sysand_in(&cwd, ["info", "--get", "exports"], None)?
        .assert()
        .success()
        .stdout(predicate::str::is_match(r"^\s*$")?)
        .stderr(predicate::str::contains(
            "the project has no `exports`; an OMG KPAR carries `index`",
        ));
    Ok(())
}

/// A Syside project names `root` and lists no `sources`: a switch to a
/// Syside metamodel needs `root`, removes an empty `sources`, and is
/// refused while `sources` lists files.
#[test]
fn switching_to_a_syside_metamodel_needs_root() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = toml_project_cwd()?;
    let before = std::fs::read_to_string(cwd.join("model.toml"))?;
    run_sysand_in(
        &cwd,
        ["edit", "--custom-metamodel", SYSIDE_SYSML],
        None,
    )?
    .assert()
    .failure()
    .stderr(predicate::str::contains(format!(
        "changing the metamodel to `{SYSIDE_SYSML}` requires `root`; `model.toml` does not have it"
    )));
    assert_eq!(before, std::fs::read_to_string(cwd.join("model.toml"))?);

    wrapfs::write(cwd.join("main.sysml"), "package Main;\n")?;
    run_sysand_in(&cwd, ["include", "main.sysml"], None)?
        .assert()
        .success();
    let listed = std::fs::read_to_string(cwd.join("model.toml"))?;
    run_sysand_in(
        &cwd,
        [
            "edit",
            "--root",
            "main.sysml",
            "--custom-metamodel",
            SYSIDE_SYSML,
        ],
        None,
    )?
    .assert()
    .failure()
    .stderr(predicate::str::contains(
        "`sources` lists 1 file(s), and a Syside project lists none",
    ));
    assert_eq!(listed, std::fs::read_to_string(cwd.join("model.toml"))?);

    run_sysand_in(&cwd, ["exclude", "main.sysml"], None)?
        .assert()
        .success();
    run_sysand_in(
        &cwd,
        [
            "edit",
            "--root",
            "main.sysml",
            "--custom-metamodel",
            SYSIDE_SYSML,
        ],
        None,
    )?
    .assert()
    .success();
    let manifest = std::fs::read_to_string(cwd.join("model.toml"))?;
    assert!(!manifest.contains("sources"), "{manifest}");
    run_sysand_in(&cwd, ["info"], None)?
        .assert()
        .success()
        .stderr(predicate::str::contains("warning").not());
    Ok(())
}

/// An OMG project lists `sources`, so a switch from a Syside metamodel
/// writes `sources = []`; the `root` left behind is a foreign key, and
/// the switch warns about it.
#[test]
fn switching_to_an_omg_metamodel_leaves_root_behind_with_a_warning() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd) = syside_toml_project_cwd()?;
    run_sysand_in(&cwd, ["edit", "--metamodel", "sysml"], None)?
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "`root` is only supported by the Syside metamodel and will be ignored under",
        ))
        .stderr(predicate::str::contains(
            "`sysand edit --clear-root` removes it",
        ));
    let manifest = std::fs::read_to_string(cwd.join("model.toml"))?;
    assert!(
        manifest.contains("https://www.omg.org/spec/SysML/"),
        "{manifest}"
    );
    assert!(manifest.contains("sources = []"), "{manifest}");
    assert!(manifest.contains("root = \"main.sysml\""), "{manifest}");
    Ok(())
}

#[test]
fn versions_answers_from_a_source_override() -> Result<(), Box<dyn Error>> {
    let (_temp_dir, cwd, _) = cli_init_project_basic("acme", "app", "1.2.3")?;
    std::fs::create_dir_all(cwd.join("local-dep"))?;
    cli_init_project_in(
        &cwd.join("local-dep"),
        None,
        "acme",
        Some("local-dep"),
        Some("1.0.0"),
        None,
    )?
    .assert()
    .success();
    let config_path = cwd.join("sysand.toml");
    std::fs::write(
        &config_path,
        r#"[[project]]
identifiers = ["urn:kpar:local-dep"]
sources = [{ src_path = "local-dep" }]
"#,
    )?;

    let out = run_sysand_in(
        &cwd,
        ["versions", "--iri", "urn:kpar:local-dep"],
        Some(config_path.as_str()),
    )?;

    out.assert().success().stdout("1.0.0\n");

    Ok(())
}

/// `versions <publisher>/<name>` resolves the project as an index usage, in
/// any spelling that normalizes to it
#[test]
fn versions_positional_is_index_identifier() -> Result<(), Box<dyn Error>> {
    let mut server = mockito::Server::new();
    let _config_mock = mock_index_config_absent(&mut server, 1);
    let _mocks = mock_index_project(
        &mut server,
        "/acme/widget",
        "widget",
        &["3.0.0-beta.1", "2.0.0"],
    );

    let (_, _, out) = run_sysand(
        ["versions", "ACME/Widget", "--default-index", &server.url()],
        None,
    )?;

    out.assert().success().stdout("3.0.0-beta.1\n2.0.0\n");

    Ok(())
}

/// The positional argument is a `<publisher>/<name>` identifier, never an IRI
#[test]
fn versions_positional_refuses_an_iri() -> Result<(), Box<dyn Error>> {
    let (_, _, out) = run_sysand(["versions", "urn:kpar:widget", "--no-index"], None)?;

    out.assert()
        .failure()
        .stderr(predicate::str::contains(
            "identifier is not of the form `<publisher>/<name>`",
        ))
        .stderr(predicate::str::contains("to use an IRI, use `--iri`"));

    Ok(())
}
