// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

use std::{
    collections::HashMap,
    io::{Cursor, Read as _},
};
use sysand_core::project::VersionAndUsage;

use sysand_core::{
    manifest::edit::DocumentMut,
    model::{InterchangeProjectInfoRaw, InterchangeProjectMetadataRaw},
    project::{
        CanonicalizationError, ProjectChecksum, ProjectDefinition, ProjectMut, ProjectRead,
        memory::InMemoryProject,
    },
};

// Have to have these in scope for ProjectRead
// TODO: Find a better solution (that works both inside and outside sysand_core)
use sysand_core::{context::ProjectContext, lock::Source};
use typed_path::Utf8UnixPath;

fn digest(hex: &str) -> sysand_core::utils::Sha256HexDigest {
    sysand_core::utils::Sha256HexDigest::parse(hex.to_owned()).unwrap()
}

#[derive(ProjectRead)]
enum OneVariantProjectRead {
    Variant(InMemoryProject),
}

#[derive(ProjectRead)]
enum TwoVariantProjectRead {
    First(InMemoryProject),
    Second(InMemoryProject),
}

#[derive(ProjectRead, ProjectMut)]
enum OneVariantProjectMut {
    Variant(InMemoryProject),
}

/// The json project the documents are.
fn json_project(
    info: &InterchangeProjectInfoRaw,
    meta: &InterchangeProjectMetadataRaw,
) -> sysand_core::project::ManifestSnapshot {
    sysand_core::project::ManifestSnapshot::from_definition(
        sysand_core::project::JsonDefinition::new(info.clone(), meta.clone())
            .expect("valid documents"),
    )
}

#[test]
fn macro_one_variant() {
    let _project = OneVariantProjectRead::Variant(InMemoryProject::new());
}

#[test]
fn macro_two_variants() {
    let _project_first = TwoVariantProjectRead::First(InMemoryProject::new());
    let _project_second = TwoVariantProjectRead::Second(InMemoryProject::new());
}

#[test]
fn error_to_string() {
    let error = <OneVariantProjectRead as ProjectRead>::Error::Variant(
        <InMemoryProject as ProjectRead>::Error::AlreadyExists("project".to_owned()),
    );
    let _string = error.to_string();
}

#[test]
fn macro_get_project() {
    let info = InterchangeProjectInfoRaw {
        name: "get_project".to_owned(),
        publisher: None,
        description: None,
        version: "1.2.3".to_owned(),
        license: None,
        maintainer: vec![],
        website: None,
        topic: vec![],
        usage: vec![],
    };
    let meta = InterchangeProjectMetadataRaw {
        index: Some(indexmap::IndexMap::new()),
        root: None,
        exports: None,
        created: "2000-01-01T00:00:00.123456789Z".to_owned(),
        metamodel: None,
        includes_derived: None,
        includes_implied: None,
        checksum: None,
    };
    let test_double = OneVariantProjectRead::Variant(InMemoryProject {
        info: Some(info.clone()),
        meta: Some(meta.clone()),
        files: HashMap::new(),
        model_toml: None,
        nominal_sources: vec![],
        source_may_offer_multiple_versions: false,
    });

    assert_eq!(
        test_double
            .get_project()
            .unwrap()
            .and_then(ProjectDefinition::into_json),
        Some((info, meta))
    );
}

#[test]
fn macro_read_source() {
    let mut files = HashMap::new();
    let path = "path";
    let file_content = "file content".to_owned();
    files.insert(path.into(), file_content.clone());
    let project = OneVariantProjectRead::Variant(InMemoryProject {
        info: None,
        meta: None,
        files,
        model_toml: None,
        nominal_sources: vec![],
        source_may_offer_multiple_versions: false,
    });

    let mut buffer = String::new();

    project
        .read_source(path)
        .unwrap()
        .read_to_string(&mut buffer)
        .unwrap();

    assert_eq!(buffer, file_content);
}

#[test]
#[should_panic]
fn macro_sources() {
    let project = OneVariantProjectRead::Variant(InMemoryProject::new());

    project.sources(&ProjectContext::default()).unwrap();
}

#[test]
fn macro_put_info() {
    let info = InterchangeProjectInfoRaw {
        name: "single_get_info".to_owned(),
        publisher: None,
        description: None,
        version: "1.2.3".to_owned(),
        license: None,
        maintainer: vec![],
        website: None,
        topic: vec![],
        usage: vec![],
    };
    let mut project = OneVariantProjectMut::Variant(InMemoryProject::new());

    assert!(project.get_project().unwrap().is_none());

    project
        .put_manifest(
            &json_project(&info, &InterchangeProjectMetadataRaw::default()),
            sysand_core::project::JsonDocuments::Info,
            false,
        )
        .unwrap();

    let OneVariantProjectMut::Variant(inner) = &project;
    assert_eq!(inner.info.as_ref(), Some(&info));
}

