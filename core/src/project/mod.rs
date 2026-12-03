// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

use camino::Utf8Path;
use digest::{array::Array, typenum};
use futures::io::{AsyncBufReadExt as _, AsyncRead};
use indexmap::IndexMap;
use sha2::{Digest as _, Sha256};
use std::{
    fmt::{Debug, Display},
    io::{self, BufRead as _, BufReader, Read},
    num::NonZeroU64,
    sync::Arc,
};
use thiserror::Error;
use utils::FsIoError;

pub use json_documents::{JsonDocuments, JsonEdit, JsonMaps};
pub use sysand_macros::ProjectMut;
pub use sysand_macros::ProjectRead;
pub use typed_path::Utf8UnixPath;

use crate::{
    cancel::{Bridge, Cancellable, CancellationToken},
    context::ProjectContext,
    env::utils::ErrorBound,
    lock::Source,
    manifest::{
        MODEL_TOML_FILE, TomlDocument,
        edit::DocumentMut,
        kpar_view,
        project::{ResolvedProject, UnlistedFiles},
    },
    model::{
        InterchangeProjectChecksumRaw, InterchangeProjectInfo, InterchangeProjectInfoRaw,
        InterchangeProjectMetadata, InterchangeProjectMetadataRaw, InterchangeProjectUsage,
        InterchangeProjectUsageRaw, InterchangeProjectValidationError, KerMlChecksumAlg,
        META_JSON_FILE, Metamodel, PROJECT_JSON_FILE, ProjectHash, ProjectName, ProjectPublisher,
        project_hash_hex,
    },
    utils::{SP, Sha256HexDigest, lowercase_hex},
};

use self::utils::ProjectDeserializationError;

#[cfg(all(feature = "filesystem", feature = "networking"))]
pub mod any;
pub mod editable;
#[cfg(all(feature = "filesystem", feature = "networking"))]
pub mod gix_git_download;
#[cfg(all(feature = "filesystem", feature = "networking"))]
pub mod index_entry;
pub mod json_documents;
#[cfg(feature = "filesystem")]
pub mod local_kpar;
#[cfg(feature = "filesystem")]
pub mod local_src;
pub mod memory;
pub mod null;
#[cfg(all(feature = "filesystem", feature = "networking"))]
pub mod reqwest_kpar_download;
#[cfg(test)]
pub(crate) mod snapshot_testing;
// TODO: reintroduce `reqwest_kpar_ranged`
#[cfg(feature = "networking")]
pub mod reqwest_src;

pub mod cached;
pub mod reference;

pub mod utils;

#[derive(Debug, Clone)]
pub struct KparMeta {
    pub size_bytes: NonZeroU64,
    pub sha256_hex: Sha256HexDigest,
}

/// Produce a SHA-256 digest by hashing all the contents of `reader`
pub(crate) fn hash_reader<R: Read>(reader: &mut R) -> Result<Array<u8, typenum::U32>, io::Error> {
    let mut hasher = Sha256::new();
    let mut buffered = BufReader::new(reader);

    loop {
        let buffer = buffered.fill_buf()?;
        let length = buffer.len();

        if length == 0 {
            break;
        }

        hasher.update(buffer);

        buffered.consume(length);
    }

    Ok(hasher.finalize())
}

async fn hash_reader_async<R: AsyncRead + Unpin>(reader: &mut R) -> Result<ProjectHash, io::Error> {
    let mut hasher = Sha256::new();
    let mut buffered = futures::io::BufReader::new(reader);

    loop {
        let buffer = buffered.fill_buf().await?;
        let length = buffer.len();

        if length == 0 {
            break;
        }

        hasher.update(buffer);

        buffered.consume_unpin(length);
    }

    Ok(hasher.finalize())
}

#[derive(Error, Debug)]
pub enum CanonicalizationError<ReadError: ErrorBound> {
    #[error(transparent)]
    ProjectRead(ReadError),
    #[error("failed to read from file\n  `{0}`")]
    FileRead(Box<str>, #[source] io::Error),
}

impl<E: ErrorBound> CanonicalizationError<E> {
    /// Map the inner `ProjectRead` error type, leaving `FileRead` untouched.
    pub fn map_project_read<F, E2>(self, f: F) -> CanonicalizationError<E2>
    where
        F: FnOnce(E) -> E2,
        E2: ErrorBound,
    {
        match self {
            Self::ProjectRead(e) => CanonicalizationError::ProjectRead(f(e)),
            Self::FileRead(p, io) => CanonicalizationError::FileRead(p, io),
        }
    }
}

// TODO: serialize this as "kpar:<hex>" or "meta:<hex>" to avoid having two fields,
// which can't be both populated
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectChecksum {
    /// Same as `.checksum_canonical_hex()`
    Project(Sha256HexDigest),
    /// SHA256 hex digest of the original KPAR
    Kpar(Sha256HexDigest),
}

/// A project's version and usages: what the solver reads of a candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionAndUsage {
    pub version: semver::Version,
    pub usage: Vec<InterchangeProjectUsage>,
}

impl VersionAndUsage {
    /// The version and usages of `info`, validating it and nothing else.
    pub fn of_info(info: &InterchangeProjectInfoRaw) -> Result<Self, FormatError> {
        match info.validate() {
            Ok(info) => Ok(Self {
                version: info.version,
                usage: info.usage,
            }),
            Err(error) => Err(FormatError::Invalid(Box::new(error))),
        }
    }

    pub fn of(definition: &ProjectDefinition) -> Self {
        Self {
            version: definition.semantic_version(),
            usage: definition.validated_usages(),
        }
    }
}

/// [`ProjectRead::version_and_usage`] for a source that reads the whole
/// project to answer it.
pub fn version_and_usage_by_definition<P: ProjectRead>(
    project: &P,
) -> Result<Option<VersionAndUsage>, P::Error> {
    Ok(project.get_project()?.as_ref().map(VersionAndUsage::of))
}

/// [`ProjectReadAsync::version_and_usage_async`] for a source that reads the
/// whole project to answer it.
pub async fn version_and_usage_by_definition_async<P: ProjectReadAsync>(
    project: &P,
) -> Result<Option<VersionAndUsage>, P::Error> {
    Ok(project
        .get_project_async()
        .await?
        .as_ref()
        .map(VersionAndUsage::of))
}

impl Display for ProjectChecksum {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Project(c) => write!(f, "src:{c}"),
            Self::Kpar(c) => write!(f, "kpar:{c}"),
        }
    }
}

