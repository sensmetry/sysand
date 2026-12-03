// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

//! Tests that add resource usages (`sysand add --iri`) or write invalid usages
//! into `.project.json` by hand create their project with `sysand init --kind
//! project-json`, since only that form can declare a resource usage. The other
//! tests use the default project kind.

use std::path::Path;

use assert_cmd::prelude::*;
use indexmap::IndexMap;
use mockito::{Mock, Server, ServerGuard};
use predicates::{prelude::*, str::contains};
use sysand_core::{
    commands::lock::DEFAULT_LOCKFILE_NAME,
    config::{self, ConfigProject, OverrideSource},
    env::{DEFAULT_ENV_NAME, local_directory::LocalDirectoryEnvironment},
    lock::{Lockfile, Source},
    model::{InterchangeProjectInfoRaw, InterchangeProjectUsageRaw},
    purl::PKG_SYSAND_PREFIX,
    utils::sha256_lowercase_hex,
};

// pub due to https://github.com/rust-lang/rust/issues/46379
mod common;
pub use common::*;
use serde_json::json;

fn checked_dir(path: &str) -> sysand_core::paths::DirectoryPath {
    sysand_core::paths::DirectoryPath::parse(path).unwrap()
}

/// `sysand init` should create valid, minimal, .project.json
/// and .meta.json files in the current working directory. (Non-interactive use)
#[test]
fn lock_trivial() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = cli_init_project_checked(None, "acme", "lock-trivial", "1.2.3", None)?;

    let out = run_sysand_in(&cwd, ["lock"], None)?;

    out.assert().success().stdout(predicate::str::is_empty());

    let lock_file = Lockfile::read(&cwd)?.into_lock();
    let projects = lock_file.projects;

    assert_eq!(projects.len(), 1);

    let project = &projects[0];

    assert_eq!(project.sources.len(), 1);

    let Source::Editable { editable } = &project.sources[0] else {
        panic!();
    };

    assert_eq!(".", editable.as_str());

    Ok(())
}

/// Outside both a project and a workspace, `lock` and `sync` fail before
/// creating a lockfile or `.sysand` (its advisory lock included).
#[test]
fn lock_and_sync_outside_a_project_create_nothing() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;

    for command in ["lock", "sync"] {
        run_sysand_in(&cwd, [command], None)?
            .assert()
            .failure()
            .stderr(contains("is not inside a project"));
        assert!(!exists(cwd.join(DEFAULT_LOCKFILE_NAME)), "`{command}`");
        assert!(!exists(cwd.join(DEFAULT_ENV_NAME)), "`{command}`");
    }

    Ok(())
}

#[test]
fn lock_local_source() -> Result<(), Box<dyn std::error::Error>> {
    // A `--as-local-src` or config `LocalSrc` source is installed, which needs a
    // project checksum that a `model.toml` project does not have, and `add --iri`
    // needs a `.project.json` project
    let (_temp_dir, cwd) = cli_init_json_project(None, "acme", "lock-local-source", "1.2.3", None)?;

    std::fs::create_dir_all(cwd.join("local-dep"))?;
    write_json_project(&cwd.join("local-dep"), "acme", "local-dep", "1.0.0", None)?;

    let out = run_sysand_in(
        &cwd,
        ["add", "--iri", "urn:kpar:local-dep", "--no-lock"],
        None,
    )?;

    out.assert().success().stdout(predicate::str::is_empty());

    let cfg = toml::to_string(&config::Config {
        indexes: vec![],
        projects: vec![ConfigProject {
            identifiers: vec![fluent_uri::Iri::parse("urn:kpar:local-dep".to_owned()).unwrap()],
            sources: vec![OverrideSource::LocalSrc {
                src_path: checked_dir("local-dep"),
            }],
        }],
    })?;

    let cfg_path = cwd.join(config::local_fs::CONFIG_FILE);
    std::fs::write(&cfg_path, cfg)?;

    let out = run_sysand_in(&cwd, ["lock"], Some(cfg_path.as_str()))?;

    out.assert().success().stdout(predicate::str::is_empty());

    let lock_file = Lockfile::read(&cwd)?.into_lock();
    let projects = lock_file.projects;

    assert_eq!(projects.len(), 2);

    Ok(())
}

/// A local project is depended on by location, so no default constraint should apply
#[test]
fn lock_local_source_with_a_prerelease_version() -> Result<(), Box<dyn std::error::Error>> {
    // A `--as-local-src` or config `LocalSrc` source is installed, which needs a
    // project checksum that a `model.toml` project does not have, and `add --iri`
    // needs a `.project.json` project
    let (_temp_dir, cwd) = cli_init_json_project(None, "acme", "app", "1.2.3", None)?;

    std::fs::create_dir_all(cwd.join("local-dep"))?;
    write_json_project(
        &cwd.join("local-dep"),
        "acme",
        "local-dep",
        "1.0.0-alpha.1",
        None,
    )?;

    // No version constraint: the usage says which project, the override says
    // where it lives.
    let out = run_sysand_in(
        &cwd,
        ["add", "--iri", "urn:kpar:local-dep", "--no-lock"],
        None,
    )?;
    out.assert().success().stdout(predicate::str::is_empty());

    let cfg = toml::to_string(&config::Config {
        indexes: vec![],
        projects: vec![ConfigProject {
            identifiers: vec![fluent_uri::Iri::parse("urn:kpar:local-dep".to_owned()).unwrap()],
            sources: vec![OverrideSource::LocalSrc {
                src_path: checked_dir("local-dep"),
            }],
        }],
    })?;
    let cfg_path = cwd.join(config::local_fs::CONFIG_FILE);
    std::fs::write(&cfg_path, cfg)?;

    let out = run_sysand_in(&cwd, ["lock"], Some(cfg_path.as_str()))?;
    out.assert().success().stdout(predicate::str::is_empty());

    let lock_file = Lockfile::read(&cwd)?.into_lock();
    let projects = lock_file.projects;

    assert_eq!(projects.len(), 2, "got: {projects:#?}");
    let dep = projects
        .iter()
        .find(|p| p.name.as_str() == "local-dep")
        .unwrap_or_else(|| panic!("`local-dep` missing from lockfile: {projects:#?}"));
    assert_eq!(
        dep.version,
        "1.0.0-alpha.1".parse::<semver::Version>().unwrap()
    );

    Ok(())
}

/// Default version constraint must not apply if a PURL usage has an override pointing
/// to a project location
#[test]
fn lock_purl_local_source_override_with_a_prerelease_version()
-> Result<(), Box<dyn std::error::Error>> {
    // A `--as-local-src` or config `LocalSrc` source is installed, which needs a
    // project checksum that a `model.toml` project does not have, and `add --iri`
    // needs a `.project.json` project
    let (_temp_dir, cwd) = cli_init_json_project(None, "acme", "app", "1.2.3", None)?;

    std::fs::create_dir_all(cwd.join("local-dep"))?;
    write_json_project(
        &cwd.join("local-dep"),
        "acme",
        "widget",
        "1.0.0-alpha.1",
        None,
    )?;

    // No version constraint: the usage says which project, the override says
    // where it lives.
    run_sysand_in(
        &cwd,
        [
            "add",
            "--iri",
            "pkg:sysand/acme/widget",
            "--no-lock",
            "--no-index",
        ],
        None,
    )?
    .assert()
    .success()
    .stdout(predicate::str::is_empty());

    let cfg = toml::to_string(&config::Config {
        indexes: vec![],
        projects: vec![ConfigProject {
            identifiers: vec![fluent_uri::Iri::parse("pkg:sysand/acme/widget".to_owned()).unwrap()],
            sources: vec![OverrideSource::LocalSrc {
                src_path: checked_dir("local-dep"),
            }],
        }],
    })?;
    let cfg_path = cwd.join(config::local_fs::CONFIG_FILE);
    std::fs::write(&cfg_path, cfg)?;

    let out = run_sysand_in(&cwd, ["lock", "--no-index"], Some(cfg_path.as_str()))?;
    out.assert().success().stdout(predicate::str::is_empty());

    let lock_file = Lockfile::read(&cwd)?.into_lock();
    let projects = lock_file.projects;

    assert_eq!(projects.len(), 2, "got: {projects:#?}");
    let dep = projects
        .iter()
        .find(|p| p.name.as_str() == "widget")
        .unwrap_or_else(|| panic!("`widget` missing from lockfile: {projects:#?}"));
    assert_eq!(
        dep.version,
        "1.0.0-alpha.1".parse::<semver::Version>().unwrap()
    );

    Ok(())
}

/// The same for a directory usage, which names a location outright and never
/// carries a version constraint at all.
#[test]
fn lock_directory_usage_with_a_prerelease_version() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = cli_init_project_checked(None, "acme", "app", "1.2.3", None)?;

    let widget_dir = cwd.join("deps").join("widget");
    std::fs::create_dir_all(&widget_dir)?;
    init_project_dir(&widget_dir, "bravo", "widget", "2.0.0-beta.3")?;

    run_sysand_in(&cwd, ["add", "--no-lock", "--dir", "deps/widget"], None)?
        .assert()
        .success();

    let out = run_sysand_in(&cwd, ["lock"], None)?;
    out.assert().success();

    let lock_file = Lockfile::read(&cwd)?.into_lock();
    let projects = lock_file.projects;

    let widget = projects
        .iter()
        .find(|p| p.name.as_str() == "widget")
        .unwrap_or_else(|| panic!("`widget` missing from lockfile: {projects:#?}"));
    assert_eq!(
        widget.version,
        "2.0.0-beta.3".parse::<semver::Version>().unwrap()
    );

    Ok(())
}

