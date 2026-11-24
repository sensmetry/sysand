// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

//! HTTP-backed project seeded with metadata advertised in `versions.json`.
//!
//! `IndexEntryProject` is the `ProjectRead`/`ProjectReadAsync` leaf returned
//! by [`crate::env::index::IndexEnvironmentAsync`] once a concrete version
//! has been selected. Reads fall into three tiers:
//!
//! - Advertised-tier reads ([`ProjectReadAsync::version_async`],
//!   [`ProjectReadAsync::usage_async`]) returning fields from
//!   [`crate::env::index::AdvertisedVersion`] without I/O.
//!   `checksum_canonical_hex_async` is *not* among them: it is the canonical
//!   project digest, computed from the fetched info and metadata, so it goes
//!   through the lazy fetch below.
//! - Lazily-fetched reads ([`ProjectReadAsync::get_project_async`])
//!   guarded by `fetched_info_meta`'s `OnceCell`.
//! - [`ProjectReadAsync::read_source_async`] delegating to
//!   [`crate::project::reqwest_kpar_download::ReqwestIndexKparDownloadedProject`],
//!   which verifies the archive against the advertised `kpar_digest` before
//!   exposing source bytes.

#![expect(
    clippy::field_scoped_visibility_modifiers,
    reason = "fields use scoped visibility within the module tree"
)]

use std::sync::Arc;

use fluent_uri::Iri;
use thiserror::Error;
use tokio::sync::OnceCell;

use crate::model::{InterchangeProjectUsageRaw, InterchangeProjectValidationError};
use crate::project::{FormatError, VersionAndUsage};
use crate::{
    auth::HTTPAuthentication,
    context::ProjectContext,
    env::index::{AdvertisedVersion, HttpFetchError, MissingPolicy, fetch_json},
    lock::Source,
    manifest::{
        diagnostics::{Report, take_logged},
        edit::DocumentMut,
    },
    model::{
        InterchangeProjectInfoPartial, InterchangeProjectInfoRaw,
        InterchangeProjectMetadataPartial, InterchangeProjectMetadataRaw, PartialManifest,
    },
    project::{
        ProjectDefinition, ProjectReadAsync,
        reqwest_kpar_download::{
            ReqwestIndexKparDownloadedProject, ReqwestKparDownloadedError,
            ReqwestRemoteKparDownloadedProject,
        },
    },
    redact::RedactedUrl,
};

use super::ProjectChecksum;

#[derive(Debug)]
pub struct IndexEntryProject<Policy> {
    /// The kpar archive backend.
    pub(crate) archive: ReqwestIndexKparDownloadedProject<Policy>,
    /// Single source of truth for protocol-advertised per-version metadata,
    /// served without I/O.
    pub(crate) advertised: AdvertisedVersion,
    pub(crate) project_json_url: reqwest::Url,
    pub(crate) meta_json_url: reqwest::Url,
    pub(crate) fetched_info_meta:
        OnceCell<(InterchangeProjectInfoRaw, InterchangeProjectMetadataRaw)>,
}