/// Which manifest a directory holds, and so which kind of project it is.
///
/// A directory with only json config or only toml config is a project of
/// that kind; one with both is an error, as it is unclear whether it is
/// a non-zipped KPAR or a development project.
///
/// The json side is *either* of the two json manifests: a directory
/// holding only a `.meta.json` is a broken json project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectFormat {
    Json,
    Toml,
    Both,
    Neither,
}

impl ProjectFormat {
    /// The format of a project that has a `model.toml` (`toml`) and a
    /// json manifest (`json`), or neither.
    pub fn from_presence(toml: bool, json: bool) -> Self {
        match (toml, json) {
            (true, true) => Self::Both,
            (true, false) => Self::Toml,
            (false, true) => Self::Json,
            (false, false) => Self::Neither,
        }
    }

    /// Refuse to write the json manifest `file` into a `model.toml`
    /// project, which would then hold both.
    pub fn check_json_write(self, file: &'static str) -> Result<(), FormatError> {
        match self {
            Self::Toml => Err(FormatError::JsonWriteToToml(file)),
            Self::Json | Self::Both | Self::Neither => Ok(()),
        }
    }

    /// Refuse to write a `model.toml` into a json project, which would
    /// then hold both. A project already holding both is unreadable
    /// either way.
    pub fn check_toml_write(self) -> Result<(), FormatError> {
        match self {
            Self::Json => Err(FormatError::TomlWriteToJson),
            Self::Toml | Self::Both | Self::Neither => Ok(()),
        }
    }
}

/// A project's manifests break the format rules: a project is written in
/// one format, with every document that format needs.
///
/// The message is a predicate: the error carrying this one names the
/// project before it.
#[derive(Debug, Error)]
pub enum FormatError {
    /// The project holds a `model.toml` and the json manifest `json`.
    #[error(
        "has both `{MODEL_TOML_FILE}` and `{json}`;\n\
        {SP:>8} it is unclear whether it is a non-zipped KPAR or a development project"
    )]
    Ambiguous { json: &'static str },
    /// A json project lacks one of its two documents.
    #[error("is missing `{0}`")]
    MissingDocument(&'static str),
    #[error(
        "is a `{MODEL_TOML_FILE}` project;\n\
        {SP:>8} `{0}` cannot be written into one"
    )]
    JsonWriteToToml(&'static str),
    #[error(
        "is a `{PROJECT_JSON_FILE}` project;\n\
        {SP:>8} `{MODEL_TOML_FILE}` cannot be written into one; migrate the project first"
    )]
    TomlWriteToJson,
    /// A source pinned by project checksum is a `model.toml` project.
    #[error(
        "is a `{MODEL_TOML_FILE}` project, which has no project checksum;\n\
        {SP:>8} it can only be used as an editable project"
    )]
    TomlHasNoChecksum,
    /// A json project's documents break the rules of the format.
    #[error("is invalid: {}", crate::utils::format_err(&**.0))]
    Invalid(Box<InterchangeProjectValidationError>),
}

/// A project's manifest, as written: a `model.toml`, or the
/// `.project.json` and `.meta.json` pair.
///
/// A json project has both documents; one missing either is an error of
/// the project that read it.
#[derive(Clone, Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "one value per read, matched by every caller; boxing the json documents \
              would only add indirection there"
)]
pub enum ProjectDefinition {
    /// The `model.toml`, resolved against the workspace the project is a
    /// member of.
    Toml(Box<ResolvedProject>),
    Json(JsonDefinition),
}

/// A project's manifest together with the document the manifest was read
/// from, for editing it: an edit keeps the comments and formatting of a
/// `model.toml`, and the keys and key order of the json documents that the
/// model does not know.
#[derive(Clone, Debug)]
pub struct ManifestSnapshot {
    definition: ProjectDefinition,
    documents: ManifestDocuments,
}

/// The documents of a [`ManifestSnapshot`], in the format of its
/// definition.
#[derive(Clone, Debug)]
pub enum ManifestDocuments {
    Toml(TomlDocument),
    Json(JsonMaps),
}

impl ManifestSnapshot {
    /// A `model.toml` project: `resolved` is the resolution of `document`.
    pub(crate) fn toml(resolved: ResolvedProject, document: TomlDocument) -> Self {
        Self {
            definition: ProjectDefinition::Toml(Box::new(resolved)),
            documents: ManifestDocuments::Toml(document),
        }
    }

    /// A json project: `definition` is the validation of `maps`.
    pub(crate) fn json(definition: JsonDefinition, maps: JsonMaps) -> Self {
        Self {
            definition: ProjectDefinition::Json(definition),
            documents: ManifestDocuments::Json(maps),
        }
    }

    /// A `model.toml` project that is a member of no workspace: the
    /// document is resolved standalone, so every inheritance marker is
    /// refused.
    pub fn standalone(document: DocumentMut) -> Result<Self, ProjectDeserializationError> {
        let resolved = kpar_view::resolved_of_document(MODEL_TOML_FILE, document.as_table())?;
        Ok(Self::toml(resolved, TomlDocument::Editable(document)))
    }

    /// A json project that is `definition`, whose documents are what the
    /// definition writes.
    pub fn from_definition(definition: JsonDefinition) -> Self {
        let maps = JsonMaps::of_written(&definition);
        Self::json(definition, maps)
    }

    /// The text of the `model.toml`, when the project is a `model.toml` one.
    pub fn toml_text(&self) -> Option<String> {
        match &self.documents {
            ManifestDocuments::Toml(document) => Some(document.text()),
            ManifestDocuments::Json(_) => None,
        }
    }

    /// The validated json project, when the project is a json one.
    pub fn json_definition(&self) -> Option<&JsonDefinition> {
        match &self.definition {
            ProjectDefinition::Json(definition) => Some(definition),
            ProjectDefinition::Toml(_) => None,
        }
    }

    /// The resolved project and the document it is the resolution of, when
    /// the project is a `model.toml` one.
    #[cfg(feature = "filesystem")]
    pub(crate) fn as_toml(&self) -> Option<(&ResolvedProject, &TomlDocument)> {
        match (&self.definition, &self.documents) {
            (ProjectDefinition::Toml(resolved), ManifestDocuments::Toml(document)) => {
                Some((resolved, document))
            }
            _ => None,
        }
    }

    pub fn definition(&self) -> &ProjectDefinition {
        &self.definition
    }

    pub fn documents(&self) -> &ManifestDocuments {
        &self.documents
    }
}

/// A json project's documents, with what validating them gives.
///
/// The documents are validated when this is built, so a project that is
/// held as one is valid; the raw documents are kept for what writes them
/// back.
#[derive(Clone, Debug)]
pub struct JsonDefinition {
    info: InterchangeProjectInfoRaw,
    meta: InterchangeProjectMetadataRaw,
    validated_info: InterchangeProjectInfo,
    validated_meta: InterchangeProjectMetadata,
}