#[test]
fn lock_std_lib() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = cli_init_json_project(None, "acme", "lock-std-lib", "1.2.3", None)?;

    let out = run_sysand_in(
        &cwd,
        [
            "add",
            "--iri",
            "https://www.omg.org/spec/KerML/20250201/Function-Library.kpar",
            "--no-lock",
            "--include-std",
        ],
        None,
    )?;

    out.assert().success().stderr(contains(
        "Adding usage: IRI `https://www.omg.org/spec/KerML/20250201/Function-Library.kpar`",
    ));

    let cfg = toml::to_string(&config::Config {
        indexes: vec![],
        projects: vec![ConfigProject {
            identifiers: vec![fluent_uri::Iri::parse("urn:kpar:local-dep".to_owned()).unwrap()],
            sources: vec![OverrideSource::LocalSrc {
                src_path: checked_dir("local-dep"),
            }],
        }],
    })?;

    let cfg_path = cwd.join(config::local_fs::CONFIG_FILE);
    std::fs::write(&cfg_path, cfg)?;
    std::fs::create_dir(cwd.join("local-dep"))?;

    let out = run_sysand_in(&cwd, ["lock"], Some(cfg_path.as_str()))?;

    out.assert().success().stdout(predicate::str::is_empty());

    let lock_file = Lockfile::read(&cwd)?.into_lock();
    let projects = lock_file.projects;

    assert_eq!(projects.len(), 4);

    Ok(())
}

fn mock_project<
    P: AsRef<str>,
    N: AsRef<str>,
    V: AsRef<str>,
    U: AsRef<str>,
    I: IntoIterator<Item = U>,
>(
    server: &mut ServerGuard,
    mocks: &mut Vec<Mock>,
    expected_counts: [usize; 4],
    path: P,
    name: N,
    version: V,
    deps: I,
) -> String {
    let usage: Vec<serde_json::Value> = deps
        .into_iter()
        .map(|dep| json!({"resource": dep.as_ref()}))
        .collect();

    let path = path.as_ref();
    let project_body =
        json!({"name": name.as_ref(), "version": version.as_ref(), "usage": usage}).to_string();
    let meta_body = json!({"index":{}, "created": "2000-01-01T00:00:00.123456789Z"}).to_string();
    let [project_head, project_get, meta_head, meta_get] = expected_counts;

    mocks.push(
        server
            .mock("HEAD", format!("/{path}/.project.json").as_str())
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(&project_body)
            .expect(project_head)
            .create(),
    );

    mocks.push(
        server
            .mock("GET", format!("/{path}/.project.json").as_str())
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(project_body)
            .expect(project_get)
            .create(),
    );

    mocks.push(
        server
            .mock("HEAD", format!("/{path}/.meta.json").as_str())
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(&meta_body)
            .expect(meta_head)
            .create(),
    );

    mocks.push(
        server
            .mock("GET", format!("/{path}/.meta.json").as_str())
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(meta_body)
            .expect(meta_get)
            .create(),
    );

    format!("{}/{}", server.url(), path)
}

const NO_DEP: [&str; 0] = [""; 0];

/// `sysand add --iri` of each IRI, with the optional version constraint, to
/// the project at `cwd`
fn add_iri_usages<D: AsRef<str>, VR: AsRef<str>>(
    cwd: &camino::Utf8Path,
    usages: impl IntoIterator<Item = (D, Option<VR>)>,
) -> Result<(), Box<dyn std::error::Error>> {
    for (usage, version_req) in usages {
        let mut args = vec!["add", "--iri", usage.as_ref(), "--no-lock"];
        if let Some(version_req) = version_req.as_ref() {
            args.push("--version-constraint");
            args.push(version_req.as_ref());
        }
        run_sysand_in(cwd, args, None)?.assert().success();
    }
    Ok(())
}

/// An invalid usage cannot be added with `sysand add`, so it is written into
/// `.project.json` directly.
fn inject_usages<P: AsRef<Path>, D: AsRef<str>, I: IntoIterator<Item = D>>(
    project_path: P,
    usages: I,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut info: InterchangeProjectInfoRaw = serde_json::from_str::<InterchangeProjectInfoRaw>(
        &std::fs::read_to_string(&project_path)?,
    )?;

    for usage in usages {
        info.usage.push(InterchangeProjectUsageRaw::Resource {
            resource: usage.as_ref().to_owned(),
            version_constraint: None,
        });
    }

    std::fs::write(&project_path, serde_json::to_string(&info)?)?;

    Ok(())
}

#[test]
fn lock_basic_http_deps() -> Result<(), Box<dyn std::error::Error>> {
    let mut server = Server::new();
    let mut project_mocks = Vec::new();

    let c_url = mock_project(
        &mut server,
        &mut project_mocks,
        [1, 6, 1, 5],
        "charlie",
        "lock_basic_http_deps_c",
        "1.0.0",
        NO_DEP,
    );

    let a_url = mock_project(
        &mut server,
        &mut project_mocks,
        [1, 6, 1, 5],
        "acme",
        "lock_basic_http_deps_a",
        "1.0.0",
        [&c_url],
    );
    let b_url = mock_project(
        &mut server,
        &mut project_mocks,
        [1, 6, 1, 5],
        "bravo",
        "lock_basic_http_deps_b",
        "1.0.0",
        [&c_url],
    );

    let (_temp_dir, cwd) =
        cli_init_json_project(None, "acme", "lock-basic-http-deps", "1.2.3", None)?;

    add_iri_usages(
        &cwd,
        [a_url.clone(), b_url.clone()].map(|u| (u, None::<&str>)),
    )?;

    let out = run_sysand_in(&cwd, ["lock"], None)?;
    out.assert().success().stdout(predicate::str::is_empty());

    let lock_file = Lockfile::read(&cwd)?.into_lock();
    let projects = lock_file.projects;

    assert_eq!(projects.len(), 4);

    let project_names: Vec<_> = projects
        .iter()
        .map(|project| project.name.as_str())
        .collect();

    assert!(project_names.contains(&"lock-basic-http-deps"));
    assert!(project_names.contains(&"lock_basic_http_deps_a"));
    assert!(project_names.contains(&"lock_basic_http_deps_b"));
    assert!(project_names.contains(&"lock_basic_http_deps_c"));

    run_sysand_in(&cwd, ["env"], None)?
        .assert()
        .success()
        .stdout(predicate::str::is_empty());

    let out = run_sysand_in(&cwd, ["sync"], None)?;
    out.assert().success().stdout(predicate::str::is_empty());

    let entries: Vec<String> = LocalDirectoryEnvironment::read(cwd.join(DEFAULT_ENV_NAME))?
        .projects()
        .iter()
        .flat_map(|p| p.identifiers.iter().cloned())
        .collect();

    assert_eq!(entries.len(), 3);

    assert!(entries.contains(&a_url));
    assert!(entries.contains(&b_url));
    assert!(entries.contains(&c_url));

    for mock in project_mocks {
        mock.assert();
    }

    Ok(())
}

