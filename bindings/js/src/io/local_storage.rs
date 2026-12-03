// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

use std::io::{Cursor, Read};
use sysand_core::context::ProjectContext;

use sysand_core::lock::Source;
use sysand_core::paths::{DirectoryPath, UnixPathError};
use sysand_core::project::{
    CanonicalizationError, FormatError, ProjectChecksum, VersionAndUsage,
    version_and_usage_by_definition,
};
use sysand_core::utils::Sha256HexDigest;
use sysand_core::{
    manifest::{MODEL_TOML_FILE, kpar_view, project::ResolvedProject},
    model::{
        InterchangeProjectInfoPartial, InterchangeProjectMetadataPartial, META_JSON_FILE,
        PROJECT_JSON_FILE, PartialManifest,
    },
    project::{
        JsonDocuments, ManifestDocuments, ManifestSnapshot, ProjectDefinition, ProjectFormat,
        ProjectMut, ProjectRead,
        utils::{FsIoError, ProjectDeserializationError, read_json_manifest},
    },
};

use thiserror::Error;
use typed_path::{Utf8UnixPath, Utf8UnixPathBuf};

use crate::local_storage_utils::{LocalStorageError, LocalStorageVFS, get_local_browser_storage};

#[derive(Debug)]
pub struct ProjectLocalBrowserStorage {
    pub root_path: Utf8UnixPathBuf,
    pub vfs: LocalStorageVFS,
    // TODO: enforce that the project matches the checksum if provided
    // before reading; see LocalKparProject for example
    pub expected_checksum: Option<Sha256HexDigest>,
}

pub fn open_project_local_storage<S: AsRef<str>, P: AsRef<Utf8UnixPath>>(
    prefix: S,
    root_path: P,
) -> Result<ProjectLocalBrowserStorage, Error> {
    Ok(ProjectLocalBrowserStorage {
        root_path: root_path.as_ref().to_path_buf(),
        vfs: get_local_browser_storage(prefix)?,
        expected_checksum: None,
    })
}

