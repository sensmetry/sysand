// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

use crate::paths::{
    NormalizeError, RelativizePathError, ResolvePathError, normalize_relative, relativize_path_in,
};
use std::{
    fs::File,
    io::{ErrorKind, Read},
};

use camino::{Utf8Path, Utf8PathBuf};
use thiserror::Error;
use typed_path::{Utf8UnixPath, Utf8UnixPathBuf};

use indexmap::IndexMap;

use crate::{
    context::ProjectContext,
    lock::Source,
    manifest::{
        MODEL_TOML_FILE, ModelToml, ParsedModelToml, TomlDocument, diagnostics::Diagnostic,
        kpar_view, project::ResolvedProject,
    },
    model::{
        InterchangeProjectInfoPartial, InterchangeProjectInfoRaw,
        InterchangeProjectMetadataPartial, InterchangeProjectMetadataRaw, META_JSON_FILE,
        PROJECT_JSON_FILE, PartialManifest,
    },
    project::{
        FormatError, JsonDefinition, JsonDocuments, JsonMaps, ManifestDocuments, ManifestSnapshot,
        ProjectDefinition, ProjectMut, ProjectRead, VersionAndUsage,
        utils::{ToPathBuf as _, wrapfs},
        version_and_usage_by_definition,
    },
    utils::format_err,
};

use super::{
    CanonicalizationError, ProjectChecksum,
    utils::{
        FsIoError, ProjectDeserializationError, ProjectSerializationError, read_json_manifest,
        validate_manifest,
    },
};

pub use crate::project::ProjectFormat;

/// Which manifests `dir` holds.
///
/// Uses `wrapfs::is_file`, so an IO error is reported and a *directory*
/// named `.project.json` is ignored.
pub fn detect_format(dir: &Utf8Path) -> Result<ProjectFormat, Box<FsIoError>> {
    let toml = wrapfs::is_file(dir.join(MODEL_TOML_FILE))?;
    Ok(ProjectFormat::from_presence(
        toml,
        json_manifest(dir)?.is_some(),
    ))
}

/// The json manifest `dir` holds, `.project.json` first when it holds both.
pub(crate) fn json_manifest(dir: &Utf8Path) -> Result<Option<&'static str>, Box<FsIoError>> {
    for file in [PROJECT_JSON_FILE, META_JSON_FILE] {
        if wrapfs::is_file(dir.join(file))? {
            return Ok(Some(file));
        }
    }
    Ok(None)
}

/// Project stored in a local directory as an extracted KPAR archive.
/// Source file paths with (unix) segments `segment1/.../segmentN` are
/// re-interpreted as filesystem-native paths resolved relative to
/// and under `project_path`.
#[derive(Clone, Debug)]
pub struct LocalSrcProject {
    /// Path used in `Source::LocalSrc` returned by `.sources()`.
    /// If `None` no source will be given.
    /// E.g. if used in lockfile would be the path relative to the lockfile.
    // TODO: Consider removing this and replacing it with some way of
    // relativizing `project_path` at the call site of .sources().
    nominal_path: Option<Utf8UnixPathBuf>,
    /// Path used when locating the project internally.
    /// Should be absolute.
    project_path: Utf8PathBuf,
    // TODO: enforce that the project matches the checksum if provided
    // before reading; see LocalKparProject for example
    expected_checksum: Option<String>,
    /// The manifest of a workspace member, resolved by its workspace.
    ///
    /// A member's manifest may carry inheritance markers, which resolve only
    /// against the workspace, so a member's `model.toml` is read through
    /// this and never resolved here. It must match the `model.toml` on
    /// disk: whoever edits the file replaces it.
    member_manifest: Option<Box<ResolvedProject>>,
}

impl LocalSrcProject {
    /// Access the project. No invariants will be checked. If `nominal_path` is provided,
    /// `sources()` will work.
    pub fn new_access(path: impl Into<Utf8PathBuf>, nominal_path: Option<Utf8UnixPathBuf>) -> Self {
        Self {
            nominal_path,
            project_path: path.into(),
            expected_checksum: None,
            member_manifest: None,
        }
    }

    /// Like [`Self::new_access`], for a caller that already knows the
    /// canonical project checksum (e.g. an environment that recorded it at
    /// install time), sparing a hash of the whole project tree.
    pub fn new_access_with_checksum(
        path: impl Into<Utf8PathBuf>,
        nominal_path: Option<Utf8UnixPathBuf>,
        checksum: String,
    ) -> Self {
        Self {
            expected_checksum: Some(checksum),
            ..Self::new_access(path, nominal_path)
        }
    }

