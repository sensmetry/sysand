// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

use crate::project::snapshot_testing::PutManifest as _;
use std::{collections::HashMap, num::NonZeroU64};

use fluent_uri::Iri;
use indexmap::IndexMap;
use semver::Version;

use crate::{
    env::{
        ProjectChecksumResult, ReadEnvironment as _, WriteEnvironment as _,
        memory::MemoryStorageEnvironment, utils::clone_project,
    },
    lock::{Lock, Project, Source},
    model::{InterchangeProjectInfo, InterchangeProjectMetadata, ProjectName, ProjectPublisher},
    paths::{DirectoryPath, EditablePath, FilePath},
    project::{ProjectChecksum, ProjectRead as _, memory::InMemoryProject},
    sync::{SyncError, SyncOutcome, SyncedProject, do_sync, try_install},
    utils::Sha256HexDigest,
};

fn digest(hex: &str) -> Sha256HexDigest {
    Sha256HexDigest::parse(hex.to_owned()).unwrap()
}

fn checked_dir(path: &str) -> DirectoryPath {
    DirectoryPath::parse(path).unwrap()
}

fn new_env() -> MemoryStorageEnvironment<InMemoryProject> {
    MemoryStorageEnvironment::<InMemoryProject>::new()
}

fn storage_example() -> InMemoryProject {
    let mut storage = InMemoryProject::new();

    storage
        .put_project(
            &InterchangeProjectInfo {
                name: ProjectName::parse("install_test".to_owned()).unwrap(),
                publisher: None,
                description: None,
                version: Version::new(1, 2, 3),
                license: None,
                maintainer: vec![],
                website: None,
                topic: vec![],
                usage: vec![],
            }
            .into(),
            &InterchangeProjectMetadata {
                index: Some(IndexMap::new()),
                root: None,
                exports: None,
                created: jiff::Timestamp::new(1, 2).unwrap(),
                metamodel: None,
                includes_derived: None,
                includes_implied: None,
                checksum: None,
            }
            .into(),
            true,
        )
        .unwrap();

    storage
}

#[test]
fn not_installed_project_not_found() {
    let uri = "urn:kpar:install_test";
    let env = new_env();

    assert!(!env.has(uri).unwrap());
}

#[test]
fn installed_projects_are_found() {
    let storage = storage_example();

    let uri = "urn:kpar:install_test";
    let version = Version::new(1, 2, 3);
    let checksum = storage.checksum_canonical_variant().unwrap();
    let mut env = new_env();
    env.put_project(uri, &version, Some(checksum.clone()), |p| {
        clone_project(&storage, p, true).map(|_| ())
    })
    .unwrap();

    assert_eq!(
        env.has_version_verified(uri, &version, &checksum).unwrap(),
        ProjectChecksumResult::Match
    );

    assert_eq!(
        env.has_version_verified(
            uri,
            &version,
            &ProjectChecksum::Project(digest(&"0".repeat(64)))
        )
        .unwrap(),
        ProjectChecksumResult::Mismatch
    );

    assert_eq!(
        env.has_version_verified("not_uri", &version, &checksum)
            .unwrap(),
        ProjectChecksumResult::VersionNotFound
    );
}

#[test]
fn try_install_installs_project() {
    let storage = storage_example();

    let uri = "urn:kpar:install_test";
    let checksum = storage.checksum_canonical_variant().unwrap();
    let mut env = new_env();

    let definition = storage.get_project().unwrap().unwrap();
    try_install::<_, InMemoryProject, !, !, _>(
        uri,
        &Version::new(1, 2, 3),
        &checksum,
        storage,
        definition,
        &mut env,
    )
    .unwrap();

    let uris = env.uris().unwrap();

    assert_eq!(uris.len(), 1);
    assert_eq!(uris.first().unwrap().as_ref().unwrap(), uri);

    let versions = env.versions(uri).unwrap();

    assert_eq!(versions.len(), 1);
    assert_eq!(
        versions.first().unwrap().as_ref().unwrap(),
        &Version::new(1, 2, 3)
    );
}

#[test]
fn try_install_fails_to_install_wrong_checksum() {
    let storage = storage_example();

    let uri = "urn:kpar:install_test";
    let checksum = ProjectChecksum::Project(digest(&"0".repeat(64)));
    let mut env = new_env();

    let SyncError::BadChecksum {
        id: iri,
        expected,
        actual,
    } = try_install::<_, _, !, !, _>(
        &uri,
        &Version::new(1, 2, 3),
        &checksum,
        &storage,
        storage.get_project().unwrap().unwrap(),
        &mut env,
    )
    .unwrap_err()
    else {
        panic!()
    };

    assert_eq!(iri, uri);
    assert_eq!(expected, checksum);
    assert_eq!(
        actual,
        ProjectChecksum::Project(digest(
            "9612357c41e64a174582b813ca2f1695fd11baf7166624ea2bdf76b406ee2d71"
        ))
    );

    let uris: Vec<String> = env
        .uris()
        .unwrap()
        .into_iter()
        .collect::<Result<_, _>>()
        .unwrap();

    assert_eq!(uris, Vec::<String>::new());
}

