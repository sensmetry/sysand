// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

//! `sync --verify`: check the environment against the lockfile by
//! reading what is on disk, not what `env.toml` says about it, and
//! check the lockfile against the manifests.
//!
//! `do_sync` trusts `env.toml`: a lockfile entry whose recorded checksum
//! matches is `kept` without a file under `lib/` being opened. This
//! module re-hashes: the canonical project digest from the manifests on
//! disk against the lockfile's, and every file `.meta.json`'s `checksum`
//! names against its recorded value (which is what a KPAR's archive
//! digest transitively covers, and for the Syside shape is every file
//! but the two manifests). It also lists what `lib/` holds that
//! `env.toml` does not record, and what the manifests use that the
//! lockfile does not lock the same way.
//!
//! Verification changes nothing. Repair is left to the caller: remove what
//! mismatches, sync, verify again.

use std::collections::{HashMap, hash_map::Entry};

use camino::Utf8PathBuf;
use semver::{Version, VersionReq};
use thiserror::Error;
use typed_path::Utf8UnixPathBuf;

use crate::{
    commands::sync::{Mismatch, MismatchKind, StaleKind, StaleUsage, SyncOutcome, SyncedProject},
    context::ProjectContext,
    env::{
        ProjectChecksumResult, ReadEnvironment as _, WriteEnvironment as _,
        local_directory::{LocalDirectoryEnvironment, LocalReadError},
    },
    lock::{Lock, Project, Source},
    model::{KerMlChecksumAlg, ProjectPublisher, project_hash_hex},
    project::{
        ProjectChecksum, ProjectDefinition, ProjectRead as _, hash_reader,
        local_src::{LocalSrcError, LocalSrcProject},
        utils::{FsIoError, Identifier, wrapfs},
    },
    utils::{ProvidedProjects, lowercase_hex},
    workspace::model_toml::LoadError,
};

/// One manifest's usages, as the lockfile should reflect them.
#[derive(Debug, Clone)]
pub struct ManifestUsages {
    /// The manifest, for messages (`model.toml` or `.project.json`).
    pub manifest: Utf8PathBuf,
    pub publisher: Option<String>,
    pub name: String,
    pub usages: Vec<ManifestUsage>,
}

#[derive(Debug, Clone)]
pub struct ManifestUsage {
    /// The identifier the lockfile records for this usage.
    pub identifier: Identifier,
    pub constraint: Option<VersionReq>,
}

impl ManifestUsages {
    /// The manifests a command's context covers: every member of the
    /// workspace when there is one, else the current project. Nothing
    /// outside a project.
    pub fn for_context(ctx: &ProjectContext) -> Result<Vec<Self>, VerifyError> {
        if let Some(workspace) = ctx.workspace() {
            return Ok(workspace
                .members()
                .iter()
                .map(|member| {
                    Self::of_definition(
                        &ProjectDefinition::Toml(Box::new(member.project.clone())),
                        member.dir.join(crate::manifest::MODEL_TOML_FILE),
                    )
                })
                .collect());
        }
        let Some(project) = ctx.current_project() else {
            return Ok(Vec::new());
        };
        Self::of_read(project, ctx.current_definition().cloned()).map(|usages| vec![usages])
    }

    /// Read a project's manifest.
    pub fn read(project: &LocalSrcProject) -> Result<Self, VerifyError> {
        Self::of_read(
            project,
            project.get_project().map_err(VerifyError::Manifest)?,
        )
    }

    /// The usages of `project`, whose manifest read as `definition`.
    fn of_read(
        project: &LocalSrcProject,
        definition: Option<ProjectDefinition>,
    ) -> Result<Self, VerifyError> {
        let Some(definition) = definition else {
            return Err(VerifyError::Manifest(LocalSrcError::MissingInfoMeta {
                missing: "its manifest",
            }));
        };
        let manifest = match definition {
            ProjectDefinition::Toml(_) => {
                project.root_path().join(crate::manifest::MODEL_TOML_FILE)
            }
            ProjectDefinition::Json(_) => project.info_path(),
        };
        Ok(Self::of_definition(&definition, manifest))
    }

    /// The usages of an already-read manifest; `manifest` is its path.
    fn of_definition(definition: &ProjectDefinition, manifest: Utf8PathBuf) -> Self {
        let usages = definition
            .validated_usages()
            .iter()
            .map(|usage| ManifestUsage {
                identifier: Identifier::from(usage),
                constraint: usage.version_constraint().cloned(),
            })
            .collect();
        Self {
            manifest,
            publisher: definition.publisher().map(ToOwned::to_owned),
            name: definition.name().to_owned(),
            usages,
        }
    }
}