    /// The directory this project is read from.
    pub fn path(&self) -> &Utf8Path {
        &self.project_path
    }

    /// The same project, read as a workspace member whose manifest its
    /// workspace resolved to `manifest`.
    #[must_use]
    pub fn with_member(mut self, manifest: ResolvedProject) -> Self {
        self.member_manifest = Some(Box::new(manifest));
        self
    }

    /// [`LocalSrcProject::new_access`] for a workspace member whose
    /// manifest its workspace resolved to `manifest`.
    pub fn new_member(
        path: impl Into<Utf8PathBuf>,
        nominal_path: Option<Utf8UnixPathBuf>,
        manifest: ResolvedProject,
    ) -> Self {
        Self::new_access(path, nominal_path).with_member(manifest)
    }

    /// Replace the member's manifest, after its `model.toml` changed.
    pub fn set_member_manifest(&mut self, manifest: ResolvedProject) {
        self.member_manifest = Some(Box::new(manifest));
    }

    pub fn root_path(&self) -> &Utf8Path {
        &self.project_path
    }

    pub fn set_path(&mut self, path: impl Into<Utf8PathBuf>) {
        self.project_path = path.into();
    }

    pub fn nominal_path(&self) -> Option<&Utf8UnixPath> {
        self.nominal_path.as_deref()
    }

    pub fn set_nominal_path(&mut self, path: Option<Utf8UnixPathBuf>) {
        self.nominal_path = path;
    }

    pub fn info_path(&self) -> Utf8PathBuf {
        self.project_path.join(".project.json")
    }

    pub fn meta_path(&self) -> Utf8PathBuf {
        self.project_path.join(".meta.json")
    }

    pub fn get_unix_path<P: AsRef<Utf8Path>>(
        &self,
        path: P,
    ) -> Result<Utf8UnixPathBuf, UnixPathError> {
        let path = relativize_path_in(&path, self.root_path())?
            .ok_or_else(|| UnixPathError::PathOutsideProject(path.to_path_buf()))?;

        Ok(path)
    }

    pub fn get_source_path<P: AsRef<Utf8UnixPath>>(
        &self,
        path: P,
    ) -> Result<Utf8PathBuf, PathError> {
        let path = path.as_ref();
        let utf_path = if path.is_absolute() {
            if !cfg!(feature = "lenient-checks") {
                return Err(PathError::AbsolutePath(path.to_owned()));
            }
            // This should never fail, as the only way for a Unix path to be absolute is to begin
            // at root /.
            path.strip_prefix("/")
                .expect("internal path processing error")
        } else {
            path
        };

        let normalized =
            normalize_relative(utf_path.as_str()).map_err(|source| PathError::UnsafePath {
                path: utf_path.as_str().into(),
                source,
            })?;

        let mut final_path = self.root_path().to_owned();
        for component in normalized.as_str().split('/') {
            final_path.push(component);
        }
        Ok(final_path)
    }

    pub fn set_index(&mut self, new_index: IndexMap<String, String>) -> Result<(), LocalSrcError> {
        self.replace_json(JsonDocuments::Meta, |_info, meta| {
            meta.index = Some(new_index);
        })
    }

    /// Replace `.project.json` with `info`, which must be valid with the
    /// `.meta.json` the project has.
    pub fn set_info(&mut self, info: InterchangeProjectInfoRaw) -> Result<(), LocalSrcError> {
        self.replace_json(JsonDocuments::Info, |current, _meta| *current = info)
    }

    /// Replace `.meta.json` with `meta`, which must be valid with the
    /// `.project.json` the project has.
    pub fn set_meta(&mut self, meta: InterchangeProjectMetadataRaw) -> Result<(), LocalSrcError> {
        self.replace_json(JsonDocuments::Meta, |_info, current| *current = meta)
    }