#[test]
fn lock_and_sync_against_mock_index() -> Result<(), Box<dyn std::error::Error>> {
    // End-to-end check that an index-advertised project digest round-trips
    // through lockfile writing and sync-time archive verification.

    let mut server = Server::new();

    let (kpar_bytes, info, meta) = build_index_kpar_bytes("mock", "dep", "0.1.0");
    let kpar_sha256_hex = sha256_lowercase_hex(&kpar_bytes);
    // No `meta.checksum` entries, so the canonical digest equals the raw
    // digest for this fixture.
    let kpar_size = kpar_bytes.len();

    // `sysand lock` targets a specific IRI via `versions_async`; it must not
    // enumerate `index.json`, which is a comparatively expensive operation.
    let index_mock = server
        .mock("GET", "/index.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(format!(
            r#"{{"projects":[{{"iri":"{PKG_SYSAND_PREFIX}mock/dep"}}]}}"#
        ))
        .expect(0)
        .create();

    // Discovery: no document present means `index_root` defaults to the
    // discovery root (reads need only `index_root`; `api_root` stays
    // unset).
    let config_mock = server
        .mock("GET", "/sysand-index-config.json")
        .with_status(404)
        .expect(1)
        .create();

    let versions_mock = server
        .mock("GET", "/mock/dep/versions.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(versions_json_body(&[versions_json_entry_body(
            "0.1.0",
            kpar_size,
            &kpar_sha256_hex,
        )]))
        .expect(1)
        .create();

    let project_json_mock = server
        .mock("GET", "/mock/dep/0.1.0/.project.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(serde_json::to_string(&info)?)
        .expect(1)
        .create();

    let meta_json_mock = server
        .mock("GET", "/mock/dep/0.1.0/.meta.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(serde_json::to_string(&meta)?)
        .expect(1)
        .create();

    let kpar_mock = server
        .mock("GET", "/mock/dep/0.1.0/project.kpar")
        .with_status(200)
        .with_header("content-type", "application/zip")
        .with_body(&kpar_bytes)
        .expect(1)
        .create();

    let (_temp_dir, cwd) = cli_init_json_project(
        None,
        "acme",
        "lock-and-sync-against-mock-index",
        "1.2.3",
        None,
    )?;

    add_iri_usages(
        &cwd,
        [(format!("{PKG_SYSAND_PREFIX}mock/dep"), None::<&str>)],
    )?;

    let server_url = server.url();
    let out = run_sysand_in(&cwd, ["lock", "--default-index", &server_url], None)?;
    out.assert().success().stdout(predicate::str::is_empty());

    let lock_file = Lockfile::read(&cwd)?.into_lock();
    let projects = lock_file.projects;
    assert_eq!(projects.len(), 2, "root + single dep expected");

    let dep = projects
        .iter()
        .find(|p| p.name.as_str() == "dep")
        .expect("locked dep should carry name from versions.json");
    assert!(
        dep.sources.iter().any(|source| {
            matches!(
                source,
                Source::IndexKpar {
                    kpar_digest,
                    index_kpar: _, kpar_size: _
                } if kpar_digest.as_str() == kpar_sha256_hex
            )
        }),
        "lockfile must retain the advertised kpar_digest for sync-time verification"
    );

    let out = run_sysand_in(&cwd, ["sync", "--default-index", &server_url], None)?;
    out.assert().success();

    let entries: Vec<String> = LocalDirectoryEnvironment::read(cwd.join(DEFAULT_ENV_NAME))?
        .projects()
        .iter()
        .flat_map(|p| p.identifiers.iter().cloned())
        .collect();
    assert!(
        entries.contains(&format!("{PKG_SYSAND_PREFIX}mock/dep")),
        "env entries should list the synced dep IRI; got {entries:?}"
    );

    versions_mock.assert();
    project_json_mock.assert();
    meta_json_mock.assert();
    kpar_mock.assert();
    config_mock.assert();
    index_mock.assert();

    Ok(())
}

#[test]
fn sync_hard_fails_on_kpar_digest_drift_from_lockfile() -> Result<(), Box<dyn std::error::Error>> {
    // Server immutability + lockfile digest tripwire: `lock` records both the
    // canonical project digest and the raw archive digest. A later `sync` must
    // reject a different archive at the same URL even if the URL itself is
    // unchanged.

    let mut server = Server::new();

    // Build the lock-time view: the digests below are what end up in the
    // lockfile.
    let (kpar_bytes, info, meta) = build_index_kpar_bytes("mock", "dep", "0.1.0");
    let kpar_digest_hex = sha256_lowercase_hex(&kpar_bytes);
    let kpar_size = kpar_bytes.len();

    let config_mock = server
        .mock("GET", "/sysand-index-config.json")
        .with_status(404)
        .expect(1)
        .create();

    let versions_mock = server
        .mock("GET", "/mock/dep/versions.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(versions_json_body(&[versions_json_entry_body(
            "0.1.0",
            kpar_size,
            &kpar_digest_hex,
        )]))
        .expect(1)
        .create();

    let project_json_mock = server
        .mock("GET", "/mock/dep/0.1.0/.project.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(serde_json::to_string(&info)?)
        .expect(1)
        .create();

    let meta_json_mock = server
        .mock("GET", "/mock/dep/0.1.0/.meta.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(serde_json::to_string(&meta)?)
        .expect(1)
        .create();

    let kpar_mock = server
        .mock("GET", "/mock/dep/0.1.0/project.kpar")
        .with_status(200)
        .with_header("content-type", "application/zip")
        .with_body(&kpar_bytes)
        .expect(0)
        .create();

    let (_temp_dir, cwd) = cli_init_json_project(None, "acme", "sync-tripwire", "1.2.3", None)?;

    add_iri_usages(
        &cwd,
        [(format!("{PKG_SYSAND_PREFIX}mock/dep"), None::<&str>)],
    )?;

    let server_url = server.url();
    let out = run_sysand_in(&cwd, ["lock", "--default-index", &server_url], None)?;
    out.assert().success().stdout(predicate::str::is_empty());

    // Sanity-check: lockfile recorded the advertised kpar_digest.
    let lock_file = Lockfile::read(&cwd)?.into_lock();
    let dep = lock_file
        .projects
        .iter()
        .find(|p| p.name.as_str() == "dep")
        .expect("locked dep present");
    assert!(
        dep.sources.iter().any(|source| {
            matches!(
                source,
                Source::IndexKpar {
                    kpar_digest,
                    index_kpar: _, kpar_size: _
                } if kpar_digest.as_str() == kpar_digest_hex
            )
        }),
        "lockfile must retain the advertised kpar_digest for sync-time verification"
    );

    versions_mock.assert();
    project_json_mock.assert();
    meta_json_mock.assert();
    kpar_mock.assert();
    config_mock.assert();

    // Drift the server: keep the URL stable but swap the archive bytes. `sync`
    // should now fail on the recorded archive digest before installation.
    server.reset();
    let (mut drifted_kpar_bytes, _drifted_info, _drifted_meta) =
        build_index_kpar_bytes("mock", "dep", "0.1.0");
    let first_byte = drifted_kpar_bytes
        .first_mut()
        .expect("test kpar builder should produce non-empty archive bytes");
    *first_byte ^= 0xff;
    let drifted_kpar_mock = server
        .mock("GET", "/mock/dep/0.1.0/project.kpar")
        .with_status(200)
        .with_header("content-type", "application/zip")
        .with_body(&drifted_kpar_bytes)
        .expect(1)
        .create();

    // Now sync. The stored `kpar_digest` should reject the drifted bytes
    // before any install happens.
    let out = run_sysand_in(&cwd, ["sync", "--default-index", &server_url], None)?;
    out.assert()
        .failure()
        .stderr(contains("sha256"))
        .stderr(contains("expected digest"));

    drifted_kpar_mock.assert();

    Ok(())
}

#[test]
fn lock_rejects_non_normalized_sysand_purl() -> Result<(), Box<dyn std::error::Error>> {
    // A `pkg:sysand/<publisher>/<name>` IRI in a project's declared usages
    // that isn't normalized (uppercase, spaces, wrong segment count, etc.)
    // must be rejected at validation time with an error that names the
    // offending IRI and shows the suggested normalized form.
    let (_temp_dir, cwd) = cli_init_json_project(
        None,
        "acme",
        "lock-rejects-non-normalized-sysand-purl",
        "1.2.3",
        None,
    )?;

    inject_usages(
        cwd.join(".project.json"),
        [format!("{PKG_SYSAND_PREFIX}Acme Labs/My.Project")],
    )?;

    let out = run_sysand_in(&cwd, ["lock"], None)?;
    out.assert()
        .failure()
        .stderr(contains(format!("{PKG_SYSAND_PREFIX}Acme Labs/My.Project")))
        .stderr(contains(format!("{PKG_SYSAND_PREFIX}acme-labs/my.project")));

    Ok(())
}

/// A transitive directory usage must be resolved relative to the project
/// that declares it, not relative to the top-level project being locked:
/// `app` uses `deps/widget`, and `widget` uses `../gadget`, which points at
/// `deps/gadget` only when resolved against `widget`'s own directory. If the
/// solver kept passing the top-level base path down, `../gadget` would land
/// outside the temporary directory and resolution would fail
#[test]
fn lock_directory_usage_transitive() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = cli_init_project_checked(None, "acme", "app", "1.2.3", None)?;

    let widget_dir = cwd.join("deps").join("widget");
    std::fs::create_dir_all(&widget_dir)?;
    init_project_dir(&widget_dir, "bravo", "widget", "1.0.0")?;

    let gadget_dir = cwd.join("deps").join("gadget");
    std::fs::create_dir_all(&gadget_dir)?;
    init_project_dir(&gadget_dir, "charlie", "gadget", "2.0.0")?;

    run_sysand_in(&cwd, ["add", "--no-lock", "--dir", "deps/widget"], None)?
        .assert()
        .success();

    run_sysand_in(
        &widget_dir,
        ["add", "--no-lock", "--dir", "../gadget"],
        None,
    )?
    .assert()
    .success();

    let out = run_sysand_in(&cwd, ["lock"], None)?;
    out.assert().success();

    let lock_file = Lockfile::read(&cwd)?.into_lock();
    let projects = lock_file.projects;

    assert_eq!(
        projects.len(),
        3,
        "expected app, widget and gadget in the lockfile, got: {projects:#?}"
    );

    // Resolved paths are relativized back against the top-level project
    // root when recorded in the lockfile
    for (name, version, expected_path) in [
        ("widget", "1.0.0", "deps/widget"),
        ("gadget", "2.0.0", "deps/gadget"),
    ] {
        let project = projects
            .iter()
            .find(|p| p.name.as_str() == name)
            .unwrap_or_else(|| panic!("`{name}` missing from lockfile: {projects:#?}"));
        assert_eq!(project.version, version.parse::<semver::Version>().unwrap());
        let [Source::Editable { editable }] = project.sources.as_slice() else {
            panic!("expected a single editable source for `{name}`, got: {project:#?}");
        };
        assert_eq!(editable.as_str(), expected_path);
    }

    Ok(())
}