#[derive(Error, Debug)]
pub enum Error {
    #[error("refusing to overwrite already existing `{0}`")]
    AlreadyExists(Box<str>),
    #[error("failed to get `window` object")]
    NoWindow,
    #[error("failed to get `window.localStorage` object")]
    NoLocalStorage,
    /// String since JsValue is not Send/Sync
    #[error("JS error: {0}")]
    Js(String),
    #[error(transparent)]
    Io(#[from] Box<FsIoError>),
    #[error("failed to serialize")]
    SerializeHandle(#[from] serde_json::Error),
    #[error("key `{0}` not found in local storage")]
    KeyNotFound(String),
    #[error("project is missing `model.toml`, or `.project.json` and/or `.meta.json`")]
    MissingInfoMeta,
    #[error("`{root}` {problem}")]
    Format {
        root: Utf8UnixPathBuf,
        problem: FormatError,
    },
    #[error(transparent)]
    Deserialize(#[from] ProjectDeserializationError),
    #[error("project root cannot be written in a lockfile: {0}")]
    UnlockablePath(#[from] UnixPathError),
}

impl From<wasm_bindgen::JsValue> for Error {
    fn from(value: wasm_bindgen::JsValue) -> Self {
        Self::Js(format!("{value:?}"))
    }
}

impl From<FsIoError> for Error {
    fn from(v: FsIoError) -> Self {
        Self::Io(Box::new(v))
    }
}

impl From<LocalStorageError> for Error {
    fn from(value: LocalStorageError) -> Self {
        match value {
            LocalStorageError::NoWindow => Self::NoWindow,
            LocalStorageError::NoLocalStorage => Self::NoLocalStorage,
            LocalStorageError::Js(js_value) => Self::Js(js_value),
            LocalStorageError::Io(error) => Self::Io(error),
            LocalStorageError::Serialize(error) => Self::SerializeHandle(error),
            LocalStorageError::KeyNotFound(key) => Self::KeyNotFound(key),
        }
    }
}

impl ProjectLocalBrowserStorage {
    /// The KPAR view of the `model.toml` under `root_path`.
    fn read_model_toml(&self) -> Result<ResolvedProject, Error> {
        let text = self.vfs.read_string(self.root_path.join(MODEL_TOML_FILE))?;
        Ok(kpar_view::resolved_of_text(MODEL_TOML_FILE, &text)?)
    }

    /// The json manifest document `T`, `None` when the store has no such
    /// key.
    fn read_json<T: PartialManifest>(
        &self,
        metamodel: Option<&str>,
    ) -> Result<Option<T::Validated>, Error> {
        match self.vfs.read_string(self.root_path.join(T::FILE)) {
            Ok(text) => Ok(Some(read_json_manifest::<T>(text.as_bytes(), metamodel)?)),
            Err(LocalStorageError::KeyNotFound(_)) => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    /// Write the manifest files in order. A failed write puts back the
    /// files already written, as they were.
    fn write_manifest_files(
        &self,
        files: &[(&'static str, String)],
        overwrite: bool,
    ) -> Result<(), Error> {
        if !overwrite {
            for (file, _) in files {
                if self.vfs.exists(self.root_path.join(file))? {
                    return Err(Error::AlreadyExists((*file).into()));
                }
            }
        }
        let mut written = Vec::new();
        for (file, contents) in files {
            let path = self.root_path.join(file);
            let before = if self.vfs.exists(&path)? {
                Some(self.vfs.read_string(&path)?)
            } else {
                None
            };
            if let Err(error) = self.vfs.write_string(&path, contents) {
                for (path, before) in written.iter().rev() {
                    drop(match before {
                        Some(text) => self.vfs.write_string(path, text),
                        None => self.vfs.delete(path),
                    });
                }
                return Err(error.into());
            }
            written.push((path, before));
        }
        Ok(())
    }

    /// The error of this project breaking the format rules.
    fn format_error(&self, problem: FormatError) -> Error {
        Error::Format {
            root: self.root_path.clone(),
            problem,
        }
    }

    /// The project's hash, which only a json project has.
    fn project_checksum(&self) -> Result<Sha256HexDigest, Error> {
        if let Some(checksum) = &self.expected_checksum {
            return Ok(checksum.clone());
        }
        if self.format()? == ProjectFormat::Toml {
            return Err(self.format_error(FormatError::TomlHasNoChecksum));
        }
        self.checksum_canonical_hex()
            .map_err(|e| match e {
                CanonicalizationError::ProjectRead(e) => e,
                CanonicalizationError::FileRead(path, error) => {
                    Error::Io(FsIoError::ReadFile(String::from(path).into(), error).into())
                }
            })?
            .ok_or(Error::MissingInfoMeta)
    }
}

impl ProjectRead for ProjectLocalBrowserStorage {
    type Error = Error;

    fn format(&self) -> Result<ProjectFormat, Self::Error> {
        let toml = self.vfs.exists(self.root_path.join(MODEL_TOML_FILE))?;
        let json = self.vfs.exists(self.root_path.join(PROJECT_JSON_FILE))?
            || self.vfs.exists(self.root_path.join(META_JSON_FILE))?;
        Ok(ProjectFormat::from_presence(toml, json))
    }

    fn version_and_usage(&self) -> Result<Option<VersionAndUsage>, Self::Error> {
        match self.format()? {
            ProjectFormat::Toml | ProjectFormat::Both => version_and_usage_by_definition(self),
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

    fn get_project(&self) -> Result<Option<ProjectDefinition>, Self::Error> {
        match self.format()? {
            ProjectFormat::Both => {
                let json = if self.vfs.exists(self.root_path.join(PROJECT_JSON_FILE))? {
                    PROJECT_JSON_FILE
                } else {
                    META_JSON_FILE
                };
                return Err(self.format_error(FormatError::Ambiguous { json }));
            }
            ProjectFormat::Toml => {
                return Ok(Some(ProjectDefinition::Toml(Box::new(
                    self.read_model_toml()?,
                ))));
            }
            ProjectFormat::Json | ProjectFormat::Neither => {}
        }

        // The metadata is read first because it carries the metamodel,
        // which a message about the other document may need to name.
        let meta = self.read_json::<InterchangeProjectMetadataPartial>(None)?;
        let info = self.read_json::<InterchangeProjectInfoPartial>(
            meta.as_ref().and_then(|meta| meta.metamodel.as_deref()),
        )?;
        ProjectDefinition::from_json(info, meta).map_err(|problem| self.format_error(problem))
    }

    type SourceReader<'a> = Cursor<String>;

    fn read_source<P: AsRef<Utf8UnixPath>>(
        &self,
        path: P,
    ) -> Result<Self::SourceReader<'_>, Self::Error> {
        Ok(Cursor::new(
            self.vfs.read_string(self.root_path.join(path))?,
        ))
    }

    fn sources(&self, _ctx: &ProjectContext) -> Result<Vec<Source>, Self::Error> {
        let checksum = self.project_checksum()?;
        Ok(vec![Source::LocalSrc {
            src_path: DirectoryPath::parse(self.root_path.as_str())?,
            checksum,
        }])
    }

    fn source_may_offer_multiple_versions(&self) -> bool {
        // A path names one project. The browser-storage environment hands back
        // one of these per installed version, so the same caveat applies as for
        // `LocalDirectoryEnvironment::get_project_storage`.
        false
    }

    fn checksum_canonical_variant(&self) -> Result<ProjectChecksum, Self::Error> {
        Ok(ProjectChecksum::Project(self.project_checksum()?))
    }

    fn project_root(&self) -> Option<&camino::Utf8Path> {
        // LocalStorage should not be treated as a filesystem
        None
    }
}

impl ProjectMut for ProjectLocalBrowserStorage {
    fn put_manifest(
        &mut self,
        manifest: &ManifestSnapshot,
        json: JsonDocuments,
        overwrite: bool,
    ) -> Result<(), Self::Error> {
        let mut files = Vec::new();
        match manifest.documents() {
            ManifestDocuments::Toml(document) => {
                self.format()?
                    .check_toml_write()
                    .map_err(|problem| self.format_error(problem))?;
                files.push((MODEL_TOML_FILE, document.text()));
            }
            ManifestDocuments::Json(maps) => {
                let format = self.format()?;
                if json.has_meta() {
                    format
                        .check_json_write(META_JSON_FILE)
                        .map_err(|problem| self.format_error(problem))?;
                    files.push((
                        META_JSON_FILE,
                        serde_json::to_string(maps.meta()).map_err(LocalStorageError::from)?,
                    ));
                }
                if json.has_info() {
                    format
                        .check_json_write(PROJECT_JSON_FILE)
                        .map_err(|problem| self.format_error(problem))?;
                    files.push((
                        PROJECT_JSON_FILE,
                        serde_json::to_string(maps.info()).map_err(LocalStorageError::from)?,
                    ));
                }
            }
        }
        self.write_manifest_files(&files, overwrite)
    }

    fn write_source<P: AsRef<Utf8UnixPath>, R: Read>(
        &mut self,
        path: P,
        source: &mut R,
        overwrite: bool,
    ) -> Result<(), Self::Error> {
        let file_path = self.root_path.join(&path);

        if !overwrite && self.vfs.exists(&file_path)? {
            return Err(Error::AlreadyExists(file_path.as_str().into()));
        }

        self.vfs.write_reader(&file_path, source)?;

        Ok(())
    }
}