    /// Let `replace` change the json documents of the project, and write
    /// the ones `documents` names when the result is valid.
    fn replace_json(
        &mut self,
        documents: JsonDocuments,
        replace: impl FnOnce(&mut InterchangeProjectInfoRaw, &mut InterchangeProjectMetadataRaw),
    ) -> Result<(), LocalSrcError> {
        let (mut info, mut meta) = match self.get_project()? {
            None => return Err(LocalSrcError::MissingMeta),
            Some(ProjectDefinition::Toml(_)) => {
                return Err(self.format_error(FormatError::JsonWriteToToml(META_JSON_FILE)));
            }
            Some(ProjectDefinition::Json(json)) => json.into_documents(),
        };
        replace(&mut info, &mut meta);
        let manifest = ManifestSnapshot::from_definition(JsonDefinition::new(info, meta).map_err(
            |error| {
                ProjectDeserializationError::invalid(
                    META_JSON_FILE,
                    Diagnostic::error(format_err(error)),
                )
            },
        )?);
        self.put_manifest(&manifest, documents, true)
    }
}

impl LocalSrcProject {
    /// The json documents as the files hold them.
    pub fn read_json_documents(&self) -> Result<JsonMaps, LocalSrcError> {
        let read = |file: &'static str| -> Result<_, LocalSrcError> {
            let path = self.project_path.join(file);
            let text = wrapfs::read_to_string(&path)?;
            Ok(serde_json::from_str(&text)
                .map_err(|e| ProjectDeserializationError::new(&path, e))?)
        };
        Ok(JsonMaps::new(
            read(PROJECT_JSON_FILE)?,
            read(META_JSON_FILE)?,
        ))
    }
}

impl LocalSrcProject {
    /// Read `model.toml`: the member's manifest as its workspace resolved
    /// it, or the file resolved standalone.
    fn read_model_toml(&self) -> Result<ResolvedProject, LocalSrcError> {
        if let Some(manifest) = &self.member_manifest {
            return Ok((**manifest).clone());
        }
        let text = self.model_toml_text()?;
        Ok(kpar_view::resolved_of_text(MODEL_TOML_FILE, &text)?)
    }

    /// The project's `model.toml` resolved, taking `model_toml` as the read
    /// of it when one is given and the project is not a workspace member.
    fn resolved_model_toml(
        &self,
        model_toml: Option<ParsedModelToml>,
    ) -> Result<ResolvedProject, LocalSrcError> {
        match model_toml {
            Some(parsed) if self.member_manifest.is_none() => Ok(kpar_view::resolved_of_parsed(
                MODEL_TOML_FILE,
                parsed.manifest,
            )?),
            Some(_) | None => self.read_model_toml(),
        }
    }

    /// [`ProjectRead::get_project`], taking `model_toml` as the read of the
    /// project's `model.toml` when one is given and the project has one.
    pub fn get_project_parsed(
        &self,
        model_toml: Option<ParsedModelToml>,
    ) -> Result<Option<ProjectDefinition>, LocalSrcError> {
        match detect_format(&self.project_path)? {
            // Refused before either manifest is read.
            ProjectFormat::Both => return Err(self.ambiguous_error()?),
            ProjectFormat::Toml => {
                let resolved = self.resolved_model_toml(model_toml)?;
                return Ok(Some(ProjectDefinition::Toml(Box::new(resolved))));
            }
            ProjectFormat::Json | ProjectFormat::Neither => {}
        }

        // Metadata first: it carries the metamodel that errors about the
        // other document may name.
        let meta = self.read_json::<InterchangeProjectMetadataPartial>(None)?;
        let info = self.read_json::<InterchangeProjectInfoPartial>(
            meta.as_ref().and_then(|meta| meta.metamodel.as_deref()),
        )?;
        ProjectDefinition::from_json(info, meta).map_err(|problem| self.format_error(problem))
    }