/// A `--as-local-src` override in the config file whose directory has since
/// been deleted is authoritative: `lock` fails, even though a copy is still
/// installed in the env.
#[test]
fn lock_local_src_override_deleted() -> Result<(), Box<dyn std::error::Error>> {
    // `add --iri` records a resource usage, which only a `.project.json`
    // project can declare
    let (_temp_dir, cwd) = cli_init_json_project(None, "acme", "consumer", "1.0.0", None)?;

    let app_dir = cwd.join("src").join("app");
    std::fs::create_dir_all(&app_dir)?;
    // A `--as-local-src` source is installed, which needs a project checksum
    // that a `model.toml` project does not have
    write_json_project(&app_dir, "acme", "app", "1.0.0", None)?;

    let config_path = cwd.join("sysand.toml");
    run_sysand_in(
        &cwd,
        [
            "add",
            "--iri",
            "pkg:sysand/acme/app",
            "--as-local-src",
            "src/app",
            "--no-index",
        ],
        Some(config_path.as_str()),
    )?
    .assert()
    .success();
    let entries: Vec<String> = LocalDirectoryEnvironment::read(cwd.join(DEFAULT_ENV_NAME))?
        .projects()
        .iter()
        .flat_map(|p| p.identifiers.iter().cloned())
        .collect();
    assert_eq!(entries, ["pkg:sysand/acme/app"]);

    std::fs::remove_dir_all(cwd.join("src"))?;
    std::fs::remove_file(cwd.join(DEFAULT_LOCKFILE_NAME))?;

    run_sysand_in(&cwd, ["lock", "--no-index"], Some(config_path.as_str()))?
        .assert()
        .failure()
        .stderr(contains(
            "invalid source for `pkg:sysand/acme/app` in the configuration",
        ));
    assert!(!exists(cwd.join(DEFAULT_LOCKFILE_NAME)));

    Ok(())
}

/// An invalid index URL is rejected at argument parsing, and the error
/// must not echo the password, whether it came from a flag or an env var.
#[test]
fn lock_invalid_index_url_error_redacts_password() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = cli_init_project_checked(
        None,
        "acme",
        "lock-invalid-index-url-error-redacts-password",
        "1.2.3",
        None,
    )?;

    run_sysand_in(
        &cwd,
        ["lock", "--index", "https://user:hunter2@example.org/"],
        None,
    )?
    .assert()
    .failure()
    .stderr(contains("invalid value for '--index"))
    .stderr(contains(
        "`https://****@example.org/` includes username or password",
    ))
    .stderr(contains("hunter2").not());

    run_sysand_in_with(
        &cwd,
        ["lock"],
        None,
        &IndexMap::from([("SYSAND_DEFAULT_INDEX", "https://user:hunter2@example.org/")]),
    )?
    .assert()
    .failure()
    .stderr(contains(
        "invalid `SYSAND_DEFAULT_INDEX` environment variable: index URL `https://****@example.org/`",
    ))
    .stderr(contains("hunter2").not());

    Ok(())
}

#[test]
fn lock_empty_index_url_hints_at_a_stray_comma() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = cli_init_project_checked(
        None,
        "acme",
        "lock-empty-index-url-hints-at-a-stray-comma",
        "1.2.3",
        None,
    )?;

    run_sysand_in(&cwd, ["lock", "--index", "https://example.org,"], None)?
        .assert()
        .failure()
        .stderr(contains("index URL is empty"))
        .stderr(contains("hint: check for a stray `,`\n"));

    run_sysand_in_with(
        &cwd,
        ["lock"],
        None,
        &IndexMap::from([("SYSAND_INDEX", "")]),
    )?
    .assert()
    .failure()
    .stderr(contains(
        "invalid `SYSAND_INDEX` environment variable: index URL is empty",
    ))
    .stderr(contains(
        "hint: check for a stray `,`, or for `SYSAND_INDEX` set to an empty value",
    ));

    Ok(())
}

#[test]
fn lock_fail_unsatisfiable() -> Result<(), Box<dyn std::error::Error>> {
    let mut server = Server::new();
    let mut project_mocks = Vec::new();

    let a_url = mock_project(
        &mut server,
        &mut project_mocks,
        [1, 2, 1, 1],
        "acme",
        "lock_basic_http_deps_a",
        "1.0.0",
        NO_DEP,
    );

    let (_temp_dir, cwd) =
        cli_init_json_project(None, "acme", "lock-basic-http-deps", "1.2.3", None)?;

    add_iri_usages(&cwd, [(a_url, Some(">1.0.0"))])?;

    let out = run_sysand_in(&cwd, ["lock"], None)?;

    out.assert()
        .failure()
        .stderr(contains("requested version unavailable"));

    for mock in project_mocks {
        mock.assert();
    }

    Ok(())
}

/// A version an index offers whose own usages are invalid fails the lock,
/// even though another version would do or the constraint rules it out
#[test]
fn lock_fails_on_a_broken_index_version() -> Result<(), Box<dyn std::error::Error>> {
    let mut server = Server::new();

    // Spelled as the index usage below spells it
    let (kpar_bytes, info, meta) = build_index_kpar_bytes("mock", "dep", "0.1.0");
    let kpar_sha256_hex = sha256_lowercase_hex(&kpar_bytes);
    let kpar_size = kpar_bytes.len();

    let _config_mock = server
        .mock("GET", "/sysand-index-config.json")
        .with_status(404)
        .create();
    // 0.2.0 declares a usage that fails validation
    let broken = format!(
        r#"{{"version":"0.2.0","usage":[{{"resource":"pkg:sysand/Acme/Lib"}}],"kpar_size":{kpar_size},"kpar_digest":"sha256:{kpar_sha256_hex}"}}"#
    );
    let _versions_mock = server
        .mock("GET", "/mock/dep/versions.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(versions_json_body(&[
            broken,
            versions_json_entry_body("0.1.0", kpar_size, &kpar_sha256_hex),
        ]))
        .create();
    let _project_json_mock = server
        .mock("GET", "/mock/dep/0.1.0/.project.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(serde_json::to_string(&info)?)
        .create();
    let _meta_json_mock = server
        .mock("GET", "/mock/dep/0.1.0/.meta.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(serde_json::to_string(&meta)?)
        .create();

    let (_temp_dir, cwd) = cli_init_json_project(
        None,
        "acme",
        "lock-fails-on-a-broken-index-version",
        "1.2.3",
        None,
    )?;
    let mut project: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(cwd.join(".project.json"))?)?;
    project["usage"] = json!([{ "publisher": "mock", "name": "dep", "versionConstraint": "*" }]);
    std::fs::write(cwd.join(".project.json"), project.to_string())?;

    let server_url = server.url();
    let out = run_sysand_in(&cwd, ["lock", "--default-index", &server_url], None)?;
    out.assert()
        .failure()
        .stderr(contains(
            "caused by: version 0.2.0 advertises an invalid usage\n",
        ))
        .stderr(contains(
            "caused by: malformed `pkg:sysand` IRI `pkg:sysand/Acme/Lib`\n",
        ))
        .stderr(contains("can be normalized to `pkg:sysand/acme/lib`"));
    assert!(!exists(cwd.join(DEFAULT_LOCKFILE_NAME)));

    // A constraint that rules the version out does not skip it
    project["usage"] = json!([{ "publisher": "mock", "name": "dep", "versionConstraint": "<0.2" }]);
    std::fs::write(cwd.join(".project.json"), project.to_string())?;
    let out = run_sysand_in(&cwd, ["lock", "--default-index", &server_url], None)?;
    out.assert()
        .failure()
        .stderr(contains("version 0.2.0 advertises an invalid usage"));
    assert!(!exists(cwd.join(DEFAULT_LOCKFILE_NAME)));

    Ok(())
}

/// A directory usage of a project that no longer spells its publisher and
/// name as the usage does fails the lock
#[test]
fn lock_fails_on_a_misspelled_directory_usage() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = cli_init_project_checked(None, "acme", "misspelled-dir", "1.2.3", None)?;
    std::fs::create_dir_all(cwd.join("dep"))?;
    init_project_dir(&cwd.join("dep"), "Acme Labs", "My Lib", "1.0.0")?;
    run_sysand_in(
        &cwd,
        ["add", "--no-index", "--no-sync", "--dir", "dep"],
        None,
    )?
    .assert()
    .success();

    reinit_project_dir(&cwd.join("dep"), "Acme Labs", "My Library", "1.0.0")?;

    run_sysand_in(&cwd, ["lock", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains(
            "a directory usage `Acme Labs/My Lib` in `misspelled-dir` 1.2.3 resolved to version \
             1.0.0 of `Acme Labs/My Library`, but is rejected because its spelling does not match \
             the project's;\nspell the usage exactly as `Acme Labs/My Library`",
        ));

    Ok(())
}

/// A KPAR usage of a project that no longer spells its publisher and name as
/// the usage does fails the lock
#[test]
fn lock_fails_on_a_misspelled_kpar_usage() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) =
        cli_init_project_checked(None, "acme", "misspelled-kpar", "1.2.3", None)?;
    std::fs::create_dir_all(cwd.join("dep"))?;
    init_project_dir(&cwd.join("dep"), "Acme Labs", "My Lib", "1.0.0")?;
    let dep = cwd.join("dep");
    run_sysand_in(&dep, ["build", "../lib.kpar"], None)?
        .assert()
        .success();
    run_sysand_in(
        &cwd,
        ["add", "--no-index", "--no-sync", "--kpar-path", "lib.kpar"],
        None,
    )?
    .assert()
    .success();

    reinit_project_dir(&dep, "Acme Labs", "My Library", "1.0.0")?;
    run_sysand_in(&dep, ["build", "../lib.kpar"], None)?
        .assert()
        .success();

    run_sysand_in(&cwd, ["lock", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains(
            "a KPAR path usage `Acme Labs/My Lib` in `misspelled-kpar` 1.2.3 resolved to version \
             1.0.0 of `Acme Labs/My Library`",
        ));

    Ok(())
}