impl JsonDefinition {
    /// Validate the documents.
    pub fn new(
        info: InterchangeProjectInfoRaw,
        meta: InterchangeProjectMetadataRaw,
    ) -> Result<Self, InterchangeProjectValidationError> {
        let validated_info = info.validate()?;
        let validated_meta = meta.validate()?;
        Ok(Self {
            info,
            meta,
            validated_info,
            validated_meta,
        })
    }

    pub fn info(&self) -> &InterchangeProjectInfoRaw {
        &self.info
    }

    pub fn meta(&self) -> &InterchangeProjectMetadataRaw {
        &self.meta
    }

    pub fn validated_info(&self) -> &InterchangeProjectInfo {
        &self.validated_info
    }

    pub fn validated_meta(&self) -> &InterchangeProjectMetadata {
        &self.validated_meta
    }

    pub fn into_documents(self) -> (InterchangeProjectInfoRaw, InterchangeProjectMetadataRaw) {
        (self.info, self.meta)
    }

    /// The raw documents followed by their validated forms.
    pub fn into_parts(
        self,
    ) -> (
        InterchangeProjectInfoRaw,
        InterchangeProjectMetadataRaw,
        InterchangeProjectInfo,
        InterchangeProjectMetadata,
    ) {
        (
            self.info,
            self.meta,
            self.validated_info,
            self.validated_meta,
        )
    }
}

impl ProjectDefinition {
    /// The json project of two documents, validated.
    pub fn from_documents(
        info: InterchangeProjectInfoRaw,
        meta: InterchangeProjectMetadataRaw,
    ) -> Result<Self, FormatError> {
        match JsonDefinition::new(info, meta) {
            Ok(json) => Ok(Self::Json(json)),
            Err(error) => Err(FormatError::Invalid(Box::new(error))),
        }
    }

    /// The json project of the documents a store holds, each `None` when
    /// absent. A store holding neither has no project.
    pub fn from_json(
        info: Option<InterchangeProjectInfoRaw>,
        meta: Option<InterchangeProjectMetadataRaw>,
    ) -> Result<Option<Self>, FormatError> {
        match (info, meta) {
            (Some(info), Some(meta)) => Self::from_documents(info, meta).map(Some),
            (None, None) => Ok(None),
            (Some(_), None) => Err(FormatError::MissingDocument(META_JSON_FILE)),
            (None, Some(_)) => Err(FormatError::MissingDocument(PROJECT_JSON_FILE)),
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Toml(project) => project.name.as_str(),
            Self::Json(json) => &json.info().name,
        }
    }

    pub fn publisher(&self) -> Option<&str> {
        match self {
            Self::Toml(project) => Some(project.publisher.as_str()),
            Self::Json(json) => json.info().publisher.as_deref(),
        }
    }

    pub fn semantic_version(&self) -> semver::Version {
        match self {
            Self::Toml(project) => project.version.clone(),
            Self::Json(json) => json.validated_info().version.clone(),
        }
    }

    pub fn version(&self) -> String {
        match self {
            Self::Toml(project) => project.version.to_string(),
            Self::Json(json) => json.info().version.clone(),
        }
    }

    pub fn license(&self) -> Option<String> {
        match self {
            Self::Toml(project) => project.license.as_ref().map(ToString::to_string),
            Self::Json(json) => json.info().license.clone(),
        }
    }

    pub fn description(&self) -> Option<&str> {
        match self {
            Self::Toml(project) => project.description.as_deref(),
            Self::Json(json) => json.info().description.as_deref(),
        }
    }

    pub fn website(&self) -> Option<&str> {
        match self {
            Self::Toml(project) => project.urls.website.as_ref().map(fluent_uri::Iri::as_str),
            Self::Json(json) => json.info().website.as_deref(),
        }
    }

    pub fn maintainers(&self) -> Vec<String> {
        match self {
            Self::Toml(project) => project
                .maintainers
                .iter()
                .map(ToString::to_string)
                .collect(),
            Self::Json(json) => json.info().maintainer.clone(),
        }
    }

    pub fn topics(&self) -> &[String] {
        match self {
            Self::Toml(project) => &project.topics,
            Self::Json(json) => &json.info().topic,
        }
    }

    /// The usages as a `.project.json` carries them; a `model.toml` usage
    /// is mapped by [`kpar_view::usage`].
    pub fn usages(&self) -> Vec<InterchangeProjectUsageRaw> {
        match self {
            Self::Toml(project) => project.usages.iter().map(kpar_view::usage).collect(),
            Self::Json(json) => json.info().usage.clone(),
        }
    }

    /// The usages and the metamodel, validated when the project was read.
    pub fn validated_dependencies(&self) -> ValidatedDependencies {
        match self {
            Self::Toml(project) => ValidatedDependencies {
                name: self.validated_name(),
                publisher: self.validated_publisher(),
                usages: toml_usages(project),
                metamodel: Some(Metamodel::Known(project.metamodel.clone())),
            },
            Self::Json(json) => {
                let info = json.validated_info();
                ValidatedDependencies {
                    name: self.validated_name(),
                    publisher: self.validated_publisher(),
                    usages: info.usage.clone(),
                    metamodel: json.validated_meta().metamodel.clone(),
                }
            }
        }
    }

    /// The name, validated when the project was read.
    pub fn validated_name(&self) -> ProjectName {
        match self {
            Self::Toml(project) => project.name.clone().into(),
            Self::Json(json) => json.validated_info().name.clone(),
        }
    }

    /// The publisher, validated when the project was read.
    pub fn validated_publisher(&self) -> Option<ProjectPublisher> {
        match self {
            Self::Toml(project) => Some(project.publisher.clone().into()),
            Self::Json(json) => json.validated_info().publisher.clone(),
        }
    }

    /// The license, validated when the project was read.
    pub fn validated_license(&self) -> Option<spdx::Expression> {
        match self {
            Self::Toml(project) => project.license.clone(),
            Self::Json(json) => json.validated_info().license.clone(),
        }
    }

    /// The usages, validated when the project was read.
    pub fn validated_usages(&self) -> Vec<InterchangeProjectUsage> {
        match self {
            Self::Toml(project) => toml_usages(project),
            Self::Json(json) => json.validated_info().usage.clone(),
        }
    }

    /// The identifier the project's own publisher and name give; `None` for
    /// a project without a publisher.
    pub fn identifier(&self) -> Option<utils::Identifier> {
        match self {
            Self::Toml(project) => Some(utils::Identifier::from_index(
                &project.publisher,
                &project.name,
            )),
            Self::Json(json) => {
                let info = json.validated_info();
                info.publisher
                    .as_ref()
                    .map(|publisher| utils::Identifier::from_project(publisher, &info.name))
            }
        }
    }

