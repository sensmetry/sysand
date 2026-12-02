// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

#[cfg(feature = "filesystem")]
use camino::{Utf8Path, Utf8PathBuf};
use semver::Version;
use thiserror::Error;

use crate::{
    env::{
        PutProjectError, ReadEnvironment, WriteEnvironment,
        utils::{CloneError, clone_read_project},
    },
    project::{
        ProjectChecksum, ProjectDefinition, ProjectRead,
        utils::{Identifier, is_urn_sysand, pair},
    },
    purl::parse_sysand_purl,
};
#[cfg(feature = "filesystem")]
use crate::{
    project::{
        local_kpar::{KparInnerPath, LocalKParProject},
        utils::{FsIoError, wrapfs},
    },
    resolve::file::{FileResolverProject, FileResolverProjectError},
    workspace::{self, model_toml::DiscoverError},
};

#[derive(Error, Debug)]
enum CheckInstallError<EnvReadError> {
    #[error("project with IRI `{0}` is already installed")]
    AlreadyInstalled(Box<str>),
    #[error("project with IRI `{0}` already has version `{1}` installed")]
    AlreadyInstalledVersion(Box<str>, Version),
    #[error("unknown version of project with IRI `{0}` is already installed")]
    AlreadyInstalledUnknownVersion(Box<str>),
    #[error("environment read error")]
    EnvRead(#[source] EnvReadError),
}

fn check_install<S: AsRef<str>, E: ReadEnvironment>(
    uri: S,
    version: &Version,
    env: &E,
    allow_overwrite: bool,
    allow_multiple: bool,
) -> Result<(), CheckInstallError<E::ReadError>> {
    if allow_overwrite && allow_multiple {
        return Ok(());
    }
    let project_present = env.has(&uri).map_err(CheckInstallError::EnvRead)?;

    if !allow_overwrite && !allow_multiple {
        if project_present {
            return Err(CheckInstallError::AlreadyInstalled(uri.as_ref().into()));
        }
        return Ok(());
    }

    if project_present {
        let version_present = env
            .has_version(&uri, version)
            .map_err(CheckInstallError::EnvRead)?;

        if !allow_overwrite && version_present {
            return Err(CheckInstallError::AlreadyInstalledVersion(
                uri.as_ref().into(),
                version.clone(),
            ));
        }
        if !allow_multiple && !version_present {
            return Err(CheckInstallError::AlreadyInstalledUnknownVersion(
                uri.as_ref().into(),
            ));
        }
    }

    Ok(())
}

#[derive(Error, Debug)]
pub enum EnvInstallError<EnvReadError, ProjectReadError, InstallationError> {
    #[error("project with IRI `{0}` is already installed")]
    AlreadyInstalled(Box<str>),
    #[error("project with IRI `{0}` already has version `{1}` installed")]
    AlreadyInstalledVersion(Box<str>, Version),
    #[error("unknown version of project with IRI `{0}` is already installed")]
    AlreadyInstalledUnknownVersion(Box<str>),
    #[error("environment read error")]
    EnvRead(#[source] EnvReadError),
    #[error("project read error")]
    ProjectRead(#[source] ProjectReadError),
    #[error("missing spec error")]
    MissingSpec,
    /// The identifier is derived from a publisher and name, and the project
    /// declares another publisher or name.
    #[error(
        "project `{project}` cannot be installed as `{identifier}`, which names a project of another publisher or name"
    )]
    IdentityMismatch {
        identifier: Box<str>,
        project: String,
    },
    #[error("project installation error")]
    Installation(#[source] InstallationError),
}

type InstallationError<EnvWriteError, ProjectReadError, ProjectWriteError> =
    PutProjectError<EnvWriteError, CloneError<ProjectReadError, ProjectWriteError>>;

/// The error of [`do_env_install_project`] installing `P` into `E`
pub type EnvInstallProjectError<E, P> = EnvInstallError<
    <E as ReadEnvironment>::ReadError,
    <P as ProjectRead>::Error,
    InstallationError<
        <E as WriteEnvironment>::WriteError,
        <P as ProjectRead>::Error,
        <<E as WriteEnvironment>::InterchangeProjectMut as ProjectRead>::Error,
    >,
>;

impl<EnvReadError, ProjectReadError, I> From<CheckInstallError<EnvReadError>>
    for EnvInstallError<EnvReadError, ProjectReadError, I>
{
    fn from(value: CheckInstallError<EnvReadError>) -> Self {
        match value {
            CheckInstallError::AlreadyInstalled(s) => Self::AlreadyInstalled(s),
            CheckInstallError::EnvRead(e) => Self::EnvRead(e),
            CheckInstallError::AlreadyInstalledVersion(iri, version) => {
                Self::AlreadyInstalledVersion(iri, version)
            }
            CheckInstallError::AlreadyInstalledUnknownVersion(iri) => {
                Self::AlreadyInstalledUnknownVersion(iri)
            }
        }
    }
}

/// Install `storage`, whose manifest `definition` is, as `uri` at
/// `version`.
pub fn do_env_install_project<S: AsRef<str>, P: ProjectRead, E: WriteEnvironment>(
    uri: S,
    version: &Version,
    storage: &P,
    definition: ProjectDefinition,
    checksum: Option<ProjectChecksum>,
    env: &mut E,
    allow_overwrite: bool,
    allow_multiple: bool,
) -> Result<
    (),
    EnvInstallError<
        E::ReadError,
        P::Error,
        InstallationError<
            E::WriteError,
            P::Error,
            <E::InterchangeProjectMut as ProjectRead>::Error,
        >,
    >,
> {
    check_install(&uri, version, env, allow_overwrite, allow_multiple)?;
    check_identity(uri.as_ref(), &definition)?;

    let installing = "Installing";
    let header = crate::style::get_style_config().header;
    log::info!(
        "{header}{installing:>12}{header:#} `{}` {version}",
        uri.as_ref(),
    );

    env.put_project(uri, version, checksum, |p| {
        clone_read_project(storage, definition, p, true).map(|_| ())
    })
    .map_err(EnvInstallError::Installation)?;

    Ok(())
}

/// A `pkg:sysand` or `urn:sysand` identifier is derived from a publisher
/// and name, so it must be the one the project's own publisher and name
/// give.
fn check_identity<EnvReadError, ProjectReadError, I>(
    identifier: &str,
    definition: &ProjectDefinition,
) -> Result<(), EnvInstallError<EnvReadError, ProjectReadError, I>> {
    let derived_from_name =
        is_urn_sysand(identifier) || !matches!(parse_sysand_purl(identifier), Ok(None));
    if !derived_from_name {
        return Ok(());
    }
    if definition.identifier().as_ref().map(Identifier::as_str) == Some(identifier) {
        return Ok(());
    }
    Err(EnvInstallError::IdentityMismatch {
        identifier: identifier.into(),
        project: pair(definition.publisher(), definition.name()),
    })
}

#[cfg(feature = "filesystem")]
#[derive(Error, Debug)]
pub enum EnvInstallPathError<InstallError> {
    #[error(transparent)]
    Io(#[from] Box<FsIoError>),
    #[error("unable to find project at `{0}`")]
    NotFound(Utf8PathBuf),
    #[error("project at `{0}` lacks project information")]
    MissingInfo(Utf8PathBuf),
    #[error(transparent)]
    ProjectRead(#[from] FileResolverProjectError),
    /// `location` lies under a workspace root without being a member,
    /// or its workspace cannot be read.
    #[error(transparent)]
    Workspace(DiscoverError),
    #[error(transparent)]
    Installation(InstallError),
    // TODO: install `model.toml` projects, rewriting path usages as a build does.
    /// `model.toml` projects are used only in place, as editable projects.
    #[error("`{0}` is a `model.toml` project, which cannot be copied yet")]
    TomlProject(Utf8PathBuf),
}

/// Same as [`do_env_install_project`], but installs the project at `location`
/// (a KPAR or a project directory), with the version and checksum it has
#[cfg(feature = "filesystem")]
pub fn do_env_install_path<E: WriteEnvironment>(
    identifier: &Identifier,
    location: &Utf8Path,
    env: &mut E,
    allow_overwrite: bool,
    allow_multiple: bool,
) -> Result<(), EnvInstallPathError<EnvInstallProjectError<E, FileResolverProject>>> {
    let metadata = wrapfs::metadata(location)?;
    let project = if metadata.is_file() {
        FileResolverProject::LocalKParProject(LocalKParProject::new_access(
            location,
            KparInnerPath::Guess,
            None,
        ))
    } else if metadata.is_dir() {
        // A member that inherits keys cannot be read without its workspace
        FileResolverProject::LocalSrcProject(
            workspace::project_at_path(location.to_owned(), None)
                .map_err(EnvInstallPathError::Workspace)?,
        )
    } else {
        return Err(EnvInstallPathError::NotFound(location.to_owned()));
    };

    let definition = match project.get_project()? {
        Some(ProjectDefinition::Toml(_)) => {
            return Err(EnvInstallPathError::TomlProject(location.to_owned()));
        }
        Some(definition) => definition,
        None => return Err(EnvInstallPathError::MissingInfo(location.to_owned())),
    };
    let checksum = project.checksum_canonical_variant()?;
    do_env_install_project(
        identifier,
        &definition.semantic_version(),
        &project,
        definition,
        Some(checksum),
        env,
        allow_overwrite,
        allow_multiple,
    )
    .map_err(EnvInstallPathError::Installation)
}

#[cfg(test)]
#[path = "./install_tests.rs"]
mod tests;