/// When a `dir` usage's target declares a different publisher, the
/// solver refuses it and has to say so: not only "failed to obtain
/// version of resolved usage", but which publisher was found.
#[test]
fn lock_reports_why_a_dir_usage_failed() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = cli_init_project_checked(None, "acme", "app", "1.2.3", None)?;

    let widget_dir = cwd.join("deps").join("widget");
    std::fs::create_dir_all(&widget_dir)?;
    init_project_dir(&widget_dir, "bravo", "widget", "1.0.0")?;

    run_sysand_in(
        &cwd,
        ["add", "--no-index", "--no-sync", "--dir", "deps/widget"],
        None,
    )?
    .assert()
    .success();

    // The usage was written against publisher `bravo`; the target now
    // says something else.
    reinit_project_dir(&widget_dir, "someone-else", "widget", "1.0.0")?;

    run_sysand_in(&cwd, ["lock", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains("someone-else"));

    Ok(())
}

/// A `kpar-url` takes an `http` or `https` URL; a local archive is a
/// `kpar-path`.
#[test]
fn a_kpar_url_naming_a_file_url_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd, out) = run_sysand(
        [
            "init",
            "--metamodel",
            "https://www.omg.org/spec/SysML/20250201",
            "--publisher",
            "acme",
            "--name",
            "app",
            "--version",
            "1.0.0",
        ],
        None,
    )?;
    out.assert().success();
    let manifest_path = cwd.join("model.toml");
    let manifest = std::fs::read_to_string(&manifest_path)?;
    let url = file_url_from_path(cwd.join("dep.kpar"));
    std::fs::write(
        &manifest_path,
        format!(
            r#"{manifest}
[[inline-usages]]
publisher = "acme"
name = "dep"
kpar-url = "{url}"
"#
        ),
    )?;

    run_sysand_in(&cwd, ["lock", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains(format!(
            "sets `kpar-url = \"{url}\"`, which is not an `http` or `https` URL"
        )));
    Ok(())
}

/// A `kpar-url` usage names its target, and the target is checked.
///
/// Unchecked, the usage could declare anything and `lock` would write a
/// lockfile that silently disagreed with the manifest that produced it.
///
/// The comparison is **literal**, so `Acme` against `acme` is refused.
fn kpar_url_identity_case(
    publisher: &str,
    name: &str,
) -> Result<
    (
        camino_tempfile::Utf8TempDir,
        camino::Utf8PathBuf,
        ServerGuard,
    ),
    Box<dyn std::error::Error>,
> {
    let (temp_dir, cwd, server) = served_dependency()?;

    let app = cwd.join("app");
    std::fs::create_dir_all(&app)?;
    run_sysand_in(
        &app,
        [
            "init",
            "--metamodel",
            "https://www.omg.org/spec/SysML/20250201",
            "--publisher",
            "acme",
            "--name",
            "app",
            "--version",
            "1.0.0",
        ],
        None,
    )?
    .assert()
    .success();
    let manifest_path = app.join("model.toml");
    let manifest = std::fs::read_to_string(&manifest_path)?;
    std::fs::write(
        &manifest_path,
        format!(
            r#"{manifest}
[[inline-usages]]
publisher = "{publisher}"
name = "{name}"
kpar-url = "{}/dep.kpar"
"#,
            server.url()
        ),
    )?;
    Ok((temp_dir, app, server))
}

/// The project `acme/dep` 1.0.0, built and served over HTTP at
/// `/dep.kpar`. The server is returned so it outlives the commands run
/// against it.
fn served_dependency() -> Result<
    (
        camino_tempfile::Utf8TempDir,
        camino::Utf8PathBuf,
        ServerGuard,
    ),
    Box<dyn std::error::Error>,
> {
    let (temp_dir, cwd, out) = run_sysand(
        [
            "init",
            "--metamodel",
            "https://www.omg.org/spec/SysML/20250201",
            "--publisher",
            "acme",
            "--name",
            "dep",
            "--version",
            "1.0.0",
        ],
        None,
    )?;
    out.assert().success();
    run_sysand_in(&cwd, ["build", "dep.kpar"], None)?
        .assert()
        .success();

    let mut server = Server::new();
    server
        .mock("GET", "/dep.kpar")
        .with_status(200)
        .with_header("content-type", "application/zip")
        .with_body(std::fs::read(cwd.join("dep.kpar"))?)
        .expect_at_least(1)
        .create();
    Ok((temp_dir, cwd, server))
}

/// A json project's `kparUrl` usage resolves over HTTP, and its target
/// is checked against the declared publisher and name.
fn json_kpar_url_case(
    name: &str,
) -> Result<
    (
        camino_tempfile::Utf8TempDir,
        camino::Utf8PathBuf,
        ServerGuard,
    ),
    Box<dyn std::error::Error>,
> {
    let (temp_dir, cwd, server) = served_dependency()?;
    let app = cwd.join("app");
    std::fs::create_dir_all(&app)?;
    std::fs::write(
        app.join(".project.json"),
        serde_json::to_string_pretty(&json!({
            "name": "app",
            "publisher": "acme",
            "version": "1.0.0",
            "usage": [{
                "kparUrl": format!("{}/dep.kpar", server.url()),
                "publisher": "acme",
                "name": name,
            }],
        }))?,
    )?;
    std::fs::write(
        app.join(".meta.json"),
        serde_json::to_string_pretty(&json!({
            "index": {},
            "created": "2026-01-01T00:00:00Z",
            "metamodel": "https://www.omg.org/spec/SysML/20250201",
        }))?,
    )?;
    Ok((temp_dir, app, server))
}

#[test]
fn a_json_kpar_url_usage_that_names_its_target_locks() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, app, _server) = json_kpar_url_case("dep")?;
    run_sysand_in(&app, ["lock", "--no-index"], None)?
        .assert()
        .success();
    let lockfile = std::fs::read_to_string(app.join("sysand-lock.toml"))?;
    assert!(lockfile.contains("/dep.kpar"), "lockfile: {lockfile}");
    Ok(())
}

#[test]
fn a_json_kpar_url_usage_with_the_wrong_name_is_refused() -> Result<(), Box<dyn std::error::Error>>
{
    let (_temp_dir, app, _server) = json_kpar_url_case("wrongname")?;
    run_sysand_in(&app, ["lock", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains(SPELLS_AS_DECLARED));
    Ok(())
}

const SPELLS_AS_DECLARED: &str = "is rejected because its spelling does not match the project's";

#[test]
fn a_kpar_url_usage_with_the_wrong_name_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, app, _server) = kpar_url_identity_case("acme", "wrongname")?;
    run_sysand_in(&app, ["lock", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains(SPELLS_AS_DECLARED));
    Ok(())
}

#[test]
fn a_kpar_url_usage_with_the_wrong_publisher_is_refused() -> Result<(), Box<dyn std::error::Error>>
{
    let (_temp_dir, app, _server) = kpar_url_identity_case("wrongpub", "dep")?;
    run_sysand_in(&app, ["lock", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains(SPELLS_AS_DECLARED));
    Ok(())
}

/// A difference only normalization would erase is still a difference,
/// which is what the `dir` and `kpar-path` rules say too.
#[test]
fn a_kpar_url_usage_that_differs_only_by_normalization_is_refused()
-> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, app, _server) = kpar_url_identity_case("Acme", "dep")?;
    run_sysand_in(&app, ["lock", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains(SPELLS_AS_DECLARED));
    Ok(())
}

#[test]
fn a_kpar_url_usage_that_names_its_target_locks() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, app, _server) = kpar_url_identity_case("acme", "dep")?;
    run_sysand_in(&app, ["lock", "--no-index"], None)?
        .assert()
        .success();
    Ok(())
}

/// `sync` with no lockfile resolves and writes one, and `clone` resolves
/// through its own call; neither goes through `lock`.
#[test]
fn sync_without_a_lockfile_refuses_the_same_mismatch() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, app, _server) = kpar_url_identity_case("acme", "wrongname")?;
    run_sysand_in(&app, ["sync", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains(SPELLS_AS_DECLARED));
    Ok(())
}