    /// The identifiers of the usages.
    pub fn usage_identifiers(&self) -> Vec<utils::Identifier> {
        self.validated_usages()
            .iter()
            .map(utils::Identifier::from)
            .collect()
    }

    pub fn format(&self) -> ProjectFormat {
        match self {
            Self::Toml(_) => ProjectFormat::Toml,
            Self::Json(_) => ProjectFormat::Json,
        }
    }

    /// The json documents, or `None` for a `model.toml` project.
    pub fn json(&self) -> Option<(&InterchangeProjectInfoRaw, &InterchangeProjectMetadataRaw)> {
        match self {
            Self::Toml(_) => None,
            Self::Json(json) => Some((json.info(), json.meta())),
        }
    }

    /// The json documents, or `None` for a `model.toml` project.
    pub fn into_json(self) -> Option<(InterchangeProjectInfoRaw, InterchangeProjectMetadataRaw)> {
        match self {
            Self::Toml(_) => None,
            Self::Json(json) => Some(json.into_documents()),
        }
    }

    /// The json documents, or the error naming a `model.toml` project that
    /// has none to report.
    pub fn into_json_documents(
        self,
    ) -> Result<(InterchangeProjectInfoRaw, InterchangeProjectMetadataRaw), NotJsonProject> {
        let name = self.name().to_owned();
        self.into_json().ok_or(NotJsonProject { name })
    }
}

/// A project's name and publisher, and what it declares about the projects
/// it depends on, validated.
#[derive(Clone, Debug)]
pub struct ValidatedDependencies {
    pub name: ProjectName,
    pub publisher: Option<ProjectPublisher>,
    pub usages: Vec<InterchangeProjectUsage>,
    /// The metamodel the project declares, which its dependencies are
    /// checked against.
    pub metamodel: Option<Metamodel>,
}

/// A `model.toml` project where a json project's documents were wanted.
// TODO: report a `model.toml` project's manifest.
#[derive(Debug, Error)]
#[error("`{name}` is a `model.toml` project, which `info` cannot report yet")]
pub struct NotJsonProject {
    name: String,
}

/// Why a `model.toml` project's symbols could not be extracted.
#[derive(Debug, Error)]
pub enum SymbolIndexError<ReadError> {
    #[error(transparent)]
    Project(ReadError),
    #[error(transparent)]
    Source(#[from] SourceSymbolsError),
}

/// Why one source file's symbols could not be extracted.
#[derive(Debug, Error)]
pub enum SourceSymbolsError {
    #[error("failed to read source file `{0}`")]
    Read(Box<str>, #[source] io::Error),
    #[error(transparent)]
    Symbols(#[from] crate::symbols::SymbolsError),
    #[error(transparent)]
    Unlisted(#[from] UnlistedFiles),
}

/// Every top-level symbol a `model.toml` project's sources declare,
/// mapped to the source that declares it, read through `project`.
///
/// A symbol declared in two sources maps to the later one.
pub fn symbol_index<P: ProjectRead + ?Sized>(
    project: &P,
    manifest: &ResolvedProject,
) -> Result<IndexMap<String, String>, SymbolIndexError<P::Error>> {
    let sources = manifest
        .sources()
        .map_err(|e| SymbolIndexError::Source(e.into()))?;
    kpar_view::symbol_index(
        sources,
        |source| {
            let mut contents = String::new();
            project
                .read_source(source)
                .map_err(SymbolIndexError::Project)?
                .read_to_string(&mut contents)
                .map_err(|e| SourceSymbolsError::Read(source.as_str().into(), e))?;
            Ok(contents)
        },
        |_, _| {},
    )
    .map_err(|e| match e {
        kpar_view::ViewError::Read(e) => e,
        kpar_view::ViewError::Symbols(e) => SourceSymbolsError::from(e).into(),
        kpar_view::ViewError::Unlisted(e) => SourceSymbolsError::from(e).into(),
    })
}

/// The top-level symbols `project` exports: what its `.meta.json` lists,
/// or what a `model.toml` project's sources declare.
pub fn exported_symbols<P: ProjectRead + ?Sized>(
    project: &P,
    definition: &ProjectDefinition,
) -> Result<Vec<String>, SymbolIndexError<P::Error>> {
    match definition {
        ProjectDefinition::Json(json) => Ok(json.meta().exported_symbols().cloned().collect()),
        ProjectDefinition::Toml(manifest) => {
            Ok(symbol_index(project, manifest)?.into_keys().collect())
        }
    }
}

/// The usages a `model.toml` project declares, as a `.project.json` carries
/// them.
fn toml_usages(project: &ResolvedProject) -> Vec<InterchangeProjectUsage> {
    project
        .usages
        .iter()
        .map(InterchangeProjectUsage::from)
        .collect()
}

#[expect(
    clippy::panic,
    reason = "a project hash is defined only for json projects; hashing a \
              `model.toml` project is a programming error"
)]
fn hashable_json(
    definition: ProjectDefinition,
) -> (InterchangeProjectInfoRaw, InterchangeProjectMetadataRaw) {
    match definition {
        ProjectDefinition::Json(json) => json.into_documents(),
        ProjectDefinition::Toml(project) => panic!(
            "`{}` is a `model.toml` project, which has no project hash",
            project.name.as_str()
        ),
    }
}

/// `meta` with every source file hash replaced by its SHA256.
fn canonicalize_meta<P: ProjectRead + ?Sized>(
    project: &P,
    mut meta: InterchangeProjectMetadataRaw,
) -> Result<InterchangeProjectMetadataRaw, CanonicalizationError<P::Error>> {
    for (path, checksum) in meta
        .checksum
        .as_mut()
        .into_iter()
        .flat_map(|index| index.iter_mut())
    {
        let sha256: &str = KerMlChecksumAlg::Sha256.into();
        if checksum.algorithm == sha256 {
            checksum.value = checksum.value.to_lowercase();
        } else {
            checksum.algorithm = sha256.to_owned();

            let mut src = project
                .read_source(path)
                .map_err(CanonicalizationError::ProjectRead)?;
            checksum.value = lowercase_hex(
                hash_reader(&mut src)
                    .map_err(|e| CanonicalizationError::FileRead(path.as_str().into(), e))?,
            );
        }
    }
    Ok(meta)
}

/// [`canonicalize_meta`] for an async project, hashing the files concurrently.
async fn canonicalize_meta_async<P: ProjectReadAsync + ?Sized>(
    project: &P,
    mut meta: InterchangeProjectMetadataRaw,
) -> Result<InterchangeProjectMetadataRaw, CanonicalizationError<P::Error>> {
    if let Some(mut checksums) = meta.checksum {
        let future_checksums = checksums.drain(..).map(async |(path, mut checksum)| {
            let sha256: &str = KerMlChecksumAlg::Sha256.into();
            if checksum.algorithm == sha256 {
                checksum.value = checksum.value.to_lowercase();
            } else {
                checksum.algorithm = sha256.to_owned();

                let mut src = project
                    .read_source_async(&path)
                    .await
                    .map_err(CanonicalizationError::ProjectRead)?;
                checksum.value = lowercase_hex(
                    hash_reader_async(&mut src)
                        .await
                        .map_err(|e| CanonicalizationError::FileRead(path.clone().into(), e))?,
                );
            }

            Ok((path, checksum))
        });

        let collected_checksums: Result<Vec<(String, InterchangeProjectChecksumRaw)>, _> =
            futures::future::join_all(future_checksums)
                .await
                .into_iter()
                .collect();

        meta.checksum = Some(IndexMap::from_iter(collected_checksums?));
    }
    Ok(meta)
}

/// Anything implementing `ProjectRead` can be treated as a method for accessing (one
/// particular) interchange project.
pub trait ProjectRead {
    // Mandatory