#[test]
fn macro_put_meta() {
    let meta = InterchangeProjectMetadataRaw {
        index: Some(indexmap::IndexMap::new()),
        root: None,
        exports: None,
        created: "2000-01-01T00:00:00.123456789Z".to_owned(),
        metamodel: None,
        includes_derived: None,
        includes_implied: None,
        checksum: None,
    };
    let mut project = OneVariantProjectMut::Variant(InMemoryProject::new());

    assert!(project.get_project().unwrap().is_none());

    project
        .put_manifest(
            &json_project(
                &InterchangeProjectInfoRaw::minimal("p".to_owned(), "1.0.0".to_owned()),
                &meta,
            ),
            sysand_core::project::JsonDocuments::Meta,
            false,
        )
        .unwrap();

    let OneVariantProjectMut::Variant(inner) = &project;
    assert_eq!(inner.meta.as_ref(), Some(&meta));
}

#[test]
fn macro_write_source() {
    let path = "path";
    let file_content = "file content".to_owned();
    let mut project = OneVariantProjectMut::Variant(InMemoryProject {
        info: None,
        meta: None,
        files: HashMap::new(),
        model_toml: None,
        nominal_sources: vec![],
        source_may_offer_multiple_versions: false,
    });

    project
        .write_source(path, &mut Cursor::new(file_content.as_str()), false)
        .unwrap();

    let mut buffer = String::new();

    project
        .read_source(path)
        .unwrap()
        .read_to_string(&mut buffer)
        .unwrap();

    assert_eq!(buffer, file_content);
}

#[derive(ProjectRead)]
enum GenericProjectRead<SomeProject: ProjectRead> {
    Variant(SomeProject),
}

#[test]
fn macro_generic_read() {
    let _project = GenericProjectRead::<InMemoryProject>::Variant(InMemoryProject::new());
}

/// Test double that returns a fixed canonical digest without touching
/// info/meta/sources
#[derive(Debug)]
struct FixedDigestProject {
    digest: sysand_core::utils::Sha256HexDigest,
}

impl ProjectRead for FixedDigestProject {
    type Error = !;

    fn format(&self) -> Result<sysand_core::project::ProjectFormat, Self::Error> {
        Ok(sysand_core::project::ProjectFormat::Json)
    }

    fn get_project(&self) -> Result<Option<ProjectDefinition>, Self::Error> {
        // No manifest: the derived enum must return the *prefetched* digest
        // directly rather than fall through to the trait default.
        Ok(None)
    }

    fn version_and_usage(&self) -> Result<Option<VersionAndUsage>, Self::Error> {
        Ok(None)
    }

    type SourceReader<'a>
        = Cursor<Vec<u8>>
    where
        Self: 'a;

    fn read_source<P: AsRef<Utf8UnixPath>>(
        &self,
        _path: P,
    ) -> Result<Self::SourceReader<'_>, Self::Error> {
        Ok(Cursor::new(vec![]))
    }

    fn sources(&self, _ctx: &ProjectContext) -> Result<Vec<Source>, Self::Error> {
        Ok(vec![])
    }

    fn source_may_offer_multiple_versions(&self) -> bool {
        false
    }

    fn checksum_canonical_hex(
        &self,
    ) -> Result<Option<sysand_core::utils::Sha256HexDigest>, CanonicalizationError<Self::Error>>
    {
        Ok(Some(self.digest.clone()))
    }

    fn checksum_canonical_variant(&self) -> Result<ProjectChecksum, Self::Error> {
        Ok(ProjectChecksum::Project(self.digest.clone()))
    }

    fn project_root(&self) -> Option<&camino::Utf8Path> {
        None
    }
}

#[derive(ProjectRead)]
enum WrappingEnum<Inner: ProjectRead> {
    Variant(Inner),
}

#[test]
fn derive_forwards_checksum_canonical_hex() {
    // A derived enum must delegate `checksum_canonical_hex` to the active
    // variant. Without this, a leaf type that supplies a prefetched digest
    // (like the remote-index project after versions.json lands) would be
    // bypassed by the trait default's info+canonical_meta fallback.
    let leaf = FixedDigestProject {
        digest: digest(&"d".repeat(64)),
    };
    let wrapped = WrappingEnum::Variant(leaf);
    let got = wrapped
        .checksum_canonical_hex()
        .expect("forwarded impl must succeed")
        .expect("leaf returns Some");
    assert_eq!(got, digest(&"d".repeat(64)));
}

#[derive(ProjectRead, ProjectMut)]
enum GenericProjectMut<SomeProject: ProjectRead + ProjectMut> {
    Variant(SomeProject),
}

#[test]
fn macro_generic_mut() {
    let _project = GenericProjectMut::<InMemoryProject>::Variant(InMemoryProject::new());
}

#[test]
fn a_derived_project_forwards_a_manifest_write() {
    // A generated `ProjectMut` enum.
    let mut project = OneVariantProjectMut::Variant(InMemoryProject::new());
    let document: DocumentMut = r#"manifest-version = "1.0"

[project]
publisher = "acme"
name = "widgets"
version = "1.0.0"
sources = []
metamodel = "https://www.omg.org/spec/SysML/20250201"
"#
    .parse()
    .expect("a valid manifest document");

    project
        .put_manifest(
            &sysand_core::project::ManifestSnapshot::standalone(document)
                .expect("a valid manifest"),
            sysand_core::project::JsonDocuments::Both,
            false,
        )
        .expect("the variant stores a manifest");

    assert_eq!(
        project.format().expect("a format"),
        sysand_core::project::ProjectFormat::Toml
    );
}