#[derive(Error, Debug)]
pub enum VerifyError {
    #[error(transparent)]
    EnvRead(#[from] LocalReadError),
    #[error(transparent)]
    Io(#[from] Box<FsIoError>),
    #[error(transparent)]
    Workspace(#[from] LoadError),
    #[error("reading a manifest")]
    Manifest(#[source] LocalSrcError),
}

/// Check `env` against `lock` and `lock` against `manifests`. `env` is
/// `None` when there is no environment at all (`.sysand` removed):
/// every locked project is then `NotRecorded`. Reads only.
pub fn do_verify(
    lock: &Lock,
    env: Option<&LocalDirectoryEnvironment>,
    manifests: &[ManifestUsages],
    provided: &ProvidedProjects,
) -> Result<SyncOutcome, VerifyError> {
    let verifying = "Verifying";
    let header = crate::style::get_style_config().header;
    log::info!("{header}{verifying:>12}{header:#} env");

    let mut report = SyncOutcome::default();

    'projects: for project in &lock.projects {
        let Some(iri) = project.identifiers.first() else {
            continue;
        };
        // Provided projects (the standard libraries among them) are not installed.
        for id in &project.identifiers {
            if provided.contains_key(&Identifier::from_iri_unchecked_str(id)) {
                continue 'projects;
            }
        }
        if project
            .sources
            .iter()
            .any(|source| matches!(source, Source::Editable { editable: _ }))
        {
            continue;
        }
        // The first source with a checksum is the expectation; a git-only
        // entry has nothing to verify against.
        let Some(expected) = project.sources.iter().find_map(Source::to_checksum) else {
            continue;
        };
        let synced = SyncedProject {
            iri: iri.clone(),
            version: project.version.clone(),
        };
        let mismatch = |kind| Mismatch {
            iri: iri.clone(),
            version: project.version.clone(),
            kind,
        };
        let Some(env) = env else {
            report.mismatched.push(mismatch(MismatchKind::NotRecorded));
            continue;
        };
        match env.has_version_verified(iri, &project.version, &expected)? {
            ProjectChecksumResult::VersionNotFound => {
                report.mismatched.push(mismatch(MismatchKind::NotRecorded));
                continue;
            }
            ProjectChecksumResult::Match => {}
            ProjectChecksumResult::ChecksumNotPresent
            | ProjectChecksumResult::DifferentChecksumKinds
            | ProjectChecksumResult::Mismatch => {
                report
                    .mismatched
                    .push(mismatch(MismatchKind::Checksum { file: None }));
                continue;
            }
        }
        let installed = env.get_project(iri, &project.version)?;
        match verify_installed(&installed, &expected) {
            Ok(None) => report.verified.push(synced),
            Ok(Some(kind)) => report.mismatched.push(mismatch(kind)),
            Err(error) => {
                log::debug!(
                    "`{iri}` {}: reading the installation failed: {error}",
                    project.version
                );
                report
                    .mismatched
                    .push(mismatch(MismatchKind::MissingFromDisk));
            }
        }
    }

    if let Some(env) = env {
        report.unrecorded = env.unrecorded_paths()?;
    }

    if !manifests.is_empty() {
        let index = LockIndex::new(lock);
        for manifest in manifests {
            verify_manifest(&index, manifest, provided, &mut report.stale);
        }
    }

    Ok(report)
}

/// Read one installation back from disk. `None` means it matches.
fn verify_installed(
    installed: &LocalSrcProject,
    expected: &ProjectChecksum,
) -> Result<Option<MismatchKind>, LocalSrcError> {
    if !wrapfs::is_dir(installed.root_path())? {
        return Ok(Some(MismatchKind::MissingFromDisk));
    }
    let (info, meta) = match installed.get_project()? {
        None => return Ok(Some(MismatchKind::MissingFromDisk)),
        Some(ProjectDefinition::Toml(_)) => {
            return Err(LocalSrcError::Format {
                dir: installed.root_path().to_owned(),
                problem: crate::project::FormatError::TomlHasNoChecksum,
            });
        }
        Some(ProjectDefinition::Json(json)) => json.into_documents(),
    };
    // Every file the manifest checksums, hashed from disk. Checked first,
    // so that a changed file is named in the report. A project without a
    // `checksum` map has nothing here, and only its manifests are verified.
    if meta.checksum.is_none() {
        log::debug!(
            "`{}` has no `checksum` map; only its manifests are verified",
            installed.root_path()
        );
    }
    for (path, checksum) in meta.checksum.iter().flat_map(|map| map.iter()) {
        // Only sha256 entries can be compared; another algorithm's value
        // is folded into the canonical digest below instead.
        // ast-grep-ignore: dot-ok
        if KerMlChecksumAlg::try_from(checksum.algorithm.clone()).ok()
            != Some(KerMlChecksumAlg::Sha256)
        {
            continue;
        }
        let differs = |path: &str| {
            Some(MismatchKind::Checksum {
                file: Some(Utf8UnixPathBuf::from(path)),
            })
        };
        // a file that cannot be read is reported as differing
        // ast-grep-ignore: if-let-ok
        let Ok(mut source) = installed.read_source(path) else {
            return Ok(differs(path));
        };
        // a file that cannot be hashed is reported as differing
        // ast-grep-ignore: if-let-ok
        let Ok(hash) = hash_reader(&mut source) else {
            return Ok(differs(path));
        };
        if !lowercase_hex(hash).eq_ignore_ascii_case(&checksum.value) {
            return Ok(differs(path));
        }
    }
    // The canonical project digest, for a source-installed entry. An
    // archive-installed entry's lockfile digest is the archive's, which
    // the extracted files cannot reproduce: its manifests are covered by
    // the recorded `kpar_cksum` only, so a manifest edited in place under
    // `lib/` is not detected there.
    if let ProjectChecksum::Project(expected_hex) = expected {
        let raw = project_hash_hex(&info, &meta);
        let canonical = match installed.checksum_canonical_hex() {
            Ok(Some(hex)) => hex,
            Ok(None) => return Ok(Some(MismatchKind::MissingFromDisk)),
            Err(crate::project::CanonicalizationError::ProjectRead(error)) => return Err(error),
            Err(crate::project::CanonicalizationError::FileRead(path, _)) => {
                return Ok(Some(MismatchKind::Checksum {
                    file: Some(Utf8UnixPathBuf::from(path.as_ref())),
                }));
            }
        };
        if canonical != *expected_hex && raw != *expected_hex {
            return Ok(Some(MismatchKind::Checksum { file: None }));
        }
    }
    Ok(None)
}

/// The lockfile's projects by `(publisher, name)` and by identifier. The
/// first project wins on a repeated key.
struct LockIndex<'a> {
    by_name: HashMap<(Option<&'a str>, &'a str), &'a Project>,
    by_identifier: HashMap<&'a str, &'a Project>,
}

impl<'a> LockIndex<'a> {
    fn new(lock: &'a Lock) -> Self {
        let mut by_name = HashMap::new();
        let mut by_identifier = HashMap::new();
        for project in &lock.projects {
            by_name
                .entry((
                    project.publisher.as_ref().map(ProjectPublisher::as_str),
                    project.name.as_str(),
                ))
                .or_insert(project);
            for id in &project.identifiers {
                if let Entry::Vacant(slot) = by_identifier.entry(id.as_str()) {
                    slot.insert(project);
                }
            }
        }
        Self {
            by_name,
            by_identifier,
        }
    }
}

/// The lockfile against one manifest.
fn verify_manifest(
    lock: &LockIndex<'_>,
    manifest: &ManifestUsages,
    provided: &ProvidedProjects,
    stale: &mut Vec<StaleUsage>,
) {
    let entry = lock
        .by_name
        .get(&(manifest.publisher.as_deref(), manifest.name.as_str()))
        .copied();
    let Some(entry) = entry else {
        stale.push(StaleUsage {
            manifest: manifest.manifest.clone(),
            usage: manifest.name.clone(),
            kind: StaleKind::ManifestMissing,
        });
        return;
    };
    let stale_usage = |usage: &str, kind| StaleUsage {
        manifest: manifest.manifest.clone(),
        usage: usage.to_owned(),
        kind,
    };
    for usage in &manifest.usages {
        let identifier = usage.identifier.as_str();
        if !entry.usages.iter().any(|u| u.inner() == identifier) {
            stale.push(stale_usage(identifier, StaleKind::Added));
            continue;
        }
        let Some(constraint) = &usage.constraint else {
            continue;
        };
        // The locked dependency: the project the usage names. A provided
        // project (a standard library) is not in the lockfile and has
        // nothing to compare.
        let locked = lock.by_identifier.get(identifier).copied();
        let Some(locked) = locked else {
            if !provided.contains_key(&usage.identifier) {
                stale.push(stale_usage(identifier, StaleKind::Added));
            }
            continue;
        };
        // `Lock::validate` refuses a project whose version is not semver.
        let version = Version::parse(&locked.version).expect("a validated lock holds semver");
        if !constraint.matches(&version) {
            stale.push(stale_usage(
                identifier,
                StaleKind::Constraint {
                    constraint: constraint.to_string(),
                    locked: locked.version.clone(),
                },
            ));
        }
    }
    for recorded in &entry.usages {
        if !manifest
            .usages
            .iter()
            .any(|u| u.identifier.as_str() == recorded.inner())
        {
            stale.push(stale_usage(recorded.inner(), StaleKind::Removed));
        }
    }
}

#[cfg(test)]
#[path = "./verify_tests.rs"]
mod tests;