/// End to end. By default the standard library is provided by the
/// tooling: `lock` resolves the
/// publisher-less `kpar-url` against the metadata Sysand embeds, without
/// network or index, and `sync` installs nothing.
///
/// The lockfile records the **IRI**, not `(omg, <name>)`: resolution is
/// by IRI, and every embedded asset declares no publisher.
#[test]
fn a_toml_stdlib_usage_locks_and_syncs_offline() -> Result<(), Box<dyn std::error::Error>> {
    const IRI: &str = "https://www.omg.org/spec/KerML/20250201/Semantic-Library.kpar";
    let (_temp_dir, cwd, out) = run_sysand(
        [
            "init",
            "--metamodel",
            "https://www.omg.org/spec/KerML/20250201",
            "--publisher",
            "acme",
            "--name",
            "app",
            "--version",
            "1.0.0",
        ],
        None,
    )?;
    out.assert().success();

    let manifest_path = cwd.join("model.toml");
    let manifest = std::fs::read_to_string(&manifest_path)?;
    std::fs::write(
        &manifest_path,
        format!(
            r#"{manifest}
[[inline-usages]]
name = "Kernel Semantic Library"
kpar-url = "{IRI}"
"#
        ),
    )?;

    run_sysand_in(&cwd, ["lock", "--no-index"], None)?
        .assert()
        .success();

    let lockfile = std::fs::read_to_string(cwd.join(DEFAULT_LOCKFILE_NAME))?;
    assert!(lockfile.contains(IRI), "{lockfile}");
    assert!(
        lockfile.contains("name = \"Kernel Semantic Library\""),
        "{lockfile}"
    );
    // "provided by the tooling": no source list to install from.
    assert!(!lockfile.contains("publisher = \"omg\""), "{lockfile}");

    run_sysand_in(&cwd, ["sync", "--no-index"], None)?
        .assert()
        .success()
        .stderr(contains("nothing to do"));

    Ok(())
}

/// `--include-std` stops treating the standard library as
/// provided by the tooling and resolves it like any other `kpar-url`.
///
/// A `[[project]]` override maps the IRI to a local KPAR and takes priority
/// over the standard resolver, so the flag's effect shows in the lockfile
/// entry gaining a source.
#[test]
fn include_std_resolves_the_library_at_its_iri() -> Result<(), Box<dyn std::error::Error>> {
    const IRI: &str = "https://www.omg.org/spec/KerML/20250201/Semantic-Library.kpar";
    let (_temp_dir, cwd, out) = run_sysand(
        [
            "init",
            "--metamodel",
            "https://www.omg.org/spec/KerML/20250201",
            "--publisher",
            "acme",
            "--name",
            "app",
            "--version",
            "1.0.0",
        ],
        None,
    )?;
    out.assert().success();

    // A stand-in for the published KPAR, built here so the test needs
    // no fixture binary.
    let lib = cwd.join("lib");
    std::fs::create_dir_all(&lib)?;
    std::fs::write(
        lib.join("model.toml"),
        r#"manifest-version = "1.0"

[project]
publisher = "OMG"
name = "Kernel Semantic Library"
version = "1.0.0"
sources = ["a.kerml"]
metamodel = "https://www.omg.org/spec/KerML/20250201"
"#,
    )?;
    std::fs::write(lib.join("a.kerml"), b"package A;\n")?;
    run_sysand_in(&lib, ["build"], None)?.assert().success();

    let manifest_path = cwd.join("model.toml");
    let manifest = std::fs::read_to_string(&manifest_path)?;
    std::fs::write(
        &manifest_path,
        format!(
            r#"{manifest}
[[inline-usages]]
name = "Kernel Semantic Library"
kpar-url = "{IRI}"
"#
        ),
    )?;

    let config = cwd.join("override.toml");
    std::fs::write(
        &config,
        format!(
            r#"[[project]]
identifiers = ["{IRI}"]
sources = [{{ kpar_path = "lib/output/omg_kernel-semantic-library_1.0.0.kpar" }}]
"#
        ),
    )?;

    // Without the flag the library is provided: no source is recorded.
    run_sysand_in(&cwd, ["lock", "--no-index"], None)?
        .assert()
        .success();
    let provided = std::fs::read_to_string(cwd.join(DEFAULT_LOCKFILE_NAME))?;
    assert!(!provided.contains("kpar_path"), "{provided}");

    // With it, the same usage is resolved at its IRI like any other.
    run_sysand_in(
        &cwd,
        [
            "lock",
            "--no-index",
            "--include-std",
            "--config-file",
            config.as_str(),
        ],
        None,
    )?
    .assert()
    .success();
    let fetched = std::fs::read_to_string(cwd.join(DEFAULT_LOCKFILE_NAME))?;
    assert!(fetched.contains("kpar_path"), "{fetched}");

    Ok(())
}

/// The standard-library workspace fixture locks, with the Kernel cycle
/// accepted.
///
/// The members inherit their `metamodel` from a group, and a member that
/// inherits cannot be read as a standalone project, so the resolver has to
/// read a `dir` target inside the workspace as a member.
#[test]
fn the_stdlib_workspace_locks() -> Result<(), Box<dyn std::error::Error>> {
    let Some(sources) = stdlib_sources() else {
        return Ok(());
    };
    let (_temp_dir, cwd) = new_temp_cwd()?;
    sysand_core::stdlib_compare::stage_release_workspace(&stdlib_fixture(), &sources, &cwd)?;

    run_sysand_in(&cwd, ["lock", "--no-index"], None)?
        .assert()
        .success();

    let lock = std::fs::read_to_string(cwd.join("sysand-lock.toml"))?;
    assert_eq!(
        lock.matches("[[project]]").count(),
        10,
        "every member is in the lockfile:\n{lock}"
    );
    // Each member is recorded at its own directory, not the root's.
    for member in ["semantic-library", "systems-library", "geometry-library"] {
        assert!(
            lock.contains(&format!("editable = \"{member}\"")),
            "`{member}` must be editable at its own path:\n{lock}"
        );
    }
    Ok(())
}

/// `lock` from inside a member locks the whole workspace, into the
/// workspace root.
///
/// The target inherits its `metamodel`, which the resolver can only read
/// with the workspace table.
#[test]
fn lock_from_inside_a_member_writes_at_the_root() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    write_workspace_root(
        &cwd,
        &["app", "lib"],
        "\n[workspace.group.fam]\n\
            metamodel = \"https://www.omg.org/spec/SysML/20250201\"\n",
    )?;
    for (at, body) in [
        (
            "app",
            r#"publisher = "acme"
name = "alpha"
version = "1.0.0"
sources = []
metamodel = "https://www.omg.org/spec/SysML/20250201"

[[inline-usages]]
publisher = "acme"
name = "beta"
dir = "../lib"
"#,
        ),
        (
            "lib",
            r#"publisher = "acme"
name = "beta"
version = "1.0.0"
sources = []
metamodel.workspace = "fam"
"#,
        ),
    ] {
        let path = cwd.join(at);
        std::fs::create_dir_all(&path)?;
        std::fs::write(
            path.join("model.toml"),
            format!("manifest-version = \"1.0\"\n\n[project]\n{body}"),
        )?;
    }

    run_sysand_in(&cwd.join("app"), ["lock", "--no-index"], None)?
        .assert()
        .success();

    assert!(
        !exists(cwd.join("app/sysand-lock.toml")),
        "the lockfile belongs to the workspace, not the member it was run from"
    );
    let lock = std::fs::read_to_string(cwd.join("sysand-lock.toml"))?;
    assert_eq!(
        lock.matches("[[project]]").count(),
        2,
        "both members:\n{lock}"
    );
    Ok(())
}

/// `cwd/app`, outside every workspace, depending by `dir` on `target`,
/// where `cwd/ws` is a workspace listing only `lib` (whose `model.toml` is
/// `lib_body`) and holding the group `fam`.
fn write_app_beside_a_workspace(
    cwd: &camino::Utf8Path,
    lib_body: &str,
    target: &str,
) -> Result<camino::Utf8PathBuf, Box<dyn std::error::Error>> {
    std::fs::create_dir_all(cwd.join("ws"))?;
    write_workspace_root(
        cwd.join("ws"),
        &["lib"],
        "\n[workspace.group.fam]\n\
            metamodel = \"https://www.omg.org/spec/SysML/20250201\"\n",
    )?;
    for (at, body) in [("ws/lib", lib_body), ("ws/other", lib_body)] {
        std::fs::create_dir_all(cwd.join(at))?;
        std::fs::write(
            cwd.join(at).join("model.toml"),
            format!("manifest-version = \"1.0\"\n\n[project]\n{body}"),
        )?;
    }
    let app = cwd.join("app");
    std::fs::create_dir_all(&app)?;
    std::fs::write(
        app.join("model.toml"),
        format!(
            r#"manifest-version = "1.0"

[project]
publisher = "acme"
name = "alpha"
version = "1.0.0"
sources = []
metamodel = "https://www.omg.org/spec/SysML/20250201"

[[inline-usages]]
publisher = "acme"
name = "beta"
dir = "{target}"
"#
        ),
    )?;
    Ok(app)
}

const FAM_LIB: &str = r#"publisher = "acme"
name = "beta"
version = "1.0.0"
sources = []
metamodel.workspace = "fam"
"#;

/// A project outside every workspace may depend by `dir` on a member of an
/// unrelated workspace, though the member inherits its `metamodel`.
#[test]
fn a_project_may_depend_on_a_member_of_an_unrelated_workspace()
-> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    let app = write_app_beside_a_workspace(&cwd, FAM_LIB, "../ws/lib")?;

    run_sysand_in(&app, ["lock", "--no-index"], None)?
        .assert()
        .success();

    let lock = std::fs::read_to_string(app.join("sysand-lock.toml"))?;
    assert!(lock.contains("pkg:sysand/acme/beta"), "{lock}");
    Ok(())
}

