// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

use std::{
    collections::{HashMap, hash_map::Entry},
    fmt,
    num::NonZeroU64,
};

use camino::Utf8PathBuf;
use fluent_uri::Iri;
#[cfg(feature = "python")]
use pyo3::IntoPyObject;
use semver::Version;
use thiserror::Error;
use typed_path::Utf8UnixPathBuf;

use crate::paths::{DirectoryPath, EditablePath, FilePath};

use crate::{
    commands::env::do_env_install_project,
    env::{ProjectChecksumResult, WriteEnvironment, utils::ErrorBound},
    lock::{Lock, Project, Source},
    model::ProjectPublisher,
    project::{ProjectChecksum, ProjectDefinition, ProjectRead},
    utils::{ProvidedProjects, Sha256HexDigest, format_err},
};

#[derive(Error, Debug)]
pub enum SyncError<UrlParseError: ErrorBound, GitError: ErrorBound, Env: WriteEnvironment> {
    #[error(
        "incorrect checksum for project with `{id}` in lockfile:\n\
        expected `{expected}`, but the actual is\n\
        `{actual}`"
    )]
    BadChecksum {
        id: String,
        expected: ProjectChecksum,
        actual: ProjectChecksum,
    },
    #[error(transparent)]
    ProjectMismatch(Box<ProjectMismatchError>),
    #[error("project with identifiers {0:?} has no known sources in lockfile")]
    MissingSource(Box<[String]>),
    /// An entry with no sources whose identifiers are OMG standard-library
    /// IRIs pins a release Sysand does not know about. Any other entry
    /// with no sources is [`Self::MissingSource`].
    #[error(
        "the lockfile pins standard library `{name}` at `{version}`, which this Sysand does not know about"
    )]
    UnknownStdLib { name: String, version: Version },
    #[error("no IRI given for project with src_path = `{0}` in lockfile")]
    MissingIriSrcPath(Box<str>),
    #[error("no IRI given for project with remote_src = `{0}` in lockfile")]
    MissingIriRemoteSrc(Box<str>),
    #[error("no IRI given for project with kpar_path = `{0}` in lockfile")]
    MissingIriLocalKparPath(Box<str>),
    #[error("no IRI given for project with remote_kpar = `{0}` in lockfile")]
    MissingIriRemoteKparPath(Box<str>),
    #[error("no IRI given for project with index_kpar = `{0}` in lockfile")]
    MissingIriIndexKparUrl(Box<str>),
    #[error("no IRI given for project with remote_git = `{0}` in lockfile")]
    MissingIriRemoteGitUrl(Box<str>),
    #[error(
        "cannot handle project with IRI `{0}` residing in local file (type `local_src`) storage"
    )]
    MissingSrcPathStorage(Box<str>),
    #[error("cannot handle project with IRI `{0}` residing in remote (type `remote_src`) storage")]
    MissingRemoteSrcStorage(Box<str>),
    #[error(
        "cannot handle project with IRI `{0}` residing in local kpar (type `local_kpar`) storage"
    )]
    MissingLocalKparStorage(Box<str>),
    #[error(
        "cannot handle project with IRI `{0}` residing in remote kpar (type `remote_kpar`) storage"
    )]
    MissingRemoteKparStorage(Box<str>),
    #[error(
        "cannot handle project with IRI `{0}` residing in index kpar (type `index_kpar`) storage"
    )]
    MissingIndexKparStorage(Box<str>),
    #[error(
        "cannot handle project with IRI `{0}` residing in remote git repo (type `remote_git`) storage"
    )]
    MissingRemoteGitStorage(Box<str>),
    #[error("failed to download git project from {0}")]
    GitDownload(Box<str>, #[source] GitError),
    #[error("invalid remote source URL `{0}`")]
    InvalidRemoteSource(Box<str>, #[source] UrlParseError),
    // TODO: type
    #[error("failed to install project `{id}`:\n{cause}")]
    InstallFail { id: String, cause: String },
    #[error(
        "tried to install a non-provided version {version} of `{iri}`, which is\n\
        an IRI marked as being provided by your tooling; provided versions are:\n\
        {provided_versions:?}"
    )]
    InvalidProvidedVersion {
        iri: Box<str>,
        version: Version,
        provided_versions: Vec<String>,
    },
    // TODO: preserve error type
    #[error("project read error: {0}")]
    ProjectRead(String),
    // These can't use `#[from]` due to potentially overlapping impls
    #[error("environment read error")]
    EnvRead(Env::ReadError),
    #[error("environment write error")]
    EnvWrite(Env::WriteError),
}

