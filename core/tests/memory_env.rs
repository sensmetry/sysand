// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

use std::{
    collections::HashMap,
    io::{Cursor, Read as _},
};

use fluent_uri::Iri;
use indexmap::IndexMap;
use semver::Version;
use sysand_core::{
    env::{
        ReadEnvironment as _, WriteEnvironment as _,
        memory::MemoryStorageEnvironment,
        utils::{CloneError, clone_project},
    },
    info::do_info,
    model::{InterchangeProjectInfo, InterchangeProjectMetadata, ProjectName},
    project::{
        ProjectMut as _, ProjectRead as _,
        memory::{InMemoryError, InMemoryProject},
        utils::Identifier,
    },
    resolve::memory::{AcceptAll, MemoryResolver},
};
use typed_path::Utf8UnixPath;

/// The json project the documents are.
fn json_project(
    info: &sysand_core::model::InterchangeProjectInfoRaw,
    meta: &sysand_core::model::InterchangeProjectMetadataRaw,
) -> sysand_core::project::ManifestSnapshot {
    sysand_core::project::ManifestSnapshot::from_definition(
        sysand_core::project::JsonDefinition::new(info.clone(), meta.clone())
            .expect("valid documents"),
    )
}

#[test]
fn env_basic() {
    let memory_environment = MemoryStorageEnvironment::<InMemoryProject>::new();

    assert!(memory_environment.projects.is_empty());
}

#[test]
fn env_manual_install() -> Result<(), Box<dyn std::error::Error>> {
    let mut memory_environment = MemoryStorageEnvironment::<InMemoryProject>::new();
    let iri = Iri::parse("urn:sysand_test:1").unwrap().to_owned();

    let info = InterchangeProjectInfo {
        name: ProjectName::parse("env_manual_install".to_owned()).unwrap(),
        publisher: None,
        description: None,
        version: Version::new(1, 2, 3),
        license: None,
        maintainer: vec![],
        website: None,
        topic: vec![],
        usage: vec![],
    }
    .into();

    let mut index = IndexMap::new();
    index.insert(
        "SomePackage".to_owned(),
        Utf8UnixPath::new("SomePackage.sysml").to_path_buf(),
    );

    let meta = InterchangeProjectMetadata {
        index: Some(index),
        root: None,
        exports: None,
        created: jiff::Timestamp::new(1, 2).unwrap(),
        metamodel: None,
        includes_derived: None,
        includes_implied: None,
        checksum: None,
    }
    .into();

    let mut source_project = InMemoryProject::default();

    source_project.put_manifest(
        &json_project(&info, &meta),
        sysand_core::project::JsonDocuments::Both,
        true,
    )?;

    let source_path = Utf8UnixPath::new("SomePackage.sysml");
    let source_code = "package SomePackage;";

    source_project.write_source(source_path, &mut Cursor::new(source_code), true)?;

    memory_environment.put_project(iri.as_str(), &"1.2.3".parse().unwrap(), None, |p| {
        clone_project(&source_project, p, true)?;

        Ok::<(), CloneError<InMemoryError, InMemoryError>>(())
    })?;

    let target_project = memory_environment.get_project(iri.as_str(), &"1.2.3".parse().unwrap())?;

    assert_eq!(target_project.info, Some(info.clone()));
    assert_eq!(target_project.meta, Some(meta.clone()));

    let mut read_source_code = String::new();

    target_project
        .read_source(source_path)?
        .read_to_string(&mut read_source_code)?;

    assert_eq!(read_source_code, source_code);

    let resolver = MemoryResolver {
        iri_predicate: AcceptAll {},
        projects: HashMap::from([(
            Identifier::from_iri_owned(iri.clone()),
            vec![source_project.clone()],
        )]),
    };

    let resolved_project = do_info(&iri, &resolver)?;

    assert_eq!(resolved_project.into_json(), Some((info, meta)));

    Ok(())
}