    type Error: ErrorBound;

    /// Read the project's manifest. `Ok(None)` means there is none.
    // TODO: cache project info
    fn get_project(&self) -> Result<Option<ProjectDefinition>, Self::Error>;

    type SourceReader<'a>: Read
    where
        Self: 'a;

    /// Produces a `Read`er for the source file with path `path`
    /// inside a project. *May* require significant network activity.
    fn read_source<P: AsRef<Utf8UnixPath>>(
        &self,
        path: P,
    ) -> Result<Self::SourceReader<'_>, Self::Error>;

    /// List (known) sources of this package. Typically
    /// this is a singleton, but may list multiple. In case
    /// multiple ones are listed they should aim to be in
    /// some typical order of preference.
    ///
    /// In case no sources are included, they should be derived
    /// from the known info, including `ctx` if possible.
    ///
    /// Must not return an empty list; should panic if no sources are available.
    fn sources(&self, ctx: &ProjectContext) -> Result<Vec<Source>, Self::Error>;

    /// Whether the source this project came from can offer several versions
    /// of the same project, so that obtaining it involved a version *choice*.
    ///
    /// True for an index, and for anything else that answers by listing what
    /// it holds. False for a source that names one project outright: a path,
    /// a URL, a git checkout, a source override.
    ///
    /// An unconstrained usage defaults its version constraint to `*` when
    /// this is true: like cargo, that selects every release but no
    /// prerelease. When false, defaulting could only reject the one project
    /// on offer.
    fn source_may_offer_multiple_versions(&self) -> bool;

    // Optional and helpers

    /// Returns the local filesystem root path of this project, if available.
    /// It is used, among other things, to resolve relative path usages. Such
    /// usages will fail resolution if `None` is returned here
    fn project_root(&self) -> Option<&Utf8Path>;

    /// Which manifest this project is written in. A wrapper forwards this
    /// to the project it holds.
    fn format(&self) -> Result<ProjectFormat, Self::Error>;

    /// `is_definitely_invalid` will return `true` only if `get_project()` would definitely
    /// produce an error or `Ok(None)`. If it returns `false` nothing definite can be said.
    ///
    /// Implementations may use this to give shortcuts for eliminating potential interchange
    /// projects. *Should* be significantly faster than running `get_project`.
    fn is_definitely_invalid(&self) -> bool {
        false
    }

    /// The project's version and usages, as the solver reads them.
    /// `Ok(None)` means the project has no manifest.
    ///
    /// An implementation reads and validates only what this needs: a
    /// source that knows them without reading the manifest (an index entry
    /// answers from `versions.json`) does not read it, and a json project
    /// reads `.project.json` alone. [`version_and_usage_by_definition`] is
    /// for a source that has to read the whole project. A wrapper forwards
    /// the wrapped project's answer.
    fn version_and_usage(&self) -> Result<Option<VersionAndUsage>, Self::Error>;

    /// Produces a project hash based on project information and the *non-canonicalized* metadata.
    ///
    /// # Panics
    ///
    /// On a `model.toml` project, which has no project hash.
    fn checksum_non_canonical_hex(&self) -> Result<Option<Sha256HexDigest>, Self::Error> {
        Ok(self.get_project()?.map(|definition| {
            let (info, meta) = hashable_json(definition);
            project_hash_hex(&info, &meta)
        }))
    }

    /// Produces a project hash based on project information and the
    /// *canonicalized* metadata, in which every source file hash is SHA256.
    ///
    /// `Ok(None)` means the project has no manifest.
    ///
    /// # Panics
    ///
    /// On a `model.toml` project, which has no project hash.
    fn checksum_canonical_hex(
        &self,
    ) -> Result<Option<Sha256HexDigest>, CanonicalizationError<Self::Error>> {
        let Some(definition) = self
            .get_project()
            .map_err(CanonicalizationError::ProjectRead)?
        else {
            return Ok(None);
        };
        let (info, meta) = hashable_json(definition);
        let meta = canonicalize_meta(self, meta)?;
        Ok(Some(project_hash_hex(&info, &meta)))
    }

    fn checksum_canonical_variant(&self) -> Result<ProjectChecksum, Self::Error>;

    // TODO: Make this return an associated type instead?
    /// Treat this `ProjectRead` as a (trivial) `ProjectReadAsync`
    fn to_async(self) -> AsAsyncProject<Self>
    where
        Self: Sized,
    {
        AsAsyncProject { inner: self }
    }
}

impl<T: ProjectRead> ProjectRead for &T {
    fn source_may_offer_multiple_versions(&self) -> bool {
        (*self).source_may_offer_multiple_versions()
    }

    type Error = T::Error;

    fn format(&self) -> Result<ProjectFormat, Self::Error> {
        (**self).format()
    }

    fn get_project(&self) -> Result<Option<ProjectDefinition>, Self::Error> {
        (*self).get_project()
    }

    type SourceReader<'a>
        = T::SourceReader<'a>
    where
        Self: 'a;

    fn read_source<P: AsRef<Utf8UnixPath>>(
        &self,
        path: P,
    ) -> Result<Self::SourceReader<'_>, Self::Error> {
        (*self).read_source(path)
    }

    fn sources(&self, ctx: &ProjectContext) -> Result<Vec<Source>, Self::Error> {
        (*self).sources(ctx)
    }