/// Only the member a `dir` usage names is read: an invalid sibling member
/// of the unrelated workspace does not affect the lock.
#[test]
fn the_other_members_of_an_unrelated_workspace_are_not_read()
-> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    let app = write_app_beside_a_workspace(&cwd, FAM_LIB, "../ws/lib")?;
    write_workspace_root(
        cwd.join("ws"),
        &["lib", "broken"],
        "\n[workspace.group.fam]\n\
            metamodel = \"https://www.omg.org/spec/SysML/20250201\"\n",
    )?;
    std::fs::create_dir_all(cwd.join("ws/broken"))?;
    std::fs::write(cwd.join("ws/broken/model.toml"), "this is not toml = = =")?;

    run_sysand_in(&app, ["lock", "--no-index"], None)?
        .assert()
        .success();
    Ok(())
}

/// A member of an unrelated workspace that inherits from a group the
/// workspace does not have is refused.
#[test]
fn a_member_of_an_unrelated_workspace_must_resolve_against_its_workspace()
-> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    let app = write_app_beside_a_workspace(
        &cwd,
        &FAM_LIB.replace("\"fam\"", "\"nonexistent\""),
        "../ws/lib",
    )?;

    run_sysand_in(&app, ["lock", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains("nonexistent"));
    Ok(())
}

/// A project under an unrelated workspace's root that the workspace
/// neither lists nor excludes is refused.
#[test]
fn an_unlisted_project_of_an_unrelated_workspace_is_refused()
-> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    let app = write_app_beside_a_workspace(&cwd, FAM_LIB, "../ws/other")?;

    run_sysand_in(&app, ["lock", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains("neither listed in `workspace.members`"));
    Ok(())
}

/// `cwd/app`, outside every workspace, depending by `dir` on `../ws/lib`,
/// where `cwd/ws/model.toml` is `root_body`.
fn write_app_beside_a_root(
    cwd: &camino::Utf8Path,
    root_body: &str,
) -> Result<camino::Utf8PathBuf, Box<dyn std::error::Error>> {
    std::fs::create_dir_all(cwd.join("ws/lib"))?;
    std::fs::write(cwd.join("ws/model.toml"), root_body)?;
    let app = write_app_beside_a_workspace(cwd, FAM_LIB, "../ws/lib")?;
    // The helper wrote its own root and `lib`; the caller's root wins.
    std::fs::write(cwd.join("ws/model.toml"), root_body)?;
    Ok(app)
}

/// A project under an unrelated workspace's `exclude` stands alone: it
/// inherits nothing and resolves.
#[test]
fn an_excluded_project_of_an_unrelated_workspace_resolves() -> Result<(), Box<dyn std::error::Error>>
{
    let (_temp_dir, cwd) = new_temp_cwd()?;
    let app = write_app_beside_a_workspace(&cwd, FAM_LIB, "../ws/lib")?;
    write_workspace_root(cwd.join("ws"), &["other"], "exclude = [\"lib\"]\n")?;
    std::fs::write(
        cwd.join("ws/lib/model.toml"),
        r#"manifest-version = "1.0"

[project]
publisher = "acme"
name = "beta"
version = "1.0.0"
sources = []
metamodel = "https://www.omg.org/spec/SysML/20250201"
"#,
    )?;

    run_sysand_in(&app, ["lock", "--no-index"], None)?
        .assert()
        .success();
    Ok(())
}

/// A `.project.json` project that an unrelated workspace lists in `members`
/// is refused, as a workspace member is a `model.toml` project.
#[test]
fn a_json_project_listed_by_an_unrelated_workspace_is_refused()
-> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    let app = write_app_beside_a_workspace(&cwd, FAM_LIB, "../ws/lib")?;
    std::fs::remove_file(cwd.join("ws/lib/model.toml"))?;
    write_hand_written_json_project(&cwd.join("ws/lib"), "acme", "beta", "1.0.0")?;

    run_sysand_in(&app, ["lock", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains("is not a `model.toml` project"));
    Ok(())
}

/// A directory with both manifests that an unrelated workspace lists in
/// `members` is refused as ambiguous.
#[test]
fn a_project_with_both_manifests_listed_by_an_unrelated_workspace_is_ambiguous()
-> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    let app = write_app_beside_a_workspace(&cwd, FAM_LIB, "../ws/lib")?;
    write_hand_written_json_project(&cwd.join("ws/lib"), "acme", "beta", "1.0.0")?;

    run_sysand_in(&app, ["lock", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains("it is unclear whether"))
        .stderr(contains("is not a `model.toml` project").not());
    Ok(())
}

/// A `model.toml` above the project that is not valid is reported, not
/// skipped.
#[test]
fn an_invalid_model_toml_above_a_dir_usage_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    let app = write_app_beside_a_root(&cwd, "this is not toml = = =")?;

    run_sysand_in(&app, ["lock", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains("model.toml"));
    Ok(())
}

/// A `model.toml` project at `cwd/at`, with `extra` appended.
fn write_metamodel_member(
    cwd: &camino::Utf8Path,
    at: &str,
    name: &str,
    metamodel: &str,
    extra: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let path = cwd.join(at);
    std::fs::create_dir_all(&path)?;
    // A test that is about the file list writes `sources` into `extra`.
    let sources = if extra.contains("sources") {
        ""
    } else {
        "sources = []\n"
    };
    write_toml_project(
        &path,
        name,
        "1.0.0",
        &format!("{sources}metamodel = \"{metamodel}\"\n{extra}"),
    )?;
    Ok(())
}

const OMG_SYSML: &str = "https://www.omg.org/spec/SysML/20250201";

/// The metamodel direction check runs before the lockfile is written.
#[cfg(feature = "syside-kpar")]
#[test]
fn lock_refuses_a_metamodel_direction_error() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    // The Syside dependency is the extracted form of an archive, which
    // sits under the workspace root and so is excluded.
    write_workspace_root(&cwd, &["app"], "exclude = [\"lib\"]\n")?;
    write_metamodel_member(
        &cwd,
        "app",
        "alpha",
        OMG_SYSML,
        r#"
[[inline-usages]]
publisher = "acme"
name = "beta"
dir = "../lib"
"#,
    )?;
    write_syside_project(&cwd.join("lib"), "beta", "1.0.0", "Beta", json!([]))?;

    run_sysand_in(&cwd, ["lock", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains(
            "only Syside-metamodel projects may depend on Syside-metamodel projects",
        ))
        .stderr(contains("acme/alpha"))
        .stderr(contains("acme/beta"));

    assert!(
        !exists(cwd.join("sysand-lock.toml")),
        "no lockfile is written for a graph that cannot be built"
    );
    Ok(())
}

/// The release mismatch is a warning: locking succeeds and says so.
///
/// A characterisation test. The warning must reach stderr in a release
/// build as well as a debug one; nothing in the suite can see that
/// difference, so the check must not be left to a `debug_assert!`.
#[test]
fn lock_warns_on_a_metamodel_release_mismatch() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    write_workspace_root(&cwd, &["app", "lib"], "")?;
    write_metamodel_member(
        &cwd,
        "app",
        "alpha",
        OMG_SYSML,
        r#"
[[inline-usages]]
publisher = "acme"
name = "beta"
dir = "../lib"
"#,
    )?;
    write_metamodel_member(
        &cwd,
        "lib",
        "beta",
        "https://www.omg.org/spec/SysML/20230201",
        "",
    )?;

    run_sysand_in(&cwd, ["lock", "--no-index"], None)?
        .assert()
        .success()
        .stderr(contains("20250201"))
        .stderr(contains("20230201"));

    assert!(
        exists(cwd.join("sysand-lock.toml")),
        "a release mismatch is a warning, so the lockfile is still written"
    );
    Ok(())
}

/// A dependency's unparsable version is named, through the command.
///
/// The target is a **json** project: a `model.toml` target with the same
/// version is rejected by the manifest reader before the solver.
#[test]
fn lock_reports_a_non_semver_dependency_version() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    write_metamodel_member(
        &cwd,
        "app",
        "alpha",
        OMG_SYSML,
        r#"
[[inline-usages]]
publisher = "acme"
name = "beta"
dir = "../lib"
"#,
    )?;
    let lib = cwd.join("lib");
    std::fs::create_dir_all(&lib)?;
    std::fs::write(
        lib.join(".project.json"),
        r#"{"name":"beta","publisher":"acme","version":"2023-11","usage":[]}"#,
    )?;
    std::fs::write(
        lib.join(".meta.json"),
        r#"{"index":{},"created":"2026-01-01T00:00:00Z"}"#,
    )?;

    run_sysand_in(&cwd.join("app"), ["lock", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains("invalid Semantic Version `2023-11`"));
    Ok(())
}

// ---------------------------------------------------------------------
// Syside projects as dependencies, end to end.

/// A Syside json project at `dir` (the extracted form of a Syside
/// archive) declaring and exporting one package, with `usage` as its
/// usages. A Syside `model.toml` names `root` alone, and neither builds
/// nor locks until the files it reaches can be found.
#[cfg(feature = "syside-kpar")]
fn write_syside_project(
    dir: &camino::Utf8Path,
    name: &str,
    version: &str,
    package: &str,
    usage: serde_json::Value,
) -> Result<(), Box<dyn std::error::Error>> {
    write_syside_json_project(
        dir,
        name,
        version,
        usage,
        &[package],
        &[("main.sysml", format!("package {package};\n").as_bytes())],
    )
}

