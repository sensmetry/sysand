// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

use crate::project::snapshot_testing::PutManifest as _;
use std::collections::HashMap;

use indexmap::IndexMap;
use typed_path::Utf8UnixPath;

use crate::{
    context::ProjectContext,
    lock::Source,
    manifest::edit::DocumentMut,
    model::{
        InterchangeProjectChecksumRaw, InterchangeProjectInfoRaw, InterchangeProjectMetadataRaw,
        KerMlChecksumAlg,
    },
    project::{
        ProjectChecksum, ProjectDefinition, ProjectFormat, ProjectMut, ProjectRead,
        VersionAndUsage, hash_reader,
        memory::{InMemoryError, InMemoryProject},
        reference::ProjectReference,
    },
    utils::lowercase_hex,
};

fn digest(hex: &str) -> crate::utils::Sha256HexDigest {
    crate::utils::Sha256HexDigest::parse(hex.to_owned()).unwrap()
}

#[test]
fn sanity_check_hasher() -> Result<(), Box<dyn std::error::Error>> {
    let input = "FooBarBaz";

    // echo -n "FooBarBaz" | sha256sum
    assert_eq!(
        lowercase_hex(hash_reader(&mut std::io::Cursor::new(input))?),
        "4da8b89a905445e96dd0ab6c9be9a72c8b0ffc686a57a3cc6808a8952a3560ed"
    );

    Ok(())
}

#[test]
fn canonicalization_no_checksums() -> Result<(), Box<dyn std::error::Error>> {
    let project = InMemoryProject {
        info: Some(InterchangeProjectInfoRaw {
            name: "canonicalization".to_owned(),
            publisher: None,
            description: None,
            version: "1.2.3".to_owned(),
            license: None,
            maintainer: vec![],
            website: None,
            topic: vec![],
            usage: vec![],
        }),
        meta: Some(InterchangeProjectMetadataRaw {
            index: Some(IndexMap::default()),
            root: None,
            exports: None,
            created: "123".to_owned(),
            metamodel: None,
            includes_derived: None,
            includes_implied: None,
            checksum: Some(IndexMap::from([(
                "MyFile.txt".to_owned(),
                InterchangeProjectChecksumRaw {
                    algorithm: KerMlChecksumAlg::None.to_string(),
                    value: String::new(),
                },
            )])),
        }),
        files: HashMap::from([(
            Utf8UnixPath::new("MyFile.txt").to_path_buf(),
            "FooBarBaz".to_owned(),
        )]),
        model_toml: None,
        nominal_sources: vec![],
        source_may_offer_multiple_versions: false,
    };

    let canonical_info = super::canonicalize_meta(&project, project.meta.clone().unwrap())?;

    let Some(checksums) = canonical_info.checksum else {
        panic!()
    };

    assert_eq!(checksums.len(), 1);
    assert_eq!(
        checksums.get("MyFile.txt"),
        Some(&InterchangeProjectChecksumRaw {
            value: "4da8b89a905445e96dd0ab6c9be9a72c8b0ffc686a57a3cc6808a8952a3560ed".to_owned(),
            algorithm: KerMlChecksumAlg::Sha256.to_string()
        })
    );

    Ok(())
}

/// A project that keeps the default `format` answers json without saying
/// anything.
#[test]
fn a_project_that_does_not_say_is_json() {
    assert_eq!(Silent.format().expect("infallible"), ProjectFormat::Json);
}

/// A project that says nothing about its format: it keeps the default
/// `format`.
#[derive(Debug)]
struct Silent;

impl ProjectRead for Silent {
    type Error = InMemoryError;

    fn format(&self) -> Result<ProjectFormat, Self::Error> {
        Ok(ProjectFormat::Json)
    }

    /// These stubs stand in for a single project, not an index listing.
    fn source_may_offer_multiple_versions(&self) -> bool {
        false
    }

    fn get_project(&self) -> Result<Option<ProjectDefinition>, Self::Error> {
        Ok(None)
    }

    fn version_and_usage(&self) -> Result<Option<VersionAndUsage>, Self::Error> {
        Ok(None)
    }

    type SourceReader<'a> = &'a [u8];

