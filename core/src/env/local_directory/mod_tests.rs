// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

use std::assert_matches;
use std::str::FromStr as _;

use super::*;
use crate::context::ProjectContext;
use crate::utils::Sha256HexDigest;

fn env_with(projects: &[(&str, &str)]) -> LocalDirectoryEnvironment {
    use std::fmt::Write as _;

    let mut toml = String::from("version = \"0.2\"\n");
    for (iri, version) in projects {
        write!(
            toml,
            r#"
[[project]]
name = "example"
version = "{version}"
path = "lib/example_{version}"
identifiers = ["{iri}"]
"#
        )
        .unwrap();
    }
    LocalDirectoryEnvironment {
        lock: None,
        root_dir: Utf8PathBuf::from("/env"),
        metadata: EnvMetadata::from_str(&toml).unwrap(),
    }
}

fn uris_of(env: &LocalDirectoryEnvironment) -> Vec<String> {
    env.uris()
        .unwrap()
        .into_iter()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn uris_lists_a_project_once_however_many_versions_are_installed() {
    let env = env_with(&[
        ("urn:kpar:a", "1.0.0"),
        ("urn:kpar:b", "1.0.0"),
        ("urn:kpar:a", "2.0.0"),
    ]);
    assert_eq!(uris_of(&env), ["urn:kpar:a", "urn:kpar:b"]);

    let versions: Vec<Version> = env
        .versions("urn:kpar:a")
        .unwrap()
        .into_iter()
        .map(Result::unwrap)
        .collect();
    assert_eq!(versions, [Version::new(1, 0, 0), Version::new(2, 0, 0)]);
}

/// Builds a real `.sysand` directory holding one installed project, and
/// returns the environment alongside the checksum hashing that project's tree
/// produces.
fn env_with_installed_project(
    root: &Utf8Path,
    recorded_checksum: Option<&str>,
) -> (LocalDirectoryEnvironment, Sha256HexDigest) {
    let env_dir = root.join(".sysand");
    let project_dir = env_dir.join("lib/example_1.0.0");
    fs::create_dir_all(&project_dir).unwrap();
    fs::write(
        project_dir.join(".project.json"),
        r#"{"name":"example","version":"1.0.0"}"#,
    )
    .unwrap();
    fs::write(
        project_dir.join(".meta.json"),
        r#"{"index":{},"created":"2000-01-01T00:00:00.123456789Z"}"#,
    )
    .unwrap();

    let computed = LocalSrcProject::new_access(&project_dir, None)
        .checksum_canonical_hex()
        .unwrap()
        .unwrap();

    let checksum_line = recorded_checksum.map_or_else(String::new, |c| format!("{c}\n"));
    let toml = format!(
        r#"version = "0.2"

[[project]]
name = "example"
version = "1.0.0"
path = "lib/example_1.0.0"
identifiers = ["urn:kpar:example"]
{checksum_line}"#
    );

    let env = LocalDirectoryEnvironment {
        lock: None,
        root_dir: env_dir,
        metadata: EnvMetadata::from_str(&toml).unwrap(),
    };
    (env, computed)
}

fn src_checksum_of(env: &LocalDirectoryEnvironment) -> Sha256HexDigest {
    let project = env
        .get_project("urn:kpar:example", &"1.0.0".parse().unwrap())
        .unwrap();
    let sources = project.sources(&ProjectContext::default()).unwrap();
    match sources.as_slice() {
        [
            Source::LocalSrc {
                checksum,
                src_path: _,
            },
        ] => checksum.clone(),
        other => panic!("expected a single local src source, got: {other:?}"),
    }
}

/// An environment records the checksum of the source it installed, so
/// `sources()` reports that instead of hashing the whole project tree.
#[test]
fn installed_project_sources_reuse_the_recorded_src_checksum() {
    let dir = camino_tempfile::tempdir().unwrap();
    let recorded = "a".repeat(64);
    let (env, computed) =
        env_with_installed_project(dir.path(), Some(&format!(r#"src_cksum = "{recorded}""#)));

    assert_ne!(computed.as_str(), recorded);
    assert_eq!(src_checksum_of(&env).as_str(), recorded);

    // The same fixture without a recorded checksum falls back to hashing, and
    // that is the value a correctly recorded `src_cksum` stands in for.
    let dir = camino_tempfile::tempdir().unwrap();
    let (env, fallback) = env_with_installed_project(dir.path(), None);
    assert_eq!(src_checksum_of(&env), fallback);
    assert_eq!(fallback, computed);
}

/// A `kpar_cksum` digests the archive a project was installed from, not the
/// project tree, so it is not the checksum `sources()` reports and must not be
/// reused as one.
#[test]
fn installed_project_sources_ignore_a_recorded_kpar_checksum() {
    let dir = camino_tempfile::tempdir().unwrap();
    let archive_digest = "b".repeat(64);
    let (env, computed) = env_with_installed_project(
        dir.path(),
        Some(&format!(r#"kpar_cksum = "{archive_digest}""#)),
    );

    assert_eq!(src_checksum_of(&env), computed);
}

/// Known gap: an environment holds every installed version of a project, so
/// resolving through one is a version choice and should default a version
/// constraint the way an index does. The project handed back answers only for
/// its path, so a `pkg:sysand` usage met only by the environment admits a
/// prerelease where the index would not.
///
/// Drop the `#[should_panic]` when the environment says so itself.
#[test]
#[should_panic(expected = "an environment offers every installed version")]
fn installed_project_reports_a_source_that_may_offer_multiple_versions() {
    let dir = camino_tempfile::tempdir().unwrap();
    let (env, _computed) = env_with_installed_project(dir.path(), None);

    let project = env
        .get_project("urn:kpar:example", &"1.0.0".parse().unwrap())
        .unwrap();

    assert!(
        project.source_may_offer_multiple_versions(),
        "an environment offers every installed version of a project, but the \
         project it hands back reports a source that cannot"
    );
}

/// Installing over an editable or workspace entry of the same identifier and
/// version is an error, not a panic, and leaves the entry untouched
#[test]
fn put_project_refuses_to_overwrite_editable_or_workspace_project() {
    for (flags, kind) in [
        ("editable = true", "an editable"),
        ("editable = true\nworkspace = true", "a workspace"),
    ] {
        let toml = format!(
            r#"version = "0.2"

[[project]]
name = "example"
version = "1.0.0"
path = "../example"
identifiers = ["urn:kpar:example"]
{flags}
"#
        );
        let mut env = LocalDirectoryEnvironment {
            lock: None,
            root_dir: Utf8PathBuf::from("/env"),
            metadata: EnvMetadata::from_str(&toml).unwrap(),
        };

        let result = env.put_project("urn:kpar:example", &"1.0.0".parse().unwrap(), None, |_| {
            Err::<(), _>("the project must not be written")
        });

        let Err(PutProjectError::Write(
            err @ LocalWriteError::OverwriteNotInstalled {
                identifier: _,
                version: _,
                kind: _,
            },
        )) = result
        else {
            panic!("expected `OverwriteNotInstalled`, got {result:?}");
        };
        assert!(err.to_string().contains(kind), "{err}");
        let [existing] = env.projects() else {
            panic!("expected one project, got {:?}", env.projects());
        };
        assert!(existing.path.is_editable());
        assert_eq!(existing.path.as_str(), "../example");
    }
}

#[test]
fn an_editable_path_above_the_filesystem_root_is_refused() {
    let toml = r#"version = "0.2"

[[project]]
name = "example"
version = "1.0.0"
path = "../../example"
identifiers = ["urn:kpar:example"]
editable = true
"#;
    let env = LocalDirectoryEnvironment {
        lock: None,
        root_dir: Utf8PathBuf::from(if cfg!(windows) { "C:\\env" } else { "/env" }),
        metadata: EnvMetadata::from_str(toml).unwrap(),
    };
    assert_matches!(
        env.get_project("urn:kpar:example", &"1.0.0".parse().unwrap()),
        Err(LocalReadError::PathAboveRoot { file: _, path }) if &*path == "../../example"
    );
}
