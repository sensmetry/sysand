// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

#[cfg(feature = "filesystem")]
use std::sync::Arc;

#[cfg(feature = "filesystem")]
use camino::{Utf8Path, Utf8PathBuf};
#[cfg(feature = "filesystem")]
use thiserror::Error;

use crate::cancel::CancellationToken;
#[cfg(feature = "filesystem")]
use crate::{
    env::local_directory::LocalDirectoryEnvironment,
    manifest::{
        MODEL_TOML_FILE,
        edit::{self, DocumentMut, TomlEdit},
    },
    paths::{
        CheckedUnixPath, DirectoryPath, EditablePath, LockfilePathError, PathRules, relativize_path,
    },
    project::{
        JsonDocuments, JsonEdit, ManifestDocuments, ManifestSnapshot, ProjectDefinition,
        ProjectMut as _,
        local_src::{LocalSrcError, LocalSrcProject},
        utils::{FsIoError, ProjectDeserializationError, wrapfs},
    },
    workspace::model_toml::{DiscoverError, LoadError, Workspace},
    workspace_lock::WorkspaceLock,
};

/// A snapshot of the project and the workspace a command runs in, read in
/// full when the context is built.
///
/// The files are not read again: the writes a command makes to the
/// current project go through [`ProjectContext::edit_project`] and
/// [`ProjectContext::edit_manifest`], which bring the snapshot up to date.
#[derive(Debug, Default)]
pub struct ProjectContext {
    /// Current project if found
    #[cfg(feature = "filesystem")]
    current_project: Option<LocalSrcProject>,
    /// The manifest of `current_project` and the document it was read
    /// from, as of the last read or write. `Some` whenever there is a
    /// current project that has a manifest.
    #[cfg(feature = "filesystem")]
    current: Option<ManifestSnapshot>,
    /// Path to current directory
    #[cfg(feature = "filesystem")]
    pub current_directory: Utf8PathBuf,
    /// Where `sysand.toml` is read and written, and what a relative
    /// override path is relative to.
    ///
    /// In a workspace this is the workspace root, and outside one it is the
    /// project root, or the current directory when there is no project.
    #[cfg(feature = "filesystem")]
    pub config_root: Utf8PathBuf,
    /// The workspace the command is running in, with every member loaded.
    ///
    /// There is no fallback to the project: this is `None` outside a
    /// workspace. A solved local dependency's `src_path` is relativized
    /// against its root in the workspace lockfile.
    #[cfg(feature = "filesystem")]
    workspace: Option<Workspace>,
    /// Metadata of the current workspace/project `.sysand`. `Some` if
    /// the workspace root or `current_project` is known and the
    /// environment metadata file exists.
    #[cfg(feature = "filesystem")]
    pub env: Option<LocalDirectoryEnvironment>,
    /// The advisory lock the command holds on the workspace, acquired
    /// once at command top and handed to every environment the command
    /// writes; `None` for readers.
    #[cfg(feature = "filesystem")]
    pub workspace_lock: Option<Arc<WorkspaceLock>>,
    /// The command's cancellation token, observed at every bridge the
    /// command's resolvers and storages cross and by the solver between
    /// candidates. Never cancelled by default.
    pub cancellation: CancellationToken,
}

/// The current project's manifest as it was, to put back with
/// [`ProjectContext::restore_manifest`].
#[cfg(feature = "filesystem")]
#[derive(Debug, Clone)]
pub struct ManifestBackup(Box<ManifestSnapshot>);