    fn read_source<P: AsRef<Utf8UnixPath>>(
        &self,
        _path: P,
    ) -> Result<Self::SourceReader<'_>, Self::Error> {
        Ok(&[])
    }

    fn sources(&self, _ctx: &ProjectContext) -> Result<Vec<Source>, Self::Error> {
        Ok(vec![])
    }

    fn checksum_canonical_variant(&self) -> Result<ProjectChecksum, Self::Error> {
        Err(InMemoryError::MissingInfoMeta)
    }

    fn project_root(&self) -> Option<&camino::Utf8Path> {
        None
    }
}

/// A wrapper must forward `format`.
#[test]
fn a_reference_reports_the_format_of_what_it_wraps() {
    let wrapped = ProjectReference::new(Toml);
    assert_eq!(wrapped.format().expect("infallible"), ProjectFormat::Toml);
}

/// A project that says it is toml, with nothing else in it. The point of
#[derive(Debug)]
struct Toml;

impl ProjectRead for Toml {
    type Error = InMemoryError;

    /// These stubs stand in for a single project, not an index listing.
    fn source_may_offer_multiple_versions(&self) -> bool {
        false
    }

    fn format(&self) -> Result<ProjectFormat, Self::Error> {
        Ok(ProjectFormat::Toml)
    }

    fn get_project(&self) -> Result<Option<ProjectDefinition>, Self::Error> {
        Ok(None)
    }

    fn version_and_usage(&self) -> Result<Option<VersionAndUsage>, Self::Error> {
        Ok(None)
    }

    type SourceReader<'a> = std::io::Cursor<String>;

    fn read_source<P: AsRef<Utf8UnixPath>>(
        &self,
        _path: P,
    ) -> Result<Self::SourceReader<'_>, Self::Error> {
        Ok(std::io::Cursor::new(String::new()))
    }

    fn sources(&self, _ctx: &ProjectContext) -> Result<Vec<Source>, Self::Error> {
        Ok(vec![])
    }

    fn project_root(&self) -> Option<&camino::Utf8Path> {
        None
    }

    fn checksum_canonical_variant(&self) -> Result<ProjectChecksum, Self::Error> {
        Ok(ProjectChecksum::Project(digest(&"0".repeat(64))))
    }
}

/// The json side is behind a `ProjectReference`, so the derive forwards
/// through a wrapper.
#[derive(crate::project::ProjectRead)]
enum Either {
    Json(ProjectReference<Silent>),
    Toml(Toml),
}

/// The `ProjectRead` derive forwards `format` to the active variant.
#[test]
fn a_derived_enum_reports_the_format_of_its_variant() {
    assert_eq!(
        Either::Json(ProjectReference::new(Silent))
            .format()
            .expect("infallible"),
        ProjectFormat::Json
    );
    assert_eq!(
        Either::Toml(Toml).format().expect("infallible"),
        ProjectFormat::Toml
    );
}

fn a_manifest() -> DocumentMut {
    r#"manifest-version = "1.0"

[project]
publisher = "acme"
name = "widgets"
version = "1.0.0"
sources = []
metamodel = "https://www.omg.org/spec/SysML/20250201"
"#
    .parse()
    .expect("a valid manifest document")
}

/// Stores a manifest through the trait, so `P = &mut T` picks the blanket
/// implementation.
fn store<P: ProjectMut>(mut project: P, document: &DocumentMut) -> Result<(), P::Error> {
    project.put_manifest_document(document, false)
}

#[test]
fn a_mutable_reference_forwards_a_manifest_write() {
    let mut project = InMemoryProject::default();

    store(&mut project, &a_manifest()).expect("an in-memory project stores a manifest");

    assert_eq!(project.format().expect("a format"), ProjectFormat::Toml);
}

// ----- a snapshot is valid -----

#[test]
fn json_documents_with_a_non_string_name_do_not_validate() {
    use crate::project::JsonMaps;

    let maps = JsonMaps::new(
        serde_json::Map::from_iter([("name".to_owned(), serde_json::json!(3))]),
        serde_json::Map::new(),
    );

    maps.validate().unwrap_err();
}

#[test]
fn a_standalone_snapshot_refuses_an_inheritance_marker() {
    use crate::project::ManifestSnapshot;

    let document = r#"manifest-version = "1.0"

[project]
publisher = "acme"
name = "widgets"
version.workspace = true
sources = []
metamodel = "https://www.omg.org/spec/SysML/20250201"
"#
    .parse()
    .expect("a valid manifest document");

    ManifestSnapshot::standalone(document).unwrap_err();
}