/// What a source provides is not the project the lockfile records
#[derive(Error, Debug)]
#[error(
    "project `{id}` from {source_kind} `{source_location}` has {field} `{actual}`,\n\
    but the lockfile records {field} `{expected}`"
)]
pub struct ProjectMismatchError {
    pub id: String,
    /// The lockfile's key for the source, e.g. `src_path`
    pub source_kind: &'static str,
    pub source_location: String,
    /// `publisher`, `name` or `version`
    pub field: &'static str,
    pub expected: String,
    pub actual: String,
}

/// One project `do_sync` installed, pruned or kept, by its first identifier.
///
/// With the `python` feature it converts into a dict with these field names.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "python", derive(IntoPyObject))]
pub struct SyncedProject {
    pub iri: String,
    #[cfg_attr(
        feature = "python",
        pyo3(into_py_with = crate::project::utils::version_to_py)
    )]
    pub version: Version,
}

/// Why an installed project does not match the lockfile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MismatchKind {
    /// The files on disk do not hash to what the lockfile (or, for an
    /// archive, its manifest) records. `file` names
    /// the first offending file when the digest is per file.
    Checksum { file: Option<Utf8UnixPathBuf> },
    /// `env.toml` records the project but its directory or manifest is
    /// gone.
    MissingFromDisk,
    /// The lockfile has the project, `env.toml` does not.
    NotRecorded,
}

impl MismatchKind {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Checksum { file: _ } => "checksum",
            Self::MissingFromDisk => "missing",
            Self::NotRecorded => "not-recorded",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    pub iri: String,
    pub version: Version,
    pub kind: MismatchKind,
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { iri, version, kind } = self;
        match kind {
            MismatchKind::Checksum { file: None } => {
                write!(
                    f,
                    "installed project `{iri}` does not match the lockfile checksum"
                )
            }
            MismatchKind::Checksum { file: Some(file) } => write!(
                f,
                "installed project `{iri}` does not match the lockfile checksum;\n\
                {SP:>8} `{file}` differs from what its `.meta.json` records",
                SP = ' '
            ),
            MismatchKind::MissingFromDisk => {
                write!(f, "`env.toml` records `{iri}`, which is not installed")
            }
            MismatchKind::NotRecorded => {
                write!(
                    f,
                    "`{iri}` {version} is in `sysand-lock.toml` but not installed"
                )
            }
        }
    }
}

/// How a manifest and the lockfile disagree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StaleKind {
    /// The usage's constraint does not accept the locked version.
    Constraint { constraint: String, locked: String },
    /// The manifest has a usage the lockfile does not record.
    Added,
    /// The lockfile records a usage the manifest does not have.
    Removed,
    /// The manifest's project has no lockfile entry at all.
    ManifestMissing,
}