#[test]
fn has_version_verified_different_checksum_kinds() {
    let storage = storage_example();
    let uri = "urn:kpar:install_test";
    let version = Version::new(1, 2, 3);
    let project_checksum = storage.checksum_canonical_variant().unwrap();
    // InMemoryProject always produces ProjectChecksum::Project; flip to Kpar to trigger mismatch
    let kpar_checksum = match &project_checksum {
        ProjectChecksum::Project(c) => ProjectChecksum::Kpar(c.clone()),
        ProjectChecksum::Kpar(c) => ProjectChecksum::Project(c.clone()),
    };
    let mut env = new_env();
    env.put_project(uri, &version, Some(project_checksum), |p| {
        clone_project(&storage, p, true).map(|_| ())
    })
    .unwrap();

    assert_eq!(
        env.has_version_verified(uri, &version, &kpar_checksum)
            .unwrap(),
        ProjectChecksumResult::DifferentChecksumKinds
    );
}

#[test]
fn has_version_verified_version_not_found_for_known_uri() {
    let storage = storage_example();
    let uri = "urn:kpar:install_test";
    let version = Version::new(1, 2, 3);
    let checksum = storage.checksum_canonical_variant().unwrap();
    let mut env = new_env();
    env.put_project(uri, &version, Some(checksum.clone()), |p| {
        clone_project(&storage, p, true).map(|_| ())
    })
    .unwrap();

    assert_eq!(
        env.has_version_verified(uri, &"9.9.9".parse().unwrap(), &checksum)
            .unwrap(),
        ProjectChecksumResult::VersionNotFound
    );
}

// --- do_sync outcome ------------------------------------------------------

type NoRemoteSrc = fn(&Iri<String>, Sha256HexDigest) -> Result<InMemoryProject, !>;
type NoKparPath = fn(FilePath, NonZeroU64, Sha256HexDigest) -> InMemoryProject;
type NoRemoteKpar = fn(&Iri<String>, NonZeroU64, Sha256HexDigest) -> Result<InMemoryProject, !>;
type NoGit = fn(&Iri<String>) -> Result<InMemoryProject, !>;
type NoEditable = fn(EditablePath) -> Result<InMemoryProject, !>;

const URI: &str = "urn:kpar:install_test";

fn example_checksum() -> Sha256HexDigest {
    match storage_example().checksum_canonical_variant().unwrap() {
        ProjectChecksum::Project(c) | ProjectChecksum::Kpar(c) => c,
    }
}

fn local_src_entry() -> Project {
    Project {
        publisher: None,
        name: ProjectName::parse("install_test".to_owned()).unwrap(),
        version: Version::new(1, 2, 3),
        exports: vec![],
        identifiers: vec![URI.into()],
        usages: vec![],
        sources: vec![Source::LocalSrc {
            src_path: checked_dir("install_test"),
            checksum: example_checksum(),
        }],
    }
}

fn lock_of(projects: Vec<Project>) -> Lock {
    Lock {
        lock_version: String::new(),
        projects,
    }
}

fn run_sync(
    lock: &Lock,
    env: &mut MemoryStorageEnvironment<InMemoryProject>,
    no_prune: bool,
) -> (
    Result<(), SyncError<!, !, MemoryStorageEnvironment<InMemoryProject>>>,
    SyncOutcome,
) {
    let mut outcome = SyncOutcome::default();
    let result = do_sync(
        lock,
        env,
        None::<NoEditable>,
        Some(|_src_path: DirectoryPath| storage_example()),
        None::<NoRemoteSrc>,
        None::<NoKparPath>,
        None::<NoRemoteKpar>,
        None::<NoRemoteKpar>,
        None::<NoGit>,
        &HashMap::default(),
        no_prune,
        &mut outcome,
    );
    (result, outcome)
}

fn install_extra(env: &mut MemoryStorageEnvironment<InMemoryProject>) {
    let storage = storage_example();
    let checksum = storage.checksum_canonical_variant().unwrap();
    env.put_project(
        "urn:kpar:extra",
        &"0.1.0".parse().unwrap(),
        Some(checksum),
        |p| clone_project(&storage, p, true).map(|_| ()),
    )
    .unwrap();
}

fn synced(iri: &str, version: &str) -> SyncedProject {
    SyncedProject {
        iri: iri.into(),
        version: version.parse().unwrap(),
    }
}

fn env_uris(env: &MemoryStorageEnvironment<InMemoryProject>) -> Vec<String> {
    let mut uris: Vec<String> = env
        .uris()
        .unwrap()
        .into_iter()
        .map(Result::unwrap)
        .collect();
    uris.sort();
    uris.dedup();
    uris
}