    /// [`LocalSrcProject::get_project_parsed`], for a project that is about
    /// to be edited: the manifest comes with the document it was read from,
    /// the text of a `model.toml` or a copy of each json document. A
    /// `model.toml` is not parsed for editing until an edit needs it.
    pub fn get_project_for_edit(
        &self,
        model_toml: Option<ParsedModelToml>,
    ) -> Result<Option<ManifestSnapshot>, LocalSrcError> {
        match detect_format(&self.project_path)? {
            ProjectFormat::Both => return Err(self.ambiguous_error()?),
            ProjectFormat::Toml => {
                // The walk's read is the document, unless the manifest is a
                // workspace member's.
                if self.member_manifest.is_none()
                    && let Some(ParsedModelToml {
                        kind: _,
                        manifest,
                        document: Some(document),
                    }) = model_toml
                {
                    let resolved = kpar_view::resolved_of_parsed(MODEL_TOML_FILE, manifest)?;
                    return Ok(Some(ManifestSnapshot::toml(
                        resolved,
                        TomlDocument::Parsed(document),
                    )));
                }
                let text = self.model_toml_text()?;
                let parsed = ModelToml::parse_with_kind(MODEL_TOML_FILE, &text);
                let resolved = match &self.member_manifest {
                    Some(manifest) => (**manifest).clone(),
                    None => kpar_view::resolved_of_parsed(MODEL_TOML_FILE, parsed.manifest)?,
                };
                let Some(document) = parsed.document else {
                    unreachable!("a manifest that resolved is TOML")
                };
                return Ok(Some(ManifestSnapshot::toml(
                    resolved,
                    TomlDocument::Parsed(document),
                )));
            }
            ProjectFormat::Json | ProjectFormat::Neither => {}
        }

        // Metadata first: it carries the metamodel that errors about the
        // other document may name.
        let meta = self.read_json_map::<InterchangeProjectMetadataPartial>(None)?;
        let info = self.read_json_map::<InterchangeProjectInfoPartial>(
            meta.as_ref()
                .and_then(|(meta, _)| meta.metamodel.as_deref()),
        )?;
        let (info, meta) = match (info, meta) {
            (Some((info, info_map)), Some((meta, meta_map))) => {
                let definition = JsonDefinition::new(info, meta)
                    .map_err(|error| self.format_error(FormatError::Invalid(Box::new(error))))?;
                let maps = JsonMaps::new(info_map, meta_map);
                return Ok(Some(ManifestSnapshot::json(definition, maps)));
            }
            (info, meta) => (info.map(|(info, _)| info), meta.map(|(meta, _)| meta)),
        };
        // One document or none: the error, or no project.
        match ProjectDefinition::from_json(info, meta) {
            Ok(_) => Ok(None),
            Err(problem) => Err(self.format_error(problem)),
        }
    }

    /// [`LocalSrcProject::read_json`], with the document as the file has
    /// it.
    fn read_json_map<T: PartialManifest>(
        &self,
        metamodel: Option<&str>,
    ) -> Result<Option<(T::Validated, serde_json::Map<String, serde_json::Value>)>, LocalSrcError>
    {
        let path = self.project_path.join(T::FILE);
        let file = match wrapfs::File::open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let map: serde_json::Map<String, serde_json::Value> =
            serde_json::from_reader(std::io::BufReader::new(file))
                .map_err(|e| ProjectDeserializationError::new(T::FILE, e))?;
        let partial = T::deserialize(map.clone())
            .map_err(|e| ProjectDeserializationError::new(T::FILE, e))?;
        let validated = validate_manifest(T::FILE, partial.validate_manifest(metamodel))?;
        Ok(Some((validated, map)))
    }

    /// The json manifest document `T`, `None` when the project has no such
    /// file.
    fn read_json<T: PartialManifest>(
        &self,
        metamodel: Option<&str>,
    ) -> Result<Option<T::Validated>, LocalSrcError> {
        let path = self.project_path.join(T::FILE);
        let file = match wrapfs::File::open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        Ok(Some(read_json_manifest::<T>(file, metamodel)?))
    }

    /// The error of this project breaking the format rules.
    fn format_error(&self, problem: FormatError) -> LocalSrcError {
        LocalSrcError::Format {
            dir: self.project_path.clone(),
            problem,
        }
    }

    /// The error for a directory holding both `model.toml` and a json
    /// manifest.
    fn ambiguous_error(&self) -> Result<LocalSrcError, LocalSrcError> {
        Ok(self.format_error(FormatError::Ambiguous {
            json: json_manifest(&self.project_path)?.unwrap_or(PROJECT_JSON_FILE),
        }))
    }

    /// The project's hash, which only a json project has.
    fn project_checksum(&self) -> Result<String, LocalSrcError> {
        if let Some(checksum) = &self.expected_checksum {
            return Ok(checksum.clone());
        }
        if detect_format(&self.project_path)? == ProjectFormat::Toml {
            return Err(self.format_error(FormatError::TomlHasNoChecksum));
        }
        self.checksum_canonical_hex()
            .map_err(|e| match e {
                CanonicalizationError::ProjectRead(e) => e,
                CanonicalizationError::FileRead(path, error) => {
                    LocalSrcError::Io(FsIoError::ReadFile(String::from(path).into(), error).into())
                }
            })?
            .ok_or(LocalSrcError::MissingInfoMeta {
                missing: NO_MANIFEST,
            })
    }