impl StaleKind {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Constraint {
                constraint: _,
                locked: _,
            } => "constraint",
            Self::Added => "added",
            Self::Removed => "removed",
            Self::ManifestMissing => "manifest-missing",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleUsage {
    pub manifest: Utf8PathBuf,
    /// The usage identifier; the project's own for `ManifestMissing`.
    pub usage: String,
    pub kind: StaleKind,
}

impl fmt::Display for StaleUsage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            manifest,
            usage,
            kind,
        } = self;
        write!(f, "the lockfile does not match the manifests: ")?;
        match kind {
            StaleKind::Constraint { constraint, locked } => write!(
                f,
                "`{usage}` is `{constraint}` in `{manifest}` and `{locked}` in `sysand-lock.toml`"
            )?,
            StaleKind::Added => {
                write!(
                    f,
                    "`{usage}` is in `{manifest}` and not in `sysand-lock.toml`"
                )?;
            }
            StaleKind::Removed => write!(
                f,
                "`{usage}` is in `sysand-lock.toml` and no longer in `{manifest}`"
            )?,
            StaleKind::ManifestMissing => {
                write!(f, "`{manifest}` (`{usage}`) is not in `sysand-lock.toml`")?;
            }
        }
        Ok(())
    }
}

/// What a sync did and, on failure, what it had done so far.
///
/// Filled in progressively, so a `&mut outcome` passed in holds exactly
/// what was installed and pruned before a failure.
///
/// With the `python` feature it converts into a dict with these field names,
/// each a list of `SyncedProject` dicts.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "python", derive(IntoPyObject))]
pub struct SyncOutcome {
    pub installed: Vec<SyncedProject>,
    pub pruned: Vec<SyncedProject>,
    /// Lockfile entries that were already installed and verified, or
    /// editable; provided projects are not recorded.
    pub kept: Vec<SyncedProject>,
    /// `--verify`: lockfile entries whose installation was read back
    /// from disk and matches. Empty for a plain
    /// sync, which trusts `env.toml`.
    pub verified: Vec<SyncedProject>,
    /// `--verify`: entries that do not match.
    pub mismatched: Vec<Mismatch>,
    /// `--verify`: directories under `lib/` that `env.toml` does not
    /// record, relative to the environment root.
    #[cfg_attr(feature = "python", pyo3(into_py_with = unix_paths_to_py))]
    pub unrecorded: Vec<Utf8UnixPathBuf>,
    /// `--repair`: entries reinstalled because they mismatched or were
    /// missing.
    pub repaired: Vec<SyncedProject>,
    /// `--verify`: manifest usages the lockfile does not reflect; never
    /// repaired.
    pub stale: Vec<StaleUsage>,
}

impl SyncOutcome {
    /// Whether anything on disk changed.
    pub fn wrote(&self) -> bool {
        !self.installed.is_empty() || !self.pruned.is_empty() || !self.repaired.is_empty()
    }

    /// Whether verification found nothing wrong.
    pub fn is_clean(&self) -> bool {
        self.problems() == 0
    }

    /// The number of verification findings.
    pub fn problems(&self) -> usize {
        self.mismatched.len() + self.unrecorded.len() + self.stale.len()
    }

    /// The text of a directory under `lib/` that `env.toml` does not record.
    pub fn unrecorded_message(path: &Utf8UnixPathBuf) -> String {
        format!("`{path}` is installed but not recorded in `env.toml`")
    }

    /// Every verification finding's text, in report order.
    pub fn findings(&self) -> Vec<String> {
        self.mismatched
            .iter()
            .map(ToString::to_string)
            .chain(self.unrecorded.iter().map(Self::unrecorded_message))
            .chain(self.stale.iter().map(ToString::to_string))
            .collect()
    }
}

#[cfg(feature = "python")]
// The `Cow<'_, Vec<_>>` signature is dictated by `into_py_with`.
#[expect(
    clippy::owned_cow,
    reason = "the signature is dictated by `into_py_with`"
)]
fn unix_paths_to_py<'py>(
    paths: std::borrow::Cow<'_, Vec<Utf8UnixPathBuf>>,
    py: pyo3::Python<'py>,
) -> pyo3::PyResult<pyo3::Bound<'py, pyo3::PyAny>> {
    use pyo3::IntoPyObjectExt as _;
    paths
        .iter()
        .map(|path| path.as_str().to_owned())
        .collect::<Vec<_>>()
        .into_bound_py_any(py)
}