/// Why the manifest could not be backed up or put back.
#[cfg(feature = "filesystem")]
#[derive(Debug, Error)]
pub enum BackupError {
    #[error("there is no current project")]
    NoProject,
    #[error("the current project has no manifest")]
    NoManifest,
    #[error(transparent)]
    Io(#[from] Box<FsIoError>),
    #[error(transparent)]
    Write(#[from] LocalSrcError),
    /// The workspace would not hold together with the backed-up manifest.
    #[error(transparent)]
    Workspace(#[from] Box<LoadError>),
    /// The backup is of a manifest in the other format.
    #[error("the manifest is not in the format the backup was taken in")]
    FormatChanged,
}

/// Why a member could not be added to the workspace.
#[cfg(feature = "filesystem")]
#[derive(Debug, Error)]
pub enum AddMemberError<E> {
    #[error("there is no workspace to add a member to")]
    NoWorkspace,
    #[error(transparent)]
    Io(#[from] Box<FsIoError>),
    /// The workspace's `model.toml` is not one that can be edited.
    #[error(transparent)]
    Manifest(#[from] ProjectDeserializationError),
    #[error(transparent)]
    Edit(#[from] edit::EditError),
    /// The workspace would not load with the member.
    #[error(transparent)]
    Load(#[from] LoadError),
    /// Writing the member failed.
    #[error(transparent)]
    Member(E),
    /// Writing the workspace's `model.toml` failed; the member was removed.
    #[error(transparent)]
    Root(Box<FsIoError>),
    /// Writing the workspace's `model.toml` failed, and so did removing the
    /// member, which is left on disk without a `members` entry.
    #[error("the new member `{member}` is left on disk, unlisted in `members`: {removal}")]
    LeftBehind {
        member: String,
        #[source]
        write: Box<FsIoError>,
        removal: Box<FsIoError>,
    },
}

/// A change to the current project's manifest, in the form each of the two
/// manifest formats takes it.
///
/// The edit runs on the manifest as of the context's snapshot, and
/// [`ProjectContext::edit`] writes the result only when it validates.
#[cfg(feature = "filesystem")]
pub trait ManifestEdit {
    type Output;
    type Error;

    /// Edit the `model.toml`.
    fn toml(self, edit: &mut TomlEdit<'_>) -> Result<Self::Output, Self::Error>;

    /// The json documents [`ManifestEdit::json`] changes, which are the
    /// ones written.
    fn json_documents(&self) -> JsonDocuments;

    /// Edit the json documents of `project`.
    fn json(
        self,
        project: &LocalSrcProject,
        definition: &mut JsonEdit,
    ) -> Result<Self::Output, Self::Error>;
}

/// Why a write to the current project's manifest failed.
#[cfg(feature = "filesystem")]
#[derive(Debug, Error)]
pub enum EditError<E> {
    #[error("there is no current project")]
    NoProject,
    #[error("the current project has no manifest")]
    NoManifest,
    /// The edit itself failed.
    #[error(transparent)]
    Edit(E),
    #[error(transparent)]
    Io(Box<FsIoError>),
}

/// The failures of [`ProjectContext::edit_manifest`] that are about the
/// manifest document.
#[cfg(feature = "filesystem")]
#[derive(Debug, Error)]
pub enum ManifestStep<E> {
    #[error(transparent)]
    Edit(E),
    /// The edited manifest does not resolve, so it is not written.
    #[error(transparent)]
    Invalid(ProjectDeserializationError),
    /// The workspace would not hold together with the edited manifest, so
    /// it is not written.
    #[error(transparent)]
    Workspace(Box<LoadError>),
    #[error(transparent)]
    Write(#[from] LocalSrcError),
}

#[cfg(feature = "filesystem")]
impl ProjectContext {
    /// A context holding the given snapshot; every other field starts at
    /// its default.
    ///
    /// `current` is the manifest of `current_project`, and `workspace` has the current project among its members when it is
    /// one.
    pub fn new(
        workspace: Option<Workspace>,
        current_project: Option<LocalSrcProject>,
        current: Option<ManifestSnapshot>,
    ) -> Self {
        Self {
            current_project,
            current,
            workspace,
            ..Self::default()
        }
    }

    /// The current project, if there is one.
    pub fn current_project(&self) -> Option<&LocalSrcProject> {
        self.current_project.as_ref()
    }

    /// The manifest of the current project, as of the last read or write.
    pub fn current_definition(&self) -> Option<&ProjectDefinition> {
        self.current.as_ref().map(ManifestSnapshot::definition)
    }

    /// The workspace the command runs in, with every member loaded.
    pub fn workspace(&self) -> Option<&Workspace> {
        self.workspace.as_ref()
    }

    /// [`crate::workspace::project_at_path`], where a member of the loaded
    /// workspace is that member as loaded. Any other path is placed by a
    /// walk, as it may belong to another workspace.
    pub fn project_at_path(
        &self,
        path: impl Into<Utf8PathBuf>,
        nominal_path: Option<EditablePath>,
    ) -> Result<LocalSrcProject, DiscoverError> {
        let path = path.into();
        if let Some(workspace) = &self.workspace
            && let Some(member) = workspace.member_at(&path)?
        {
            return Ok(LocalSrcProject::new_member(
                path,
                nominal_path,
                member.project.clone(),
            ));
        }
        crate::workspace::project_at_path(path, nominal_path)
    }

    pub fn project_root(&self) -> Option<Utf8PathBuf> {
        self.current_project
            .as_ref()
            .map(|p| p.root_path().to_owned())
    }

    /// The root of the workspace the command runs in, if it is running in
    /// one.
    pub fn model_workspace_root(&self) -> Option<&Utf8Path> {
        self.workspace.as_ref().map(Workspace::root)
    }

    /// The root a `src_path` in this command's lockfile is relative to.
    ///
    /// The `model.toml` workspace root first, since its lockfile lives
    /// there; otherwise the project root.
    pub fn sources_root(&self) -> Option<Utf8PathBuf> {
        self.model_workspace_root()
            .map(Utf8Path::to_owned)
            .or_else(|| self.project_root())
    }

    /// The path a local project at `path` is written under in this
    /// command's lockfile: `nominal` when given, else `path` relative to
    /// [`Self::sources_root`].
    ///
    /// # Panics
    ///
    /// If there is neither a `nominal` path nor a sources root.
    pub fn lockfile_path<K: PathRules>(
        &self,
        nominal: Option<&CheckedUnixPath<K>>,
        path: &Utf8Path,
    ) -> Result<CheckedUnixPath<K>, LockfilePathError> {
        if let Some(nominal) = nominal {
            return Ok(nominal.clone());
        }
        let root = self
            .sources_root()
            .expect("a local project without a nominal path has no lockfile path");
        let relative = relativize_path(path, root)?;
        Ok(CheckedUnixPath::parse(relative.into_string())?)
    }

    /// Where `sysand-lock.toml` and `.sysand` live: the workspace root,
    /// else the project root, else the current directory.
    pub fn state_root(&self) -> Utf8PathBuf {
        self.sources_root()
            .unwrap_or_else(|| self.current_directory.clone())
    }

    /// The `members` of the workspace the command runs in, relative to its
    /// root; none outside one.
    pub fn workspace_members(&self) -> Vec<DirectoryPath> {
        self.workspace.as_ref().map_or_default(|workspace| {
            workspace
                .config()
                .members
                .iter()
                .map(|member| member.path.clone())
                .collect()
        })
    }

    /// The projects this command's lockfile is made for, as the lockfile
    /// names them in their `editable` sources: the workspace's `members`,
    /// or else the one project at the state root, which is `.`.
    pub fn lock_roots(&self) -> Vec<EditablePath> {
        match &self.workspace {
            Some(_) => self
                .workspace_members()
                .into_iter()
                .map(EditablePath::from)
                .collect(),
            None => vec![EditablePath::current()],
        }
    }

    /// Let `edit` change the document of the current `model.toml` project,
    /// and write it, refusing a manifest that does not resolve. A member's
    /// manifest is resolved by its workspace, and the checks that span
    /// members run before the write.
    ///
    /// The snapshot becomes the resolution of the edited document. A failed
    /// write leaves the file as it was, and so the snapshot.
    pub fn edit_manifest<T, E>(
        &mut self,
        edit: impl FnOnce(&mut DocumentMut) -> Result<T, E>,
    ) -> Result<T, EditError<ManifestStep<E>>> {
        let index = self.current_member_index().map_err(EditError::Io)?;
        let Some(project) = self.current_project.as_mut() else {
            return Err(EditError::NoProject);
        };
        let Some(ManifestDocuments::Toml(stored)) =
            self.current.as_ref().map(ManifestSnapshot::documents)
        else {
            return Err(EditError::NoManifest);
        };
        let member = self.workspace.as_ref().zip(index);
        let edited = (|| {
            let mut document = stored.clone().into_editable();
            let value = edit(&mut document).map_err(ManifestStep::Edit)?;
            let snapshot = match member {
                Some((workspace, index)) => workspace.member_snapshot(index, document),
                None => ManifestSnapshot::standalone(document),
            }
            .map_err(ManifestStep::Invalid)?;
            let workspace = member
                .map(|(workspace, index)| workspace.with_member_replaced(index, &snapshot))
                .transpose()
                .map_err(|error| ManifestStep::Workspace(Box::new(error)))?;
            project.put_manifest(&snapshot, JsonDocuments::Both, true)?;
            Ok::<_, ManifestStep<E>>((value, snapshot, workspace))
        })();
        match edited {
            Ok((value, snapshot, workspace)) => {
                if let (Some(workspace), Some((resolved, _))) = (workspace, snapshot.as_toml()) {
                    project.set_member_manifest(resolved.clone());
                    self.workspace = Some(workspace);
                }
                self.current = Some(snapshot);
                Ok(value)
            }
            Err(error) => Err(EditError::Edit(error)),
        }
    }

    /// Apply `edit` to the current project's manifest, whichever format it
    /// has, and write the result when it changed and validates as reading
    /// it would.
    ///
    /// The snapshot becomes the validated result. A failed write leaves the
    /// files as they were, and so the snapshot.
    pub fn edit<E: ManifestEdit>(
        &mut self,
        edit: E,
    ) -> Result<E::Output, EditError<ManifestStep<E::Error>>> {
        match self.current.as_ref().map(ManifestSnapshot::definition) {
            Some(ProjectDefinition::Toml(resolved)) => {
                let resolved = (**resolved).clone();
                self.edit_manifest(|document| edit.toml(&mut TomlEdit::new(document, &resolved)))
            }
            Some(ProjectDefinition::Json(_)) => {
                let documents = edit.json_documents();
                self.edit_json(documents, |project, definition| {
                    edit.json(project, definition)
                })
            }
            None if self.current_project.is_some() => Err(EditError::NoManifest),
            None => Err(EditError::NoProject),
        }
    }

    /// [`ProjectContext::edit`] for a json project.
    fn edit_json<T, E>(
        &mut self,
        documents: JsonDocuments,
        edit: impl FnOnce(&LocalSrcProject, &mut JsonEdit) -> Result<T, E>,
    ) -> Result<T, EditError<ManifestStep<E>>> {
        let Some(snapshot) = &self.current else {
            return Err(EditError::NoManifest);
        };
        let (ProjectDefinition::Json(definition), ManifestDocuments::Json(before)) =
            (snapshot.definition(), snapshot.documents())
        else {
            return Err(EditError::NoManifest);
        };
        let Some(project) = &mut self.current_project else {
            return Err(EditError::NoProject);
        };
        let mut edit_state = JsonEdit::new(definition.clone(), before.clone());
        let value = edit(project, &mut edit_state)
            .map_err(|error| EditError::Edit(ManifestStep::Edit(error)))?;
        let changed = JsonDocuments::changed(before, edit_state.maps());
        let edited = edit_state
            .finish(documents, before)
            .map_err(|error| EditError::Edit(ManifestStep::Invalid(error)))?;
        if let Some(changed) = changed {
            project
                .put_manifest(&edited, changed, true)
                .map_err(|error| EditError::Edit(ManifestStep::Write(error)))?;
        }
        self.current = Some(edited);
        Ok(value)
    }

    /// Add a member to the workspace: `relative` is appended to the
    /// `members` of the root `model.toml`, and `member` is the member's
    /// `model.toml`, whose manifest `write_member` is given to write.
    ///
    /// The workspace must load with the member before anything is written.
    /// The member is written first, then the root. When the root cannot be
    /// written, `remove_member` is given what `write_member` returned and
    /// must remove what it wrote, so a failed add leaves the workspace as
    /// it was.
    pub fn add_member<W, E>(
        &mut self,
        relative: &str,
        member: &DocumentMut,
        write_member: impl FnOnce(&ManifestSnapshot) -> Result<W, E>,
        remove_member: impl FnOnce(W) -> Result<(), Box<FsIoError>>,
    ) -> Result<(), AddMemberError<E>> {
        let Some(workspace) = &self.workspace else {
            return Err(AddMemberError::NoWorkspace);
        };
        let file = workspace.root().join(MODEL_TOML_FILE);
        let mut document = workspace.document().clone().into_editable();
        edit::push_member(&mut document, relative)?;
        let (with_member, member_manifest) = workspace.with_member_added(document, member)?;
        let written = write_member(&member_manifest).map_err(AddMemberError::Member)?;
        if let Err(write) = wrapfs::write_atomic(&file, with_member.document().text()) {
            return Err(match remove_member(written) {
                Ok(()) => AddMemberError::Root(write),
                Err(removal) => AddMemberError::LeftBehind {
                    member: relative.to_owned(),
                    write,
                    removal,
                },
            });
        }
        self.workspace = Some(with_member);
        Ok(())
    }

    /// The current project's manifest as it is, for
    /// [`ProjectContext::restore_manifest`].
    pub fn backup_manifest(&self) -> Result<ManifestBackup, BackupError> {
        if self.current_project.is_none() {
            return Err(BackupError::NoProject);
        }
        let snapshot = self.current.clone().ok_or(BackupError::NoManifest)?;
        Ok(ManifestBackup(Box::new(snapshot)))
    }

    /// Write the manifest `backup` holds back, over whatever is there.
    pub fn restore_manifest(&mut self, backup: &ManifestBackup) -> Result<(), BackupError> {
        let index = self.current_member_index()?;
        let Some(project) = self.current_project.as_mut() else {
            return Err(BackupError::NoProject);
        };
        let Some(current) = &self.current else {
            return Err(BackupError::NoManifest);
        };
        match (backup.0.documents(), current.documents()) {
            (ManifestDocuments::Toml(_), ManifestDocuments::Toml(_)) => {
                project.put_manifest(&backup.0, JsonDocuments::Both, true)?;
                if let (Some(workspace), Some(index), Some((resolved, _))) =
                    (self.workspace.as_mut(), index, backup.0.as_toml())
                {
                    project.set_member_manifest(resolved.clone());
                    workspace
                        .replace_member(index, &backup.0)
                        .map_err(Box::new)?;
                }
            }
            (ManifestDocuments::Json(_), ManifestDocuments::Json(_)) => {
                project.put_manifest(&backup.0, JsonDocuments::Both, true)?;
            }
            _ => return Err(BackupError::FormatChanged),
        }
        self.current = Some((*backup.0).clone());
        Ok(())
    }

    /// The index of the workspace member the current project is, if it is
    /// one.
    fn current_member_index(&self) -> Result<Option<usize>, Box<FsIoError>> {
        match (&self.workspace, &self.current_project) {
            (Some(workspace), Some(project)) => workspace.member_index_of(project.root_path()),
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
#[path = "./context_tests.rs"]
mod tests;
