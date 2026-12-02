// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

use std::collections::HashMap;

use crate::{
    env::{
        ReadEnvironment as _, WriteEnvironment as _,
        memory::MemoryStorageEnvironment,
        utils::{CloneError, clone_project},
    },
    init::do_init_memory,
    model::{InterchangeProjectInfoRaw, InterchangeProjectMetadataRaw},
    project::{
        ProjectDefinition, ProjectRead as _,
        memory::{InMemoryError, InMemoryProject},
    },
};

/// A json project: an environment holds copies, and only a json project
/// is copied.
fn json_project(name: &str, version: &str) -> InMemoryProject {
    InMemoryProject::from_info_meta(
        InterchangeProjectInfoRaw::minimal(name.to_owned(), version.to_owned()),
        InterchangeProjectMetadataRaw::minimal("1970-01-01T00:00:00Z".to_owned()),
    )
}

/// The name and version of a project, which tell the projects of a test
/// apart.
fn name_and_version(project: &InMemoryProject) -> (String, String) {
    let definition = project
        .get_project()
        .unwrap()
        .expect("a project with a manifest");
    (definition.name().to_owned(), definition.version())
}

fn new_env() -> MemoryStorageEnvironment<InMemoryProject> {
    MemoryStorageEnvironment::<InMemoryProject>::new()
}

/// Every project here is an OMG SysML one: which metamodel an
/// environment holds is not what these tests are about, and a project
/// without one is a file the reader refuses.
fn sysml() -> String {
    "https://www.omg.org/spec/SysML/20250201".to_owned()
}

#[test]
fn write_environment() {
    let uri1 = "urn:kpar:first".to_owned();
    let uri2 = "urn:kpar:second".to_owned();
    let version = semver::Version::new(0, 0, 1);
    let project1 = json_project("First", &version.to_string());
    let c1 = project1.checksum_canonical_variant().unwrap();
    let project2 = json_project("Second", &version.to_string());
    let c2 = project2.checksum_canonical_variant().unwrap();
    let mut env = new_env();

    env.put_project(&uri1, &version, Some(c1), |p| {
        clone_project(&project1, p, true)?;

        Ok::<(), CloneError<InMemoryError, InMemoryError>>(())
    })
    .unwrap();

    assert_eq!(env.projects.len(), 1);
    assert_eq!(
        env.projects[&uri1][&version]
            .get_project()
            .unwrap()
            .and_then(ProjectDefinition::into_json),
        project1
            .get_project()
            .unwrap()
            .and_then(ProjectDefinition::into_json)
    );

    env.put_project(&uri2, &version, Some(c2), |p| {
        clone_project(&project2, p, true)?;

        Ok::<(), CloneError<InMemoryError, InMemoryError>>(())
    })
    .unwrap();

    assert_eq!(env.projects.len(), 2);
    assert_eq!(
        env.projects[&uri2][&version]
            .get_project()
            .unwrap()
            .and_then(ProjectDefinition::into_json),
        project2
            .get_project()
            .unwrap()
            .and_then(ProjectDefinition::into_json)
    );

    env.del_project_version(&uri1, &version).unwrap();

    assert_eq!(env.projects.len(), 1);
    assert!(!env.projects.contains_key(&uri1));

    env.del_uri(&uri2).unwrap();

    assert!(env.projects.is_empty());
    assert!(!env.projects.contains_key(&uri2));
}

#[test]
fn read_environment() {
    let iri = "urn:kpar:first".to_owned();
    let version = semver::Version::new(0, 0, 1);
    let project = do_init_memory("First", "acme", version.to_string(), None, sysml()).unwrap();
    let env = MemoryStorageEnvironment {
        projects: HashMap::from([(
            iri.clone(),
            HashMap::from([(version.clone(), project.clone())]),
        )]),
    };

    let uris = env.uris().unwrap();
    assert_eq!(
        vec![&iri],
        uris.iter()
            .map(|uri| uri.as_ref().unwrap())
            .collect::<Vec<_>>()
    );

    let versions = env.versions(&iri).unwrap();
    assert_eq!(
        vec![&version],
        versions
            .iter()
            .map(|version| version.as_ref().unwrap())
            .collect::<Vec<_>>()
    );

    let get_project = env.get_project(iri, &version).unwrap();
    assert_eq!(name_and_version(&project), name_and_version(&get_project));
}

#[test]
fn from() {
    let version1 = semver::Version::new(0, 0, 1);
    let version2 = semver::Version::new(0, 1, 0);
    let version3 = semver::Version::new(0, 0, 1);
    let project1 =
        do_init_memory("First 0.0.1", "acme", version1.to_string(), None, sysml()).unwrap();
    let project2 =
        do_init_memory("First 0.1.0", "acme", version2.to_string(), None, sysml()).unwrap();
    let project3 = do_init_memory("Second", "acme", version3.to_string(), None, sysml()).unwrap();
    let env = MemoryStorageEnvironment::<InMemoryProject>::from([
        ("urn:kpar:first".into(), version1.clone(), project1.clone()),
        ("urn:kpar:first".into(), version2.clone(), project2.clone()),
        ("urn:kpar:second".into(), version3.clone(), project3.clone()),
    ]);

    assert_eq!(
        name_and_version(&project1),
        name_and_version(&env.get_project("urn:kpar:first", &version1).unwrap())
    );
    assert_eq!(
        name_and_version(&project2),
        name_and_version(&env.get_project("urn:kpar:first", &version2).unwrap())
    );
    assert_eq!(
        name_and_version(&project3),
        name_and_version(&env.get_project("urn:kpar:second", &version3).unwrap())
    );
    assert_eq!(env.projects.len(), 2);
    assert_eq!(env.projects["urn:kpar:first"].len(), 2);
}

#[test]
fn try_from() {
    let project1 = do_init_memory("First 0.0.1", "acme", "0.0.1", None, sysml()).unwrap();
    let project2 = do_init_memory("First 0.1.0", "acme", "0.1.0", None, sysml()).unwrap();
    let project3 = do_init_memory("Second", "acme", "0.0.1", None, sysml()).unwrap();
    let env = MemoryStorageEnvironment::<InMemoryProject>::try_from([
        ("urn:kpar:first".into(), project1.clone()),
        ("urn:kpar:first".into(), project2.clone()),
        ("urn:kpar:second".into(), project3.clone()),
    ])
    .unwrap();

    assert_eq!(
        name_and_version(&project1),
        name_and_version(
            &env.get_project("urn:kpar:first", &"0.0.1".parse().unwrap())
                .unwrap()
        )
    );
    assert_eq!(
        name_and_version(&project2),
        name_and_version(
            &env.get_project("urn:kpar:first", &"0.1.0".parse().unwrap())
                .unwrap()
        )
    );
    assert_eq!(
        name_and_version(&project3),
        name_and_version(
            &env.get_project("urn:kpar:second", &"0.0.1".parse().unwrap())
                .unwrap()
        )
    );
    assert_eq!(env.projects.len(), 2);
    assert_eq!(env.projects["urn:kpar:first"].len(), 2);
}