#[cfg(feature = "python")]
impl<'py> IntoPyObject<'py> for Mismatch {
    type Target = pyo3::types::PyDict;
    type Output = pyo3::Bound<'py, Self::Target>;
    type Error = pyo3::PyErr;

    /// `{iri, version, kind, file, message}`: the text under `message`,
    /// the kind as its name.
    fn into_pyobject(self, py: pyo3::Python<'py>) -> Result<Self::Output, Self::Error> {
        use pyo3::types::PyDictMethods as _;
        let dict = pyo3::types::PyDict::new(py);
        dict.set_item("message", self.to_string())?;
        dict.set_item("iri", &self.iri)?;
        dict.set_item("version", self.version.to_string())?;
        dict.set_item("kind", self.kind.name())?;
        dict.set_item(
            "file",
            match &self.kind {
                MismatchKind::Checksum { file: Some(file) } => Some(file.as_str()),
                _ => None,
            },
        )?;
        Ok(dict)
    }
}

#[cfg(feature = "python")]
impl<'py> IntoPyObject<'py> for StaleUsage {
    type Target = pyo3::types::PyDict;
    type Output = pyo3::Bound<'py, Self::Target>;
    type Error = pyo3::PyErr;

    /// `{manifest, usage, kind, message}`: the text under `message`.
    fn into_pyobject(self, py: pyo3::Python<'py>) -> Result<Self::Output, Self::Error> {
        use pyo3::types::PyDictMethods as _;
        let dict = pyo3::types::PyDict::new(py);
        dict.set_item("message", self.to_string())?;
        dict.set_item("manifest", self.manifest.as_str())?;
        dict.set_item("usage", &self.usage)?;
        dict.set_item("kind", self.kind.name())?;
        Ok(dict)
    }
}

// TODO: take `lock` by value
// TODO: Use AnyProject::try_from_source to avoid having so many arguments
pub fn do_sync<
    Environment,
    CreateEditableStorage,
    EditableStorage,
    EditableError: ErrorBound,
    CreateSrcPathStorage,
    SrcPathStorage,
    CreateRemoteSrcStorage,
    RemoteSrcStorage,
    CreateKParPathStorage,
    KParPathStorage,
    CreateRemoteKParStorage,
    RemoteKParStorage,
    CreateIndexKParStorage,
    IndexKParStorage,
    UrlParseError: ErrorBound,
    CreateRemoteGitStorage,
    RemoteGitStorage,
    GitError: ErrorBound,