    fn is_definitely_invalid(&self) -> bool {
        (*self).is_definitely_invalid()
    }

    fn version_and_usage(&self) -> Result<Option<VersionAndUsage>, Self::Error> {
        (*self).version_and_usage()
    }

    fn checksum_non_canonical_hex(&self) -> Result<Option<Sha256HexDigest>, Self::Error> {
        (*self).checksum_non_canonical_hex()
    }

    fn checksum_canonical_hex(
        &self,
    ) -> Result<Option<Sha256HexDigest>, CanonicalizationError<Self::Error>> {
        (*self).checksum_canonical_hex()
    }

    fn checksum_canonical_variant(&self) -> Result<ProjectChecksum, Self::Error> {
        (*self).checksum_canonical_variant()
    }

    fn project_root(&self) -> Option<&Utf8Path> {
        (*self).project_root()
    }
}

impl<T: ProjectRead> ProjectRead for &mut T {
    fn source_may_offer_multiple_versions(&self) -> bool {
        (**self).source_may_offer_multiple_versions()
    }

    type Error = T::Error;

    fn format(&self) -> Result<ProjectFormat, Self::Error> {
        (**self).format()
    }

    fn get_project(&self) -> Result<Option<ProjectDefinition>, Self::Error> {
        (**self).get_project()
    }

    type SourceReader<'a>
        = T::SourceReader<'a>
    where
        Self: 'a;

    fn read_source<P: AsRef<Utf8UnixPath>>(
        &self,
        path: P,
    ) -> Result<Self::SourceReader<'_>, Self::Error> {
        (**self).read_source(path)
    }

    fn sources(&self, ctx: &ProjectContext) -> Result<Vec<Source>, Self::Error> {
        (**self).sources(ctx)
    }

    fn is_definitely_invalid(&self) -> bool {
        (**self).is_definitely_invalid()
    }

    fn version_and_usage(&self) -> Result<Option<VersionAndUsage>, Self::Error> {
        (**self).version_and_usage()
    }

    fn checksum_non_canonical_hex(&self) -> Result<Option<Sha256HexDigest>, Self::Error> {
        (**self).checksum_non_canonical_hex()
    }

    fn checksum_canonical_hex(
        &self,
    ) -> Result<Option<Sha256HexDigest>, CanonicalizationError<Self::Error>> {
        (**self).checksum_canonical_hex()
    }

    fn checksum_canonical_variant(&self) -> Result<ProjectChecksum, Self::Error> {
        (**self).checksum_canonical_variant()
    }

    fn project_root(&self) -> Option<&Utf8Path> {
        (**self).project_root()
    }
}

pub trait ProjectReadAsync {
    // Mandatory

    type Error: ErrorBound;

    /// See [`ProjectRead::get_project`].
    fn get_project_async(
        &self,
    ) -> impl Future<Output = Result<Option<ProjectDefinition>, Self::Error>>;

    type SourceReader<'a>: AsyncRead + Unpin
    where
        Self: 'a;

    /// Produces a `Read`er for the source file with path `path`
    /// inside a project. *May* require significant network activity.
    fn read_source_async<P: AsRef<Utf8UnixPath>>(
        &self,
        path: P,
    ) -> impl Future<Output = Result<Self::SourceReader<'_>, Self::Error>>;

    /// List (known) sources of this package. Typically
    /// this is a singleton, but may list multiple. In case
    /// multiple ones are listed they should aim to be in
    /// some typical order of preference.
    ///
    /// See [`ProjectRead::sources`].
    // TODO: should we require the checksum to be verified (i.e. actual, instead of
    // expected)
    fn sources_async(
        &self,
        ctx: &ProjectContext,
    ) -> impl Future<Output = Result<Vec<Source>, Self::Error>>;

    /// Whether the source this project came from can offer several versions
    /// of the same project, so that obtaining it involved a version *choice*.
    ///
    /// True for an index, and for anything else that answers by listing what
    /// it holds. False for a source that names one project outright: a path,
    /// a URL, a git checkout, a source override.
    ///
    /// An unconstrained usage defaults its version constraint to `*` when
    /// this is true: like cargo, that selects every release but no
    /// prerelease. When false, defaulting could only reject the one project
    /// on offer.
    fn source_may_offer_multiple_versions(&self) -> bool;

    // Optional and helpers

    /// See [`ProjectRead::is_definitely_invalid`].
    fn is_definitely_invalid_async(&self) -> impl Future<Output = bool> {
        async { false }
    }

    /// See [`ProjectRead::version_and_usage`].
    fn version_and_usage_async(
        &self,
    ) -> impl Future<Output = Result<Option<VersionAndUsage>, Self::Error>>;

    /// See [`ProjectRead::checksum_non_canonical_hex`].
    ///
    /// # Panics
    ///
    /// On a `model.toml` project, which has no project hash.
    fn checksum_non_canonical_hex_async(
        &self,
    ) -> impl Future<Output = Result<Option<Sha256HexDigest>, Self::Error>> {
        async {
            Ok(self.get_project_async().await?.map(|definition| {
                let (info, meta) = hashable_json(definition);
                project_hash_hex(&info, &meta)
            }))
        }
    }

    /// See [`ProjectRead::checksum_canonical_hex`].
    ///
    /// # Panics
    ///
    /// On a `model.toml` project, which has no project hash.
    fn checksum_canonical_hex_async(
        &self,
    ) -> impl Future<Output = Result<Option<Sha256HexDigest>, CanonicalizationError<Self::Error>>>
    {
        async {
            let Some(definition) = self
                .get_project_async()
                .await
                .map_err(CanonicalizationError::ProjectRead)?
            else {
                return Ok(None);
            };
            let (info, meta) = hashable_json(definition);
            let meta = canonicalize_meta_async(self, meta).await?;
            Ok(Some(project_hash_hex(&info, &meta)))
        }
    }

    fn checksum_canonical_variant_async(
        &self,
    ) -> impl Future<Output = Result<ProjectChecksum, Self::Error>>;

    // Async doesn't make sense for this
    fn project_root(&self) -> Option<&Utf8Path>;

    /// See [`ProjectRead::format`]. Deciding the format never waits on
    /// anything.
    fn format(&self) -> Result<ProjectFormat, Self::Error>;

    /// Treat this `ProjectReadAsync` as a `ProjectRead` run on `runtime`,
    /// observing `token` at every bridge.
    fn to_tokio_sync(
        self,
        runtime: Arc<tokio::runtime::Runtime>,
        token: CancellationToken,
    ) -> AsSyncProjectTokio<Self>
    where
        Self: Sized,
    {
        AsSyncProjectTokio::new(Bridge::new(runtime, token), self)
    }
}