/// An OMG `model.toml` project at `dir` declaring one package.
#[cfg(feature = "syside-kpar")]
fn write_omg_project(
    dir: &camino::Utf8Path,
    name: &str,
    version: &str,
    package: &str,
    metamodel: &str,
    extra: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(dir)?;
    write_toml_project(
        dir,
        name,
        version,
        &format!(
            r#"sources = ["main.sysml"]
metamodel = "{metamodel}"
{extra}"#
        ),
    )?;
    std::fs::write(dir.join("main.sysml"), format!("package {package};\n"))?;
    Ok(())
}

#[cfg(feature = "syside-kpar")]
const DIRECTION_TEXT: &str =
    "only Syside-metamodel projects may depend on Syside-metamodel projects";

/// The direction rule in archive form: an OMG project with a `kpar-path`
/// usage of a built Syside KPAR.
#[cfg(feature = "syside-kpar")]
#[test]
fn an_omg_project_cannot_depend_on_a_syside_kpar() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    write_syside_project(&cwd.join("leaf-src"), "leaf", "1.0.0", "Leaf", json!([]))?;
    run_sysand_in(&cwd.join("leaf-src"), ["build", "../leaf.kpar"], None)?
        .assert()
        .success();
    let app = cwd.join("app");
    write_omg_project(
        &app,
        "app",
        "1.0.0",
        "App",
        OMG_SYSML,
        r#"
[[inline-usages]]
publisher = "acme"
name = "leaf"
kpar-path = "../leaf.kpar"
"#,
    )?;

    run_sysand_in(&app, ["lock", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains(DIRECTION_TEXT))
        .stderr(contains("acme/app"))
        .stderr(contains("acme/leaf"));
    assert!(!exists(app.join("sysand-lock.toml")));
    Ok(())
}

/// Every edge is checked, so the rule is transitive without
/// bookkeeping: an OMG project reaching a Syside leaf through an OMG
/// intermediate is refused at the intermediate's edge.
#[cfg(feature = "syside-kpar")]
#[test]
fn the_direction_rule_reaches_a_syside_leaf_through_an_omg_intermediate()
-> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    write_omg_project(
        &cwd.join("app"),
        "app",
        "1.0.0",
        "App",
        OMG_SYSML,
        r#"
[[inline-usages]]
publisher = "acme"
name = "mid"
dir = "../mid"
"#,
    )?;
    write_omg_project(
        &cwd.join("mid"),
        "mid",
        "1.0.0",
        "Mid",
        OMG_SYSML,
        r#"
[[inline-usages]]
publisher = "acme"
name = "leaf"
dir = "../leaf"
"#,
    )?;
    write_syside_project(&cwd.join("leaf"), "leaf", "1.0.0", "Leaf", json!([]))?;

    run_sysand_in(&cwd.join("app"), ["lock", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains(DIRECTION_TEXT))
        .stderr(contains("acme/mid"))
        .stderr(contains("acme/leaf"));
    Ok(())
}

/// The accepted directions, in both forms: a Syside project depending
/// on an OMG project and a Syside project by `dir`, and on an OMG
/// archive by `kpar-path`. The Syside entries export their files' names.
#[cfg(feature = "syside-kpar")]
#[test]
fn a_syside_project_may_depend_on_omg_and_syside_projects_and_archives()
-> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    write_syside_project(
        &cwd.join("app"),
        "app",
        "1.0.0",
        "App",
        json!([
            {"dir": "../omg", "publisher": "acme", "name": "omg"},
            {"dir": "../lib", "publisher": "acme", "name": "lib"},
            {"kparPath": "../deps/gadget.kpar", "publisher": "acme", "name": "gadget"},
        ]),
    )?;
    write_omg_project(&cwd.join("omg"), "omg", "1.0.0", "Omg", OMG_SYSML, "")?;
    write_syside_project(&cwd.join("lib"), "lib", "1.0.0", "Lib", json!([]))?;
    write_omg_project(
        &cwd.join("deps/gadget-src"),
        "gadget",
        "2.0.0",
        "Gadget",
        OMG_SYSML,
        "",
    )?;
    run_sysand_in(
        &cwd.join("deps/gadget-src"),
        ["build", "../gadget.kpar"],
        None,
    )?
    .assert()
    .success();

    run_sysand_in(&cwd.join("app"), ["lock", "--no-index"], None)?
        .assert()
        .success();
    let lock = Lockfile::read(cwd.join("app"))?.into_lock();
    let by_name = |name: &str| {
        lock.projects
            .iter()
            .find(|p| p.name.as_str() == name)
            .unwrap_or_else(|| panic!("`{name}` is in the lockfile"))
    };
    assert_eq!(by_name("app").exports, ["App".to_owned()]);
    assert_eq!(by_name("lib").exports, ["Lib".to_owned()]);
    assert_eq!(by_name("gadget").exports, ["Gadget".to_owned()]);
    Ok(())
}

/// The standard library stays an OMG project, and a Syside project
/// depending on it is legal and normal. The staged release workspace gains
/// a Syside member depending on the Kernel Semantic Library.
#[cfg(feature = "syside-kpar")]
#[test]
fn a_syside_project_may_depend_on_the_standard_library() -> Result<(), Box<dyn std::error::Error>> {
    let Some(sources) = stdlib_sources() else {
        return Ok(());
    };
    let (_temp_dir, cwd) = new_temp_cwd()?;
    sysand_core::stdlib_compare::stage_release_workspace(&stdlib_fixture(), &sources, &cwd)?;

    // The staged copy of the root is edited, not the shared fixture.
    let root = std::fs::read_to_string(cwd.join("model.toml"))?;
    let root = root.replacen(
        "[workspace]\n",
        "[workspace]\nexclude = [\"syside-app\"]\n",
        1,
    );
    assert!(root.contains("\"syside-app\""), "{root}");
    std::fs::write(cwd.join("model.toml"), root)?;
    write_syside_project(
        &cwd.join("syside-app"),
        "app",
        "1.0.0",
        "App",
        json!([{
            "dir": "../semantic-library",
            "publisher": "OMG",
            "name": "Kernel Semantic Library",
        }]),
    )?;

    run_sysand_in(&cwd.join("syside-app"), ["lock", "--no-index"], None)?
        .assert()
        .success();
    let lock = std::fs::read_to_string(cwd.join("syside-app/sysand-lock.toml"))?;
    assert!(lock.contains("Kernel Semantic Library"), "{lock}");
    Ok(())
}

/// The release warning runs across families: only the date is compared.
#[cfg(feature = "syside-kpar")]
#[test]
fn a_release_mismatch_warns_across_families() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    write_syside_project(
        &cwd.join("app"),
        "app",
        "1.0.0",
        "App",
        json!([{"dir": "../lib", "publisher": "acme", "name": "lib"}]),
    )?;
    write_omg_project(
        &cwd.join("lib"),
        "lib",
        "1.0.0",
        "Lib",
        "https://www.omg.org/spec/SysML/20230201",
        "",
    )?;

    run_sysand_in(&cwd.join("app"), ["lock", "--no-index"], None)?
        .assert()
        .success()
        .stderr(contains("20250201"))
        .stderr(contains("20230201"));
    assert!(exists(cwd.join("app/sysand-lock.toml")));
    Ok(())
}

/// The collision check's input is what a project exports, and a Syside
/// archive's `exports` array feeds it. Two Syside archives declaring one
/// name collide; the same two declaring different names lock.
#[cfg(feature = "syside-kpar")]
#[test]
fn two_syside_archives_exporting_one_name_collide() -> Result<(), Box<dyn std::error::Error>> {
    for (second_package, collides) in [("Shared", true), ("Other", false)] {
        let (_temp_dir, cwd) = new_temp_cwd()?;
        write_syside_project(&cwd.join("one-src"), "one", "1.0.0", "Shared", json!([]))?;
        write_syside_project(
            &cwd.join("two-src"),
            "two",
            "1.0.0",
            second_package,
            json!([]),
        )?;
        for name in ["one", "two"] {
            run_sysand_in(
                &cwd.join(format!("{name}-src")),
                ["build", &format!("../{name}.kpar")],
                None,
            )?
            .assert()
            .success();
        }
        // A Syside depender, to avoid a refusal on the direction rule.
        write_syside_project(
            &cwd.join("app"),
            "app",
            "1.0.0",
            "App",
            json!([
                {"kparPath": "../one.kpar", "publisher": "acme", "name": "one"},
                {"kparPath": "../two.kpar", "publisher": "acme", "name": "two"},
            ]),
        )?;

        let out = run_sysand_in(&cwd.join("app"), ["lock", "--no-index"], None)?;
        if collides {
            out.assert()
                .failure()
                .stderr(contains("Shared"))
                .stderr(contains("one"))
                .stderr(contains("two"));
        } else {
            out.assert().success();
        }
    }
    Ok(())
}

#[test]
fn a_usage_path_above_the_filesystem_root_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let (_temp_dir, cwd) = new_temp_cwd()?;
    let dir = "../".repeat(cwd.components().count()) + "dep";
    std::fs::write(
        cwd.join("model.toml"),
        format!(
            r#"manifest-version = "1.0"

[project]
publisher = "acme"
name = "app"
version = "1.0.0"
sources = []
metamodel = "https://www.omg.org/spec/SysML/20250201"

[[inline-usages]]
publisher = "acme"
name = "dep"
dir = "{dir}"
"#
        ),
    )?;

    run_sysand_in(&cwd, ["lock", "--no-index"], None)?
        .assert()
        .failure()
        .stderr(contains(format!(
            "path `{dir}` climbs above the filesystem root"
        )));
    Ok(())
}