>(
    lockfile: &Lock,
    env: &mut Environment,
    editable_storage: Option<CreateEditableStorage>,
    src_path_storage: Option<CreateSrcPathStorage>,
    remote_src_storage: Option<CreateRemoteSrcStorage>,
    kpar_path_storage: Option<CreateKParPathStorage>,
    remote_kpar_storage: Option<CreateRemoteKParStorage>,
    index_kpar_storage: Option<CreateIndexKParStorage>,
    remote_git_storage: Option<CreateRemoteGitStorage>,
    provided_usages: &ProvidedProjects,
    no_prune: bool,
    outcome: &mut SyncOutcome,
) -> Result<(), SyncError<UrlParseError, GitError, Environment>>
where
    Environment: WriteEnvironment,
    CreateEditableStorage: Fn(EditablePath) -> Result<EditableStorage, EditableError>,
    EditableStorage: ProjectRead,
    CreateSrcPathStorage: Fn(DirectoryPath) -> SrcPathStorage,
    SrcPathStorage: ProjectRead,
    CreateRemoteSrcStorage:
        Fn(&Iri<String>, Sha256HexDigest) -> Result<RemoteSrcStorage, UrlParseError>,
    RemoteSrcStorage: ProjectRead,
    CreateKParPathStorage: Fn(FilePath, NonZeroU64, Sha256HexDigest) -> KParPathStorage,
    KParPathStorage: ProjectRead,
    CreateRemoteKParStorage:
        Fn(&Iri<String>, NonZeroU64, Sha256HexDigest) -> Result<RemoteKParStorage, UrlParseError>,
    RemoteKParStorage: ProjectRead,
    CreateIndexKParStorage:
        Fn(&Iri<String>, NonZeroU64, Sha256HexDigest) -> Result<IndexKParStorage, UrlParseError>,
    IndexKParStorage: ProjectRead,
    CreateRemoteGitStorage: Fn(&Iri<String>) -> Result<RemoteGitStorage, GitError>,
    RemoteGitStorage: ProjectRead,
{
    let syncing = "Syncing";
    let header = crate::style::get_style_config().header;
    log::info!("{header}{syncing:>12}{header:#} env");

    let synced = |project: &Project| {
        project.identifiers.first().map(|iri| SyncedProject {
            iri: iri.clone(),
            version: project.version.clone(),
        })
    };

    // Do `continue 'main_loop` if it becomes clear that no env changes will be made
    // for the current iteration `project`
    let mut updated = false;
    'main_loop: for project in &lockfile.projects {
        // TODO: We need a proper way to treat multiple IRIs here
        let main_uri = project.identifiers.first();

        // TODO: maybe canonicalize on lock read, or don't canonicalize at all?
        for id in &project.identifiers {
            let excluded_versions = provided_usages.get(id.as_str());

            if let Some(versions) = excluded_versions {
                let mut provided_versions = vec![];

                for project_version in versions {
                    // Provided projects must have complete metadata
                    let version = project_version
                        .get_project()
                        .unwrap()
                        .unwrap()
                        .semantic_version();
                    if project.version == version {
                        log::debug!("`{id}` is marked as provided, skipping installation");
                        continue 'main_loop;
                    }

                    provided_versions.push(version.to_string());
                }

                return Err(SyncError::InvalidProvidedVersion {
                    iri: id.as_str().into(),
                    version: project.version.clone(),
                    provided_versions,
                });
            }
        }

        if project.sources.is_empty() {
            if project
                .identifiers
                .iter()
                .any(|iri| crate::model::is_omg_stdlib_iri(iri.as_str()))
            {
                return Err(SyncError::UnknownStdLib {
                    name: project.name.as_str().to_owned(),
                    version: project.version.clone(),
                });
            }
            return Err(SyncError::MissingSource(
                project.identifiers.as_slice().into(),
            ));
        }

        for iri in &project.identifiers {
            // TODO: move functionality to check if any of a set of IRIs is installed to env trait
            for source in &project.sources {
                if let Some(checksum) = source.to_checksum()
                    && env
                        .has_version_verified(iri, &project.version, &checksum)
                        .map_err(SyncError::EnvRead)?
                        == ProjectChecksumResult::Match
                {
                    log::debug!("`{iri}` found in .sysand");
                    outcome.kept.extend(synced(project));
                    continue 'main_loop;
                }
            }
        }

        // TODO: does it make sense to install the same project from all the sources?
        for source in &project.sources {
            match source {
                Source::Editable { editable } => {
                    // Nothing to install, but the project at the path must
                    // still be the one the lockfile records.
                    if let Some(editable_storage) = editable_storage.as_ref() {
                        let storage = editable_storage(editable.clone())
                            .map_err(|e| SyncError::ProjectRead(format_err(e)))?;
                        let label = main_uri.map_or(project.name.as_str(), |iri| iri.as_str());
                        check_against_lock(
                            label,
                            project,
                            ("editable", editable.as_str()),
                            &storage,
                            true,
                        )?;
                    }
                    log::debug!("skipping installation of editable project from `{editable}`");
                    outcome.kept.extend(synced(project));
                    continue 'main_loop;
                }
                Source::LocalSrc { src_path, checksum } => {
                    let uri = main_uri
                        .ok_or_else(|| SyncError::MissingIriSrcPath(src_path.as_str().into()))?;
                    let src_path_storage = src_path_storage
                        .as_ref()
                        .ok_or_else(|| SyncError::MissingSrcPathStorage(uri.as_str().into()))?;
                    let storage = src_path_storage(src_path.clone());
                    log::debug!("trying to install `{uri}` from src_path `{src_path}`");
                    let definition = check_against_lock(
                        uri,
                        project,
                        ("src_path", src_path.as_str()),
                        &storage,
                        true,
                    )?;
                    try_install(
                        uri,
                        &project.version,
                        // TODO: avoid clone
                        &ProjectChecksum::Project(checksum.to_owned()),
                        storage,
                        definition,
                        env,
                    )?;
                }
                Source::RemoteSrc {
                    remote_src,
                    checksum,
                } => {
                    let uri = main_uri.as_ref().ok_or_else(|| {
                        SyncError::MissingIriRemoteSrc(remote_src.as_str().into())
                    })?;
                    let remote_src_storage = remote_src_storage
                        .as_ref()
                        .ok_or_else(|| SyncError::MissingRemoteSrcStorage(uri.as_str().into()))?;
                    let storage =
                        remote_src_storage(remote_src, checksum.clone()).map_err(|e| {
                            SyncError::InvalidRemoteSource(remote_src.as_str().into(), e)
                        })?;
                    log::debug!("trying to install `{uri}` from remote_src: {remote_src}");
                    let definition = check_against_lock(
                        uri,
                        project,
                        ("remote_src", remote_src.as_str()),
                        &storage,
                        true,
                    )?;
                    try_install(
                        uri,
                        &project.version,
                        &ProjectChecksum::Project(checksum.to_owned()),
                        storage,
                        definition,
                        env,
                    )?;
                }
                Source::LocalKpar {
                    kpar_path,
                    kpar_size,
                    kpar_digest,
                } => {
                    let uri = main_uri.ok_or_else(|| {
                        SyncError::MissingIriLocalKparPath(kpar_path.as_str().into())
                    })?;
                    let kpar_path_storage = kpar_path_storage.as_ref().ok_or_else(|| {
                        SyncError::MissingLocalKparStorage(kpar_path.as_str().into())
                    })?;
                    let storage =
                        kpar_path_storage(kpar_path.clone(), *kpar_size, kpar_digest.to_owned());
                    log::debug!("trying to install `{uri}` from kpar_path: {kpar_path}");
                    let definition = check_against_lock(
                        uri,
                        project,
                        ("kpar_path", kpar_path.as_str()),
                        &storage,
                        true,
                    )?;
                    try_install(
                        uri,
                        &project.version,
                        &ProjectChecksum::Kpar(kpar_digest.to_owned()),
                        storage,
                        definition,
                        env,
                    )?;
                }
                Source::RemoteKpar {
                    remote_kpar,
                    kpar_size,
                    kpar_digest,
                } => {
                    let uri = main_uri.ok_or_else(|| {
                        SyncError::MissingIriRemoteKparPath(remote_kpar.as_str().into())
                    })?;
                    let remote_kpar_storage = remote_kpar_storage.as_ref().ok_or_else(|| {
                        SyncError::MissingRemoteKparStorage(remote_kpar.as_str().into())
                    })?;
                    let storage =
                        remote_kpar_storage(remote_kpar, *kpar_size, kpar_digest.to_owned())
                            .map_err(|e| {
                                SyncError::InvalidRemoteSource(remote_kpar.as_str().into(), e)
                            })?;
                    log::debug!("trying to install `{uri}` from remote_kpar: {remote_kpar}");
                    let definition = check_against_lock(
                        uri,
                        project,
                        ("remote_kpar", remote_kpar.as_str()),
                        &storage,
                        true,
                    )?;
                    try_install(
                        uri,
                        &project.version,
                        &ProjectChecksum::Kpar(kpar_digest.to_owned()),
                        storage,
                        definition,
                        env,
                    )?;
                }
                Source::IndexKpar {
                    index_kpar,
                    kpar_size,
                    kpar_digest,
                } => {
                    let uri = main_uri.ok_or_else(|| {
                        SyncError::MissingIriIndexKparUrl(index_kpar.as_str().into())
                    })?;
                    let index_kpar_storage = index_kpar_storage
                        .as_ref()
                        .ok_or_else(|| SyncError::MissingIndexKparStorage(uri.as_str().into()))?;
                    let storage = index_kpar_storage(index_kpar, *kpar_size, kpar_digest.clone())
                        .map_err(|e| {
                        SyncError::InvalidRemoteSource(index_kpar.as_str().into(), e)
                    })?;
                    log::debug!("trying to install `{uri}` from index_kpar: {index_kpar}");
                    let definition = check_against_lock(
                        uri,
                        project,
                        ("index_kpar", index_kpar.as_str()),
                        &storage,
                        true,
                    )?;
                    try_install(
                        uri,
                        &project.version,
                        &ProjectChecksum::Kpar(kpar_digest.to_owned()),
                        storage,
                        definition,
                        env,
                    )?;
                }
                // TODO: git is for now assumed to be editable; in particular we should probably set
                // editable=true in lockfile/env.toml or some other indicator that the project is expected to change and no
                // integrity checking will be done
                // To avoid having remote URLs for editable projects in env.toml, for now on sync unconditionally
                // install the project
                Source::RemoteGit { remote_git } => {
                    let uri = main_uri.ok_or_else(|| {
                        SyncError::MissingIriRemoteGitUrl(remote_git.as_str().into())
                    })?;
                    let remote_git_storage = remote_git_storage.as_ref().ok_or_else(|| {
                        SyncError::MissingRemoteGitStorage(remote_git.as_str().into())
                    })?;
                    let storage = remote_git_storage(remote_git)
                        .map_err(|e| SyncError::GitDownload(remote_git.as_str().into(), e))?;
                    log::debug!("trying to install `{uri}` from remote_git: {remote_git}");
                    // Not the version: the lockfile does not pin a commit, so
                    // the version at the URL may have changed since locking
                    let definition = check_against_lock(
                        uri,
                        project,
                        ("remote_git", remote_git.as_str()),
                        &storage,
                        false,
                    )?;
                    do_env_install_project(
                        uri,
                        &project.version,
                        &storage,
                        definition,
                        None,
                        env,
                        true,
                        true,
                    )
                    .map_err(|e| SyncError::InstallFail {
                        id: uri.to_owned(),
                        cause: format_err(e),
                    })?;
                }
            }
        }
        outcome.installed.extend(synced(project));
        updated = true;
    }

    // Remove projects/versions that are not in lockfile

    if !no_prune {
        log::debug!("pruning unneeded projects from env");
        let mut lock_projects: HashMap<&str, Vec<&Version>> = HashMap::new();
        for p in &lockfile.projects {
            // Editable projects (which are the only ones that might not have identifiers)
            // are handled in `LocalDirectoryEnvironment::merge_lock()`
            if let Some(id) = p.identifiers.first() {
                match lock_projects.entry(id.as_str()) {
                    Entry::Occupied(mut ent) => {
                        ent.get_mut().push(&p.version);
                    }
                    Entry::Vacant(ent) => {
                        ent.insert(vec![&p.version]);
                    }
                }
            }
        }
        for p_id in env.uris().map_err(SyncError::EnvRead)? {
            let p_id = p_id.map_err(SyncError::EnvRead)?;
            // TODO: more efficient interface to get uri+version+checksum
            // Only copies the env installed are pruned; an entry that points
            // at a project used in place is rebuilt from the lockfile.
            let mut installed = Vec::new();
            for v in env.versions(&p_id).map_err(SyncError::EnvRead)? {
                let v = v.map_err(SyncError::EnvRead)?;
                if env.is_installed(&p_id, &v).map_err(SyncError::EnvWrite)? {
                    installed.push(v);
                }
            }
            if let Some(versions) = lock_projects.get(&p_id.as_str()) {
                // TODO: make sure checksums match; current env trait does not expose them
                let versions_to_remove: Vec<Version> = installed
                    .into_iter()
                    .filter(|v| !versions.contains(&v))
                    .collect();
                for v in versions_to_remove {
                    log::debug!(
                        "deleting project `{p_id}` version {v} from env: not present in lock"
                    );
                    env.del_project_version(&p_id, &v)
                        .map_err(SyncError::EnvWrite)?;
                    outcome.pruned.push(SyncedProject {
                        iri: p_id.clone(),
                        version: v,
                    });
                    updated = true;
                }
            } else if !installed.is_empty() {
                log::debug!("deleting project `{p_id}` from env: not present in lock");
                for version in installed {
                    env.del_project_version(&p_id, &version)
                        .map_err(SyncError::EnvWrite)?;
                    outcome.pruned.push(SyncedProject {
                        iri: p_id.clone(),
                        version,
                    });
                }
                updated = true;
            }
        }
    }

    if !updated {
        log::info!("{:>12} nothing to do: env is already up to date", ' ');
    }
    Ok(())
}

