// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

use std::{assert_matches, collections::HashMap};

use indexmap::IndexMap;

use super::{EnvInstallError, do_env_install_project};
use crate::{
    env::{ReadEnvironment as _, memory::MemoryStorageEnvironment},
    model::{
        InterchangeProjectInfoRaw, InterchangeProjectMetadataRaw, ProjectName, ProjectPublisher,
    },
    project::{ProjectRead as _, memory::InMemoryProject, utils::Identifier},
};

fn project(publisher: Option<&str>, name: &str) -> InMemoryProject {
    InMemoryProject {
        info: Some(InterchangeProjectInfoRaw {
            name: name.to_owned(),
            publisher: publisher.map(ToOwned::to_owned),
            description: None,
            version: "1.0.0".to_owned(),
            license: None,
            maintainer: vec![],
            website: None,
            topic: vec![],
            usage: vec![],
        }),
        meta: Some(InterchangeProjectMetadataRaw {
            index: Some(IndexMap::new()),
            root: None,
            exports: None,
            created: "2026-01-01T00:00:00Z".to_owned(),
            metamodel: None,
            includes_derived: None,
            includes_implied: None,
            checksum: None,
        }),
        files: HashMap::new(),
        model_toml: None,
        nominal_sources: vec![],
        source_may_offer_multiple_versions: false,
    }
}

/// Installs `storage` as `identifier` into an empty environment, returning
/// the environment and whether the install succeeded.
fn install(
    identifier: &str,
    storage: &InMemoryProject,
) -> (MemoryStorageEnvironment<InMemoryProject>, bool) {
    let mut env = MemoryStorageEnvironment::default();
    let definition = storage.get_project().unwrap().unwrap();
    let result = do_env_install_project(
        identifier,
        &"1.0.0".parse().unwrap(),
        storage,
        definition,
        None,
        &mut env,
        false,
        false,
    );
    if let Err(e) = &result {
        assert_matches!(
            e,
            EnvInstallError::IdentityMismatch {
                identifier: _,
                project: _,
            }
        );
    }
    (env, result.is_ok())
}

fn from_project(publisher: &str, name: &str) -> String {
    Identifier::from_project(
        &ProjectPublisher::parse(publisher.to_owned()).unwrap(),
        &ProjectName::parse(name.to_owned()).unwrap(),
    )
    .into_string()
}

#[test]
fn installs_under_the_identifier_of_its_own_publisher_and_name() {
    for (publisher, name) in [("Acme Labs", "My Lib"), ("Foo & Bar", "My Dep")] {
        let identifier = from_project(publisher, name);
        let (env, installed) = install(&identifier, &project(Some(publisher), name));
        assert!(installed, "{identifier}");
        assert!(env.has(&identifier).unwrap());
    }
}

#[test]
fn refuses_a_name_derived_identifier_of_another_project() {
    for (identifier, publisher) in [
        // Another publisher
        ("pkg:sysand/acme/my-lib", Some("Acme Labs")),
        // No publisher at all
        ("pkg:sysand/acme-labs/my-lib", None),
        // The normalized form of `Foo & Bar`, which is not an index
        // spelling, so its project is identified by a `urn:sysand` IRI
        ("pkg:sysand/foo-bar/my-lib", Some("Foo & Bar")),
    ] {
        let (env, installed) = install(identifier, &project(publisher, "My Lib"));
        assert!(!installed, "{identifier}");
        assert!(!env.has(identifier).unwrap());
    }
    let identifier = from_project("Foo & Bar", "Other");
    let (_, installed) = install(&identifier, &project(Some("Foo & Bar"), "My Lib"));
    assert!(!installed, "{identifier}");
}

#[test]
fn installs_under_any_other_iri() {
    let (env, installed) = install("urn:kpar:my-lib", &project(None, "My Lib"));
    assert!(installed);
    assert!(env.has("urn:kpar:my-lib").unwrap());
}