    fn model_toml_text(&self) -> Result<String, LocalSrcError> {
        Ok(wrapfs::read_to_string(
            self.project_path.join(MODEL_TOML_FILE),
        )?)
    }

    /// Write the files, each as a sibling that replaces its target only
    /// once every file is written. A target that exists is replaced only
    /// with `overwrite`.
    fn put_files(
        &self,
        files: &[(&'static str, Vec<u8>)],
        overwrite: bool,
    ) -> Result<(), LocalSrcError> {
        if !overwrite {
            for (file, _) in files {
                if wrapfs::exists(self.project_path.join(file))? {
                    return Err(LocalSrcError::AlreadyExists(format!(
                        "`{file}` already exists"
                    )));
                }
            }
        }
        wrapfs::create_dir_all(&self.project_path)?;
        let paths: Vec<_> = files
            .iter()
            .map(|(file, contents)| (self.project_path.join(file), contents.as_slice()))
            .collect();
        wrapfs::write_all_atomic(
            paths
                .iter()
                .map(|(path, contents)| (path.as_path(), *contents)),
        )?;
        Ok(())
    }
}

/// `document` pretty-printed with a trailing newline.
fn json_bytes(
    file: &str,
    document: &serde_json::Map<String, serde_json::Value>,
) -> Result<Vec<u8>, LocalSrcError> {
    let mut buf = serde_json::to_vec_pretty(document)
        .map_err(|e| ProjectSerializationError::new(format!("failed to serialize `{file}`"), e))?;
    buf.push(b'\n');
    Ok(buf)
}

impl ProjectMut for LocalSrcProject {
    fn put_manifest(
        &mut self,
        manifest: &ManifestSnapshot,
        json: JsonDocuments,
        overwrite: bool,
    ) -> Result<(), LocalSrcError> {
        match manifest.documents() {
            ManifestDocuments::Toml(document) => {
                self.format()?
                    .check_toml_write()
                    .map_err(|problem| self.format_error(problem))?;
                self.put_files(
                    &[(MODEL_TOML_FILE, document.text().into_bytes())],
                    overwrite,
                )
            }
            ManifestDocuments::Json(maps) => {
                let format = detect_format(&self.project_path)?;
                let mut files = Vec::new();
                if json.has_meta() {
                    format
                        .check_json_write(META_JSON_FILE)
                        .map_err(|problem| self.format_error(problem))?;
                    files.push((META_JSON_FILE, json_bytes(META_JSON_FILE, maps.meta())?));
                }
                if json.has_info() {
                    format
                        .check_json_write(PROJECT_JSON_FILE)
                        .map_err(|problem| self.format_error(problem))?;
                    files.push((
                        PROJECT_JSON_FILE,
                        json_bytes(PROJECT_JSON_FILE, maps.info())?,
                    ));
                }
                self.put_files(&files, overwrite)
            }
        }
    }

    fn write_source<P: AsRef<Utf8UnixPath>, R: Read>(
        &mut self,
        path: P,
        source: &mut R,
        overwrite: bool,
    ) -> Result<(), LocalSrcError> {
        let source_path = self.get_source_path(path)?;

        if let Some(parents) = source_path.parent() {
            wrapfs::create_dir_all(parents)?;
        }

        let mut file = create_file(&source_path, overwrite, source_path.as_str())?;
        std::io::copy(source, &mut file).map_err(|e| FsIoError::WriteFile(source_path, e))?;

        Ok(())
    }
}

/// What a directory with no manifest is missing.
const NO_MANIFEST: &str = "`model.toml`, or `.project.json` and `.meta.json`";

#[derive(Error, Debug)]
pub enum LocalSrcError {
    #[error("{0}")]
    AlreadyExists(String),
    #[error("project is missing metadata file `.meta.json`")]
    MissingMeta,
    /// The project has no manifest to read. `missing` names what is
    /// missing.
    #[error("project is missing {missing}")]
    MissingInfoMeta { missing: &'static str },
    #[error("`{dir}` {problem}")]
    Format {
        dir: Utf8PathBuf,
        problem: FormatError,
    },
    #[error(transparent)]
    Deserialize(#[from] ProjectDeserializationError),
    #[error(transparent)]
    Serialize(#[from] ProjectSerializationError),
    #[error(transparent)]
    Path(#[from] PathError),
    #[error(transparent)]
    Io(#[from] Box<FsIoError>),
    #[error(
        "cannot construct a relative path from the workspace/project
        directory to one of its dependencies' directory"
    )]
    ImpossibleRelativePath(#[from] RelativizePathError),
}

impl From<FsIoError> for LocalSrcError {
    fn from(v: FsIoError) -> Self {
        Self::Io(Box::new(v))
    }
}

#[derive(Error, Debug)]
pub enum UnixPathError {
    #[error("path `{0}`\n  is outside the project directory")]
    PathOutsideProject(Utf8PathBuf),
    #[error(transparent)]
    Resolve(#[from] ResolvePathError),
}

#[derive(Error, Debug)]
pub enum PathError {
    #[error("path `{path}` is unsafe")]
    UnsafePath {
        path: Box<str>,
        #[source]
        source: NormalizeError,
    },
    #[error("path `{0}` is absolute")]
    AbsolutePath(Utf8UnixPathBuf),
}

impl ProjectRead for LocalSrcProject {
    type Error = LocalSrcError;

    fn project_root(&self) -> Option<&Utf8Path> {
        Some(&self.project_path)
    }

    fn format(&self) -> Result<ProjectFormat, Self::Error> {
        Ok(detect_format(&self.project_path)?)
    }

    fn get_project(&self) -> Result<Option<ProjectDefinition>, LocalSrcError> {
        self.get_project_parsed(None)
    }

    fn version_and_usage(&self) -> Result<Option<VersionAndUsage>, LocalSrcError> {
        match detect_format(&self.project_path)? {
            ProjectFormat::Both => Err(self.ambiguous_error()?),
            ProjectFormat::Toml => version_and_usage_by_definition(self),
            ProjectFormat::Json | ProjectFormat::Neither => {
                let Some(info) = self.read_json::<InterchangeProjectInfoPartial>(None)? else {
                    return Ok(None);
                };
                match VersionAndUsage::of_info(&info) {
                    Ok(read) => Ok(Some(read)),
                    Err(problem) => Err(self.format_error(problem)),
                }
            }
        }
    }

    type SourceReader<'a> = File;

    fn read_source<P: AsRef<Utf8UnixPath>>(
        &self,
        path: P,
    ) -> Result<Self::SourceReader<'_>, LocalSrcError> {
        let source_path = self.get_source_path(path)?;

        let f = wrapfs::File::open(&source_path)?;

        Ok(f)
    }

    // TODO: should `sources` be decoupled from `ProjectRead`? It requires knowing additional
    // integrity details, such as kpar/project checksums, which therefore have to be stored
    // inside the ProjectRead implementer, as there is no other wrapper used. This needs a
    // consistent design for all project types. E.g. should they contain any checksums? when
    // should they be verified to match the project?
    fn sources(&self, ctx: &ProjectContext) -> Result<Vec<Source>, Self::Error> {
        let checksum = self.project_checksum()?;
        let src_path = ctx
            .lockfile_path(self.nominal_path.as_ref(), &self.project_path)?
            .into_string()
            .into();
        Ok(vec![Source::LocalSrc { src_path, checksum }])
    }

    fn source_may_offer_multiple_versions(&self) -> bool {
        // A path names one project.
        false
    }

    fn checksum_canonical_variant(&self) -> Result<ProjectChecksum, Self::Error> {
        Ok(ProjectChecksum::Project(self.project_checksum()?))
    }
}

/// Creates the file at `path`, truncating an existing one only when
/// `overwrite`. Otherwise an existing file is an `AlreadyExists` error naming
/// it as `what`.
fn create_file(path: &Utf8Path, overwrite: bool, what: &str) -> Result<File, LocalSrcError> {
    if overwrite {
        return Ok(wrapfs::File::create(path)?);
    }
    wrapfs::File::create_new(path).map_err(|err| {
        if err.kind() == ErrorKind::AlreadyExists {
            LocalSrcError::AlreadyExists(format!("`{what}` already exists"))
        } else {
            err.into()
        }
    })
}

#[cfg(test)]
#[path = "./local_src_tests.rs"]
mod tests;