#[derive(Error, Debug)]
pub enum IndexEntryProjectError {
    #[error(transparent)]
    Fetch(#[from] HttpFetchError),
    #[error(transparent)]
    Downloaded(#[from] ReqwestKparDownloadedError),
    #[error("`{}` is not a valid manifest:\n{report}", .report.file())]
    InvalidManifest { report: Report },
    #[error("downloaded project {0}")]
    Format(#[source] FormatError),
    #[error("version {version} advertises an invalid usage")]
    AdvertisedUsage {
        version: String,
        #[source]
        source: InterchangeProjectValidationError,
    },
}

impl<Policy: HTTPAuthentication> IndexEntryProject<Policy> {
    /// Construct a project wrapper for a version that has already been
    /// selected out of `versions.json`. URL arguments are ordered to
    /// match the protocol sequence: archive, project manifest, metadata.
    pub(crate) fn new(
        kpar_url: reqwest::Url,
        project_json_url: reqwest::Url,
        meta_json_url: reqwest::Url,
        advertised: AdvertisedVersion,
        client: reqwest_middleware::ClientWithMiddleware,
        auth_policy: Arc<Policy>,
    ) -> Result<Self, IndexEntryProjectError> {
        Ok(Self {
            archive: ReqwestIndexKparDownloadedProject::new(
                kpar_url,
                client,
                auth_policy,
                advertised.kpar_size,
                advertised.kpar_digest.as_hex().to_owned(),
            )?,
            advertised,
            project_json_url,
            meta_json_url,
            fetched_info_meta: OnceCell::new(),
        })
    }

    async fn fetch_required_json<T: serde::de::DeserializeOwned>(
        &self,
        url: reqwest::Url,
    ) -> Result<T, IndexEntryProjectError> {
        // Once a version is selected, a per-version 404 is a hard error.
        Ok(fetch_json(
            &self.archive.client,
            &*self.archive.auth_policy,
            &url,
            MissingPolicy::RequirePresent,
        )
        .await?
        .expect("RequirePresent never returns Ok(None)"))
    }

    /// Downloads `.project.json` and `.meta.json`. No verification is done.
    async fn ensure_downloaded(
        &self,
    ) -> Result<&(InterchangeProjectInfoRaw, InterchangeProjectMetadataRaw), IndexEntryProjectError>
    {
        self.fetched_info_meta
            .get_or_try_init(async || {
                let (info, meta): (
                    InterchangeProjectInfoPartial,
                    InterchangeProjectMetadataPartial,
                ) = futures::try_join!(
                    self.fetch_required_json(self.project_json_url.clone()),
                    self.fetch_required_json(self.meta_json_url.clone()),
                )?;

                // The metadata carries the metamodel a message about the
                // other document may need to name.
                let meta = validate_fetched(&self.meta_json_url, meta, None)?;
                let info =
                    validate_fetched(&self.project_json_url, info, meta.metamodel.as_deref())?;

                Ok((info, meta))
            })
            .await
    }
}

impl<Policy: HTTPAuthentication> ProjectReadAsync for IndexEntryProject<Policy> {
    type Error = IndexEntryProjectError;

    fn format(&self) -> Result<crate::project::ProjectFormat, Self::Error> {
        Ok(crate::project::ProjectFormat::Json)
    }

    fn manifest_document(&self) -> Result<DocumentMut, crate::project::ManifestError<Self::Error>> {
        Err(crate::project::ManifestError::NoTomlManifest)
    }

    async fn get_project_async(&self) -> Result<Option<ProjectDefinition>, Self::Error> {
        let (info, meta) = self.ensure_downloaded().await?;
        match ProjectDefinition::from_documents(info.clone(), meta.clone()) {
            Ok(definition) => Ok(Some(definition)),
            Err(problem) => Err(IndexEntryProjectError::Format(problem)),
        }
    }

    type SourceReader<'a>
        = <ReqwestRemoteKparDownloadedProject<Policy> as ProjectReadAsync>::SourceReader<'a>
    where
        Self: 'a;

    async fn read_source_async<P: AsRef<typed_path::Utf8UnixPath>>(
        &self,
        path: P,
    ) -> Result<Self::SourceReader<'_>, Self::Error> {
        self.archive
            .read_source_async(path)
            .await
            .map_err(Into::into)
    }

    async fn sources_async(&self, _ctx: &ProjectContext) -> Result<Vec<Source>, Self::Error> {
        Ok(vec![Source::IndexKpar {
            // Panics on a URL holding a character that `url::Url` leaves
            // unescaped and an IRI does not allow, such as `|`.
            index_kpar: Iri::parse(self.archive.url().to_string()).unwrap(),
            kpar_size: self.advertised.kpar_size,
            kpar_digest: self.advertised.kpar_digest.as_hex().to_owned(),
        }])
    }

    fn source_may_offer_multiple_versions(&self) -> bool {
        // An index advertises every version of a project it holds.
        true
    }

    async fn version_and_usage_async(&self) -> Result<Option<VersionAndUsage>, Self::Error> {
        let usage = self
            .advertised
            .usage
            .iter()
            .map(InterchangeProjectUsageRaw::validate)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|source| IndexEntryProjectError::AdvertisedUsage {
                version: self.advertised.version.to_string(),
                source,
            })?;
        Ok(Some(VersionAndUsage {
            version: self.advertised.version.clone(),
            usage,
        }))
    }

    // TODO: decide the security requirements here and maybe have separate methods
    // used for e.g. generating a lockfile, where advertised checksum is fine,
    // as it will be verified on sync, and the actual verification of e.g. projects being downloaded
    // against a lockfile, or verifying that the correct ones are installed in env
    async fn checksum_canonical_variant_async(&self) -> Result<ProjectChecksum, Self::Error> {
        Ok(ProjectChecksum::Kpar(
            self.advertised.kpar_digest.as_hex().to_owned(),
        ))
    }

    fn project_root(&self) -> Option<&camino::Utf8Path> {
        None
    }
}

/// One fetched manifest document, validated; its warnings and errors
/// name the URL it came from, redacted.
fn validate_fetched<T: PartialManifest>(
    url: &reqwest::Url,
    partial: T,
    metamodel: Option<&str>,
) -> Result<T::Validated, IndexEntryProjectError> {
    take_logged(
        partial.validate_manifest(metamodel),
        &RedactedUrl::from(url).to_string(),
    )
    .map_err(|report| IndexEntryProjectError::InvalidManifest { report })
}

#[cfg(test)]
#[path = "./index_entry_tests.rs"]
mod tests;