#[test]
fn sync_outcome_reports_install_then_keep() {
    let lock = lock_of(vec![local_src_entry()]);
    let mut env = new_env();

    let (result, outcome) = run_sync(&lock, &mut env, false);
    result.unwrap();
    assert_eq!(outcome.installed, vec![synced(URI, "1.2.3")]);
    assert!(outcome.kept.is_empty() && outcome.pruned.is_empty());
    assert!(outcome.wrote());

    let (result, outcome) = run_sync(&lock, &mut env, false);
    result.unwrap();
    assert_eq!(outcome.kept, vec![synced(URI, "1.2.3")]);
    assert!(outcome.installed.is_empty() && outcome.pruned.is_empty());
    assert!(!outcome.wrote());
}

#[test]
fn sync_outcome_reports_pruned_unless_no_prune() {
    let mut env = new_env();
    install_extra(&mut env);
    let lock = lock_of(vec![local_src_entry()]);

    let (result, outcome) = run_sync(&lock, &mut env, true);
    result.unwrap();
    assert_eq!(outcome.pruned, Vec::new());
    assert_eq!(env_uris(&env), vec!["urn:kpar:extra", URI]);

    let (result, outcome) = run_sync(&lock, &mut env, false);
    result.unwrap();
    assert_eq!(outcome.pruned, vec![synced("urn:kpar:extra", "0.1.0")]);
    assert_eq!(outcome.kept, vec![synced(URI, "1.2.3")]);
    assert_eq!(env_uris(&env), vec![URI]);
}

// --- do_sync checks against the lockfile ---------------------------------

/// Sync `lock`, whose projects all come from git, each the project
/// `storage_example()` gives
fn run_sync_git(
    lock: &Lock,
    env: &mut MemoryStorageEnvironment<InMemoryProject>,
) -> Result<(), SyncError<!, !, MemoryStorageEnvironment<InMemoryProject>>> {
    do_sync(
        lock,
        env,
        None::<NoEditable>,
        None::<fn(DirectoryPath) -> InMemoryProject>,
        None::<NoRemoteSrc>,
        None::<NoKparPath>,
        None::<NoRemoteKpar>,
        None::<NoRemoteKpar>,
        Some(|_remote_git: &Iri<String>| -> Result<InMemoryProject, !> { Ok(storage_example()) }),
        &HashMap::default(),
        false,
        &mut SyncOutcome::default(),
    )
}

fn git_entry() -> Project {
    Project {
        sources: vec![Source::RemoteGit {
            remote_git: Iri::parse("https://example.com/install_test.git".to_owned()).unwrap(),
        }],
        ..local_src_entry()
    }
}

#[test]
fn sync_refuses_a_project_unlike_the_lock() {
    for (entry, field, expected, actual) in [
        (
            Project {
                publisher: Some(ProjectPublisher::parse("acme".to_owned()).unwrap()),
                ..local_src_entry()
            },
            "publisher",
            "acme",
            "<none>",
        ),
        (
            Project {
                name: ProjectName::parse("other".to_owned()).unwrap(),
                ..local_src_entry()
            },
            "name",
            "other",
            "install_test",
        ),
        (
            Project {
                version: Version::new(9, 9, 9),
                ..local_src_entry()
            },
            "version",
            "9.9.9",
            "1.2.3",
        ),
    ] {
        let mut env = new_env();
        let (result, outcome) = run_sync(&lock_of(vec![entry]), &mut env, false);
        match result {
            Err(SyncError::ProjectMismatch(mismatch)) => {
                assert_eq!(
                    (
                        mismatch.field,
                        mismatch.expected.as_str(),
                        mismatch.actual.as_str()
                    ),
                    (field, expected, actual)
                );
                assert_eq!(mismatch.source_kind, "src_path");
            }
            other => panic!("{field}: {other:?}"),
        }
        assert!(!outcome.wrote(), "{field}");
        assert!(env_uris(&env).is_empty(), "{field}");
    }
}

/// The lockfile does not pin a git source to a commit, so the version at the
/// URL may have changed since locking; the publisher and name may not
#[test]
fn sync_checks_a_git_project_but_not_its_version() {
    let mut env = new_env();
    let moved = Project {
        version: Version::new(9, 9, 9),
        ..git_entry()
    };
    run_sync_git(&lock_of(vec![moved]), &mut env).unwrap();

    let renamed = Project {
        name: ProjectName::parse("other".to_owned()).unwrap(),
        ..git_entry()
    };
    match run_sync_git(&lock_of(vec![renamed]), &mut new_env()) {
        Err(SyncError::ProjectMismatch(mismatch)) => {
            assert_eq!(
                (mismatch.field, mismatch.source_kind),
                ("name", "remote_git")
            );
        }
        other => panic!("{other:?}"),
    }
}