impl<T: ProjectReadAsync> ProjectReadAsync for &T {
    fn source_may_offer_multiple_versions(&self) -> bool {
        (*self).source_may_offer_multiple_versions()
    }

    type Error = T::Error;

    fn format(&self) -> Result<ProjectFormat, Self::Error> {
        (**self).format()
    }

    fn get_project_async(
        &self,
    ) -> impl Future<Output = Result<Option<ProjectDefinition>, Self::Error>> {
        (**self).get_project_async()
    }

    type SourceReader<'a>
        = T::SourceReader<'a>
    where
        Self: 'a;

    fn read_source_async<P: AsRef<Utf8UnixPath>>(
        &self,
        path: P,
    ) -> impl Future<Output = Result<Self::SourceReader<'_>, Self::Error>> {
        (**self).read_source_async(path)
    }

    fn sources_async(
        &self,
        ctx: &ProjectContext,
    ) -> impl Future<Output = Result<Vec<Source>, Self::Error>> {
        (**self).sources_async(ctx)
    }

    fn is_definitely_invalid_async(&self) -> impl Future<Output = bool> {
        (**self).is_definitely_invalid_async()
    }

    fn version_and_usage_async(
        &self,
    ) -> impl Future<Output = Result<Option<VersionAndUsage>, Self::Error>> {
        (**self).version_and_usage_async()
    }

    fn checksum_non_canonical_hex_async(
        &self,
    ) -> impl Future<Output = Result<Option<Sha256HexDigest>, Self::Error>> {
        (**self).checksum_non_canonical_hex_async()
    }

    fn checksum_canonical_hex_async(
        &self,
    ) -> impl Future<Output = Result<Option<Sha256HexDigest>, CanonicalizationError<Self::Error>>>
    {
        (**self).checksum_canonical_hex_async()
    }

    fn checksum_canonical_variant_async(
        &self,
    ) -> impl Future<Output = Result<ProjectChecksum, Self::Error>> {
        (**self).checksum_canonical_variant_async()
    }

    fn project_root(&self) -> Option<&Utf8Path> {
        (**self).project_root()
    }
}

impl<T: ProjectReadAsync> ProjectReadAsync for &mut T {
    fn source_may_offer_multiple_versions(&self) -> bool {
        (**self).source_may_offer_multiple_versions()
    }

    type Error = T::Error;

    fn format(&self) -> Result<ProjectFormat, Self::Error> {
        (**self).format()
    }

    fn get_project_async(
        &self,
    ) -> impl Future<Output = Result<Option<ProjectDefinition>, Self::Error>> {
        (**self).get_project_async()
    }

    type SourceReader<'a>
        = T::SourceReader<'a>
    where
        Self: 'a;

    fn read_source_async<P: AsRef<Utf8UnixPath>>(
        &self,
        path: P,
    ) -> impl Future<Output = Result<Self::SourceReader<'_>, Self::Error>> {
        (**self).read_source_async(path)
    }

    fn sources_async(
        &self,
        ctx: &ProjectContext,
    ) -> impl Future<Output = Result<Vec<Source>, Self::Error>> {
        (**self).sources_async(ctx)
    }

    fn is_definitely_invalid_async(&self) -> impl Future<Output = bool> {
        (**self).is_definitely_invalid_async()
    }

    fn version_and_usage_async(
        &self,
    ) -> impl Future<Output = Result<Option<VersionAndUsage>, Self::Error>> {
        (**self).version_and_usage_async()
    }

    fn checksum_non_canonical_hex_async(
        &self,
    ) -> impl Future<Output = Result<Option<Sha256HexDigest>, Self::Error>> {
        (**self).checksum_non_canonical_hex_async()
    }

    fn checksum_canonical_hex_async(
        &self,
    ) -> impl Future<Output = Result<Option<Sha256HexDigest>, CanonicalizationError<Self::Error>>>
    {
        (**self).checksum_canonical_hex_async()
    }

    fn checksum_canonical_variant_async(
        &self,
    ) -> impl Future<Output = Result<ProjectChecksum, Self::Error>> {
        (**self).checksum_canonical_variant_async()
    }

    fn project_root(&self) -> Option<&Utf8Path> {
        (**self).project_root()
    }
}

// TODO: Eliminate the need for this?
#[derive(Error, Debug)]
pub enum ProjectOrIOError<ProjectError> {
    #[error(transparent)]
    Project(ProjectError),
    #[error(transparent)]
    Io(#[from] Box<FsIoError>),
}

impl<ProjectError> From<FsIoError> for ProjectOrIOError<ProjectError> {
    fn from(v: FsIoError) -> Self {
        Self::Io(Box::new(v))
    }
}

pub trait ProjectMut: ProjectRead {
    /// Store the project's manifest: a `model.toml`, or the json documents
    /// `json` names. A `model.toml` snapshot has one document, so `json`
    /// does not apply to it.
    ///
    /// The snapshot is valid already, and nothing here checks it again.
    /// `overwrite` governs a manifest that is already there. A project that
    /// holds one format refuses the other; a directory holding both is
    /// ambiguous and refuses either.
    ///
    /// A failed call leaves the manifest files as they were and no file of
    /// its own behind, except that a failure while replacing the second of
    /// two json documents leaves the first replaced.
    fn put_manifest(
        &mut self,
        manifest: &ManifestSnapshot,
        json: JsonDocuments,
        overwrite: bool,
    ) -> Result<(), Self::Error>;

    fn write_source<P: AsRef<Utf8UnixPath>, R: Read>(
        &mut self,
        path: P,
        source: &mut R,
        overwrite: bool,
    ) -> Result<(), Self::Error>;
}

impl<T: ProjectMut> ProjectMut for &mut T {
    fn put_manifest(
        &mut self,
        manifest: &ManifestSnapshot,
        json: JsonDocuments,
        overwrite: bool,
    ) -> Result<(), Self::Error> {
        (**self).put_manifest(manifest, json, overwrite)
    }

    fn write_source<P: AsRef<Utf8UnixPath>, R: Read>(
        &mut self,
        path: P,
        source: &mut R,
        overwrite: bool,
    ) -> Result<(), Self::Error> {
        (**self).write_source(path, source, overwrite)
    }
}

/// Intended to wrap an `ProjectRead`, indicating that it should
/// be treated as a (trivial) `ProjectReadAsync`.
#[derive(Debug)]
pub struct AsAsyncProject<T> {
    pub inner: T,
}

#[derive(Debug)]
pub struct AsAsyncReader<T> {
    inner: T,
}

impl<T> AsAsyncReader<T> {
    pub const fn new(inner: T) -> Self {
        Self { inner }
    }
}

impl<T: Read + Unpin> AsyncRead for AsAsyncReader<T> {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        buf: &mut [u8],
    ) -> std::task::Poll<io::Result<usize>> {
        std::task::Poll::Ready(self.get_mut().inner.read(buf))
    }
}

