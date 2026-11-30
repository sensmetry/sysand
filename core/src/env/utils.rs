// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

use crate::{
    project::{
        JsonDefinition, JsonDocuments, ManifestSnapshot, ProjectDefinition, ProjectMut,
        ProjectRead, utils::FsIoError,
    },
    utils::license_file_stems,
};

use thiserror::Error;
use typed_path::Utf8UnixPath;

/// Trait to use as a bound for all errors exposed through public
/// crate interfaces. This makes it convenient to use anyhow::Error.
pub trait ErrorBound: std::error::Error + Send + Sync + 'static {}
impl<T> ErrorBound for T where T: std::error::Error + Send + Sync + 'static {}

#[derive(Error, Debug)]
pub enum CloneError<ProjectReadError: ErrorBound, EnvironmentWriteError: ErrorBound> {
    #[error("project read error")]
    ProjectRead(#[source] ProjectReadError),
    #[error("environment write error")]
    EnvWrite(#[source] EnvironmentWriteError),
    #[error("incomplete project: {0}")]
    IncompleteSource(&'static str),
    // TODO: copy `model.toml` projects, rewriting path usages as a build does.
    /// `model.toml` projects are used only in place, as editable projects.
    #[error("`{0}` is a `model.toml` project, which cannot be copied yet")]
    TomlProject(String),
    #[error(transparent)]
    Io(#[from] Box<FsIoError>),
}

impl<ProjectReadError: ErrorBound, EnvironmentWriteError: ErrorBound> From<FsIoError>
    for CloneError<ProjectReadError, EnvironmentWriteError>
{
    fn from(v: FsIoError) -> Self {
        Self::Io(Box::new(v))
    }
}

/// Copies the project from `from` to `to`. Returns project metadata
pub fn clone_project<P: ProjectRead, Q: ProjectMut>(
    from: &P,
    to: &mut Q,
    overwrite: bool,
) -> Result<JsonDefinition, CloneError<P::Error, Q::Error>> {
    match from.get_project().map_err(CloneError::ProjectRead)? {
        None => Err(CloneError::IncompleteSource(
            "missing `.project.json` and `.meta.json`",
        )),
        Some(definition) => clone_read_project(from, definition, to, overwrite),
    }
}

/// Copies the project from `from` to `to`, given `definition`, the
/// manifest read from `from`. Returns project metadata
pub fn clone_read_project<P: ProjectRead, Q: ProjectMut>(
    from: &P,
    definition: ProjectDefinition,
    to: &mut Q,
    overwrite: bool,
) -> Result<JsonDefinition, CloneError<P::Error, Q::Error>> {
    match definition {
        ProjectDefinition::Toml(project) => {
            Err(CloneError::TomlProject(project.name.as_str().to_owned()))
        }
        ProjectDefinition::Json(json) => {
            let (info, meta) = (json.info(), json.meta());
            to.put_manifest(
                &ManifestSnapshot::from_definition(json.clone()),
                JsonDocuments::Both,
                overwrite,
            )
            .map_err(CloneError::EnvWrite)?;

            for source_path in &meta.source_paths(true) {
                let mut source = from
                    .read_source(source_path)
                    .map_err(CloneError::ProjectRead)?;
                to.write_source(source_path, &mut source, overwrite)
                    .map_err(CloneError::EnvWrite)?;
            }
            // A root-shaped document checksums every file in the archive, so
            // the copy needs all of them to match its own `checksum`.
            if meta.root.is_some() {
                let sources = meta.source_paths(true);
                for key in meta.checksum.iter().flat_map(|checksum| checksum.keys()) {
                    if !sources.contains(key) {
                        copy_optional_file(from, to, overwrite, key.as_str())?;
                    }
                }
            }
            copy_optional_file(from, to, overwrite, "README.md")?;

            if let Some(l) = info.license.as_deref() {
                match spdx::Expression::parse(l) {
                    Ok(expr) => {
                        for stem in license_file_stems(&expr) {
                            let relative = format!("LICENSES/{stem}.txt");
                            copy_optional_file(from, to, overwrite, relative)?;
                        }
                    }
                    Err(e) => {
                        log::debug!(
                            "project's license `{l}` is not a valid SPDX license expression:\n{e}"
                        );
                    }
                }
            }

            Ok(json)
        }
    }
}

fn copy_optional_file<P: ProjectRead, Q: ProjectMut, S: AsRef<Utf8UnixPath>>(
    from: &P,
    to: &mut Q,
    overwrite: bool,
    path: S,
) -> Result<(), CloneError<P::Error, Q::Error>> {
    match from.read_source(&path) {
        Ok(mut f) => {
            to.write_source(path, &mut f, overwrite)
                .map_err(CloneError::EnvWrite)?;
        }
        Err(e) => {
            log::debug!("failed to read `{}` from a project: {e}", path.as_ref());
            let mut error: &dyn std::error::Error = &e;
            while let Some(source) = error.source() {
                log::debug!("  caused by: {source}");
                error = source;
            }
        }
    }
    Ok(())
}