/// Check that `storage`, from `source` (its kind and location), is the
/// project `project` records in the lockfile: the same publisher, name and,
/// with `check_version`, version. The checksum, where a source has one, is
/// checked when installing. Returns the manifest read from `storage`.
fn check_against_lock<U: ErrorBound, G: ErrorBound, E: WriteEnvironment>(
    id: &str,
    project: &Project,
    (source_kind, source_location): (&'static str, &str),
    storage: &impl ProjectRead,
    check_version: bool,
) -> Result<ProjectDefinition, SyncError<U, G, E>> {
    let definition = storage
        .get_project()
        .map_err(|e| SyncError::ProjectRead(format_err(e)))?
        .ok_or_else(|| {
            SyncError::ProjectRead(format!(
                "project `{id}` from {source_kind} `{source_location}` has no project information"
            ))
        })?;
    let mismatch = |field, expected: &str, actual: &str| {
        SyncError::ProjectMismatch(Box::new(ProjectMismatchError {
            id: id.to_owned(),
            source_kind,
            source_location: source_location.to_owned(),
            field,
            expected: expected.to_owned(),
            actual: actual.to_owned(),
        }))
    };
    let locked_publisher = project.publisher.as_ref().map(ProjectPublisher::as_str);
    if definition.publisher() != locked_publisher {
        return Err(mismatch(
            "publisher",
            locked_publisher.unwrap_or("<none>"),
            definition.publisher().unwrap_or("<none>"),
        ));
    }
    if definition.name() != project.name.as_str() {
        return Err(mismatch("name", project.name.as_str(), definition.name()));
    }
    let version = definition.semantic_version();
    if check_version && version != project.version {
        return Err(mismatch(
            "version",
            &project.version.to_string(),
            &version.to_string(),
        ));
    }
    Ok(definition)
}

fn try_install<E: WriteEnvironment, P: ProjectRead, U: ErrorBound, G: ErrorBound, S: AsRef<str>>(
    id: S,
    version: &Version,
    expected_checksum: &ProjectChecksum,
    storage: P,
    definition: ProjectDefinition,
    env: &mut E,
) -> Result<(), SyncError<U, G, E>> {
    let id = id.as_ref();
    let actual_checksum = storage
        .checksum_canonical_variant()
        .map_err(|e| SyncError::ProjectRead(format_err(e)))?;
    if expected_checksum == &actual_checksum {
        // TODO: Need to decide how to handle existing installations and possible flags to modify behavior
        do_env_install_project(
            id,
            version,
            &storage,
            definition,
            Some(actual_checksum),
            env,
            true,
            true,
        )
        .map_err(|e| SyncError::InstallFail {
            id: id.to_owned(),
            cause: format_err(e),
        })?;
    } else {
        return Err(SyncError::BadChecksum {
            id: id.to_owned(),
            expected: expected_checksum.to_owned(),
            actual: actual_checksum,
        });
    }
    Ok(())
}

#[cfg(test)]
#[path = "./sync_tests.rs"]
mod tests;
