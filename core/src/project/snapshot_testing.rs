// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

//! Writing manifests into projects, for tests that start from fixtures.

use crate::{
    manifest::edit::DocumentMut,
    model::{InterchangeProjectInfoRaw, InterchangeProjectMetadataRaw},
    project::{JsonDefinition, JsonDocuments, ManifestSnapshot, ProjectMut},
};

/// The json project the documents are.
pub(crate) fn json_snapshot(
    info: &InterchangeProjectInfoRaw,
    meta: &InterchangeProjectMetadataRaw,
) -> ManifestSnapshot {
    ManifestSnapshot::from_definition(
        JsonDefinition::new(info.clone(), meta.clone()).expect("valid documents"),
    )
}

/// The `model.toml` project `document` is, as a member of no workspace.
pub(crate) fn toml_snapshot(document: &DocumentMut) -> ManifestSnapshot {
    ManifestSnapshot::standalone(document.clone()).expect("a valid manifest")
}

/// Writes of one document at a time, built from the documents themselves.
pub(crate) trait PutManifest: ProjectMut {
    /// Write `.project.json`, beside a `.meta.json` that is not written.
    fn put_info(
        &mut self,
        info: &InterchangeProjectInfoRaw,
        overwrite: bool,
    ) -> Result<(), Self::Error> {
        let snapshot = json_snapshot(info, &InterchangeProjectMetadataRaw::default());
        self.put_manifest(&snapshot, JsonDocuments::Info, overwrite)
    }

    /// Write `.meta.json`, beside a `.project.json` that is not written.
    fn put_meta(
        &mut self,
        meta: &InterchangeProjectMetadataRaw,
        overwrite: bool,
    ) -> Result<(), Self::Error> {
        let info = InterchangeProjectInfoRaw::minimal("test".to_owned(), "1.0.0".to_owned());
        let snapshot = json_snapshot(&info, meta);
        self.put_manifest(&snapshot, JsonDocuments::Meta, overwrite)
    }

    /// Write both json documents.
    fn put_project(
        &mut self,
        info: &InterchangeProjectInfoRaw,
        meta: &InterchangeProjectMetadataRaw,
        overwrite: bool,
    ) -> Result<(), Self::Error> {
        self.put_manifest(&json_snapshot(info, meta), JsonDocuments::Both, overwrite)
    }

    /// Write a `model.toml`.
    fn put_manifest_document(
        &mut self,
        document: &DocumentMut,
        overwrite: bool,
    ) -> Result<(), Self::Error> {
        self.put_manifest(&toml_snapshot(document), JsonDocuments::Both, overwrite)
    }
}

impl<T: ProjectMut> PutManifest for T {}