impl<T: ProjectRead> ProjectReadAsync for AsAsyncProject<T>
where
    for<'a> <T as ProjectRead>::SourceReader<'a>: Unpin,
{
    fn source_may_offer_multiple_versions(&self) -> bool {
        self.inner.source_may_offer_multiple_versions()
    }

    type Error = <T as ProjectRead>::Error;

    fn format(&self) -> Result<ProjectFormat, Self::Error> {
        self.inner.format()
    }

    async fn get_project_async(&self) -> Result<Option<ProjectDefinition>, Self::Error> {
        self.inner.get_project()
    }

    type SourceReader<'a>
        = AsAsyncReader<<T as ProjectRead>::SourceReader<'a>>
    where
        Self: 'a;

    async fn read_source_async<P: AsRef<Utf8UnixPath>>(
        &self,
        path: P,
    ) -> Result<Self::SourceReader<'_>, Self::Error> {
        Ok(AsAsyncReader {
            inner: self.inner.read_source(path)?,
        })
    }

    async fn sources_async(&self, ctx: &ProjectContext) -> Result<Vec<Source>, Self::Error> {
        self.inner.sources(ctx)
    }

    // Forward selected `ProjectRead` methods explicitly so that sync-side
    // overrides on `T` (e.g. a prefetched digest) are honoured on the async
    // side too.
    async fn version_and_usage_async(&self) -> Result<Option<VersionAndUsage>, Self::Error> {
        self.inner.version_and_usage()
    }

    async fn is_definitely_invalid_async(&self) -> bool {
        self.inner.is_definitely_invalid()
    }

    async fn checksum_canonical_hex_async(
        &self,
    ) -> Result<Option<Sha256HexDigest>, CanonicalizationError<Self::Error>> {
        self.inner.checksum_canonical_hex()
    }

    async fn checksum_canonical_variant_async(&self) -> Result<ProjectChecksum, Self::Error> {
        self.inner.checksum_canonical_variant()
    }

    fn project_root(&self) -> Option<&Utf8Path> {
        self.inner.project_root()
    }
}

/// Wrapper intended to wrap a `ProjectReadAsync`, indicating that it be treated as
/// a `ProjectRead`, using a provided tokio runtime. Every bridge observes
/// the cancellation token (`crate::cancel`), so an operation that was
/// cancelled returns [`Cancellable::Cancelled`] at its next call.
#[derive(Debug)]
#[non_exhaustive]
pub struct AsSyncProjectTokio<T> {
    bridge: Bridge,
    inner: T,
}

impl<T> AsSyncProjectTokio<T> {
    pub fn new(bridge: Bridge, inner: T) -> Self {
        Self { bridge, inner }
    }

    /// The bridged project.
    pub fn inner(&self) -> &T {
        &self.inner
    }

    /// The bridged project, unwrapped.
    pub fn into_inner(self) -> T {
        self.inner
    }
}

#[derive(Debug)]
#[non_exhaustive]
pub struct AsSyncReaderTokio<T> {
    bridge: Bridge,
    inner: T,
}

impl<T> AsSyncReaderTokio<T> {
    pub fn new(bridge: Bridge, inner: T) -> Self {
        Self { bridge, inner }
    }
}

impl<T: AsyncRead + Unpin> Read for AsSyncReaderTokio<T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        use futures::AsyncReadExt as _;
        self.bridge
            .run_value(self.inner.read(buf))
            .unwrap_or_else(|| Err(crate::cancel::cancelled_io_error()))
    }
}

impl<T: ProjectReadAsync> ProjectRead for AsSyncProjectTokio<T> {
    fn source_may_offer_multiple_versions(&self) -> bool {
        self.inner.source_may_offer_multiple_versions()
    }

    type Error = Cancellable<<T as ProjectReadAsync>::Error>;

    fn format(&self) -> Result<ProjectFormat, Self::Error> {
        self.inner.format().map_err(Cancellable::Inner)
    }

    fn get_project(&self) -> Result<Option<ProjectDefinition>, Self::Error> {
        self.bridge.run(self.inner.get_project_async())
    }

    type SourceReader<'a>
        = AsSyncReaderTokio<<T as ProjectReadAsync>::SourceReader<'a>>
    where
        Self: 'a;

    fn read_source<P: AsRef<Utf8UnixPath>>(
        &self,
        path: P,
    ) -> Result<Self::SourceReader<'_>, Self::Error> {
        let reader = self.bridge.run(self.inner.read_source_async(path))?;
        Ok(AsSyncReaderTokio::new(self.bridge.clone(), reader))
    }

    fn sources(&self, ctx: &ProjectContext) -> Result<Vec<Source>, Self::Error> {
        self.bridge.run(self.inner.sources_async(ctx))
    }

    fn version_and_usage(&self) -> Result<Option<VersionAndUsage>, Self::Error> {
        self.bridge.run(self.inner.version_and_usage_async())
    }

    fn is_definitely_invalid(&self) -> bool {
        // A cancelled probe says nothing; the next `Result` checkpoint
        // reports the cancellation.
        self.bridge
            .run_value(self.inner.is_definitely_invalid_async())
            .unwrap_or(false)
    }

    fn checksum_canonical_hex(
        &self,
    ) -> Result<Option<Sha256HexDigest>, CanonicalizationError<Self::Error>> {
        match self
            .bridge
            .run_value(self.inner.checksum_canonical_hex_async())
        {
            Some(Ok(hex)) => Ok(hex),
            Some(Err(CanonicalizationError::ProjectRead(error))) => Err(
                CanonicalizationError::ProjectRead(Cancellable::Inner(error)),
            ),
            Some(Err(CanonicalizationError::FileRead(path, error))) => {
                Err(CanonicalizationError::FileRead(path, error))
            }
            None => Err(CanonicalizationError::ProjectRead(Cancellable::Cancelled(
                crate::cancel::Cancelled,
            ))),
        }
    }

    fn checksum_canonical_variant(&self) -> Result<ProjectChecksum, Self::Error> {
        self.bridge
            .run(self.inner.checksum_canonical_variant_async())
    }

    fn project_root(&self) -> Option<&Utf8Path> {
        self.inner.project_root()
    }
}

#[cfg(test)]
#[path = "./mod_tests.rs"]
mod tests;
