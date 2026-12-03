// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

//! Where a command runs: the project, the workspace around it, and where
//! its lockfile, `.sysand` and configuration live.

use std::{sync::Arc, time::Duration};

use camino::{Utf8Path, Utf8PathBuf};
use thiserror::Error;

use crate::paths::EditablePath;
use crate::{
    cancel::CancellationToken,
    context::ProjectContext,
    discover::{Ancestry, Seek},
    env::DEFAULT_ENV_NAME,
    env::local_directory::{
        ForeignLockError, LocalDirectoryEnvironment, metadata::EnvMetadataError,
    },
    manifest::{ParsedModelToml, TomlDocument, workspace_config::WorkspaceConfig},
    project::{
        ManifestSnapshot,
        local_src::{LocalSrcError, LocalSrcProject},
        utils::FsIoError,
    },
    workspace::model_toml::{
        DiscoverError, LoadError, SelectError, Selector, StartRegion, Workspace, start_region,
        table_of,
    },
    workspace_lock::{ExclusiveLock, LockError, LockMode, WorkspaceLock},
};

/// How [`discover_context`] treats the workspace and the lock.
#[derive(Debug)]
pub struct ContextOptions<'a> {
    /// Whether the command acts in the workspace: a discovery error is
    /// then fatal, and a member or the root itself runs in the workspace,
    /// loaded in full, with its lockfile, `.sysand` and lock.
    pub consults_workspace: bool,
    /// Which member the command acts on.
    pub selector: Selector<'a>,
    /// The command acts on one project, so in a workspace with no member
    /// to act on it fails with [`DiscoverError::NeedsProject`].
    pub needs_a_member: bool,
    /// Outside both a project and a workspace the command fails with
    /// [`NotInProject`], before anything is locked or created.
    pub needs_a_project: bool,
    /// How long to wait for a held lock; `None` fails at once.
    pub lock_wait: Option<Duration>,
    pub cancellation: CancellationToken,
}

/// What [`discover_context`] found.
#[derive(Debug)]
pub struct Discovered {
    pub ctx: ProjectContext,
    /// The member directory the selector named, if it named one.
    pub selected: Option<Utf8PathBuf>,
    /// The selected member's directory, or the project's the command
    /// started in.
    pub project_root: Option<Utf8PathBuf>,
    /// The workspace root and where under it the command started, for a
    /// command that consults the workspace.
    pub scope: Option<(Utf8PathBuf, StartRegion)>,
    /// Whether the starting directory is a workspace root, which is known
    /// whether or not the command consults the workspace.
    pub starts_at_workspace_root: bool,
}

/// Neither `dir` nor any of its ancestors holds a project.
#[derive(Debug, thiserror::Error)]
#[error(
    "`{dir}` is not inside a project: neither it nor any of its parent directories \
     contain a SysML v2 or KerML project"
)]
pub struct NotInProject {
    pub dir: Utf8PathBuf,
}

/// Why a context could not be discovered.
#[derive(Debug, Error)]
pub enum ContextError {
    #[error(transparent)]
    Fs(#[from] Box<FsIoError>),
    #[error(transparent)]
    Workspace(#[from] DiscoverError),
    #[error(transparent)]
    Load(#[from] LoadError),
    #[error(transparent)]
    Select(#[from] SelectError),
    #[error(transparent)]
    Project(#[from] LocalSrcError),
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error(transparent)]
    ForeignLock(#[from] ForeignLockError),
    #[error(transparent)]
    Environment(EnvMetadataError),
    #[error(transparent)]
    NotInProject(#[from] NotInProject),
    #[error("`--member {selector}` needs a workspace, but `{cwd}` is not in one")]
    MemberNeedsWorkspace { selector: String, cwd: Utf8PathBuf },
}

/// The context a command run in `cwd` acts in, read in full.
///
/// The environment, the lockfile and the lock are the workspace's for a
/// member or the root itself, and the project's otherwise (see
/// [`ProjectContext::state_root`]). `lock_mode` is given that root and
/// picks the advisory lock to take there. Configuration is read at the
/// workspace root whenever there is one.
///
/// A workspace is loaded with every member, and the current project's
/// manifest is parsed (or taken from its member): a member or a manifest
/// that does not load fails the construction.
pub fn discover_context(
    cwd: Utf8PathBuf,
    options: ContextOptions<'_>,
    lock_mode: impl FnOnce(&Utf8Path) -> Option<LockMode>,
) -> Result<Discovered, ContextError> {
    let mut discovered = discover_files(cwd, options, lock_mode)?;
    let ctx = &mut discovered.ctx;
    ctx.env = LocalDirectoryEnvironment::try_read(ctx.state_root().join(DEFAULT_ENV_NAME))
        .map_err(ContextError::Environment)?;
    // The environment writes under an exclusive lock only.
    if let (Some(env), Some(lock)) = (
        &mut ctx.env,
        ctx.workspace_lock.clone().and_then(ExclusiveLock::new),
    ) {
        env.hold(lock)?;
    }
    Ok(discovered)
}

/// [`discover_context`] up to, and not including, the environment.
fn discover_files(
    cwd: Utf8PathBuf,
    options: ContextOptions<'_>,
    lock_mode: impl FnOnce(&Utf8Path) -> Option<LockMode>,
) -> Result<Discovered, ContextError> {
    let ContextOptions {
        consults_workspace,
        selector,
        needs_a_member,
        needs_a_project,
        lock_wait,
        cancellation,
    } = options;

    let Walk {
        start: cwd,
        project_root,
        project_parse,
        workspace: discovered,
        starts_at_workspace_root,
    } = Walk::of(&cwd, consults_workspace)?;
    let workspace_root = discovered.as_ref().map(|(root, _, _)| root.clone());
    let scope = match &discovered {
        Some((root, table, _)) if consults_workspace => {
            Some((root.clone(), start_region(root, table, &cwd)?))
        }
        _ => None,
    };

    // The workspace is the command's own when it runs in a member, at the
    // root or on a member the selector names. A standalone project under
    // an `exclude`d directory keeps its own state.
    let in_workspace = scope
        .as_ref()
        .is_some_and(|(_, start)| matches!(start, StartRegion::Member(_) | StartRegion::Workspace))
        || (consults_workspace && matches!(selector, Selector::Member(_) | Selector::Workspace));
    // Every command validates all members and `.sysand/env.toml`, also
    // commands that use neither, so an invalid file fails every command.
    let workspace = match &discovered {
        Some((root, table, document)) if in_workspace => Some(Workspace::with_table(
            root.clone(),
            table.clone(),
            document.clone(),
        )?),
        _ => None,
    };

    // A selector replaces which member the command acts on, so it is
    // applied before `current_project` is settled.
    let selected = match selector {
        Selector::Member(selector) => {
            let Some(workspace) = &workspace else {
                return Err(ContextError::MemberNeedsWorkspace {
                    selector: selector.to_owned(),
                    cwd,
                });
            };
            Some(workspace.member(selector)?.dir.clone())
        }
        Selector::Current | Selector::Workspace => None,
    };
    // The root of the project the command acts on.
    let acting_root = match (&selected, &workspace) {
        (Some(dir), Some(_)) => Some(dir.clone()),
        // "`--workspace` forces all members": the commands that have an
        // all-members path take it when there is no current project, so
        // forcing it is dropping the one the working directory implies.
        _ if selector == Selector::Workspace && workspace.is_some() => None,
        _ => project_root.clone(),
    };
    // The walk's parse belongs to the project the walk found, which a
    // selector replaces.
    let project_parse = project_parse.filter(|_| {
        selected.is_none()
            && acting_root
                .as_ref()
                .is_some_and(|root| project_root.as_ref() == Some(root))
    });
    let project_root = selected.clone().or(project_root);

    if needs_a_member && acting_root.is_none() && workspace_root.is_some() {
        return Err(DiscoverError::NeedsProject.into());
    }

    // A marker resolves only against the workspace, and only for a member,
    // so a member's manifest is the one the workspace load resolved.
    let member = match (&acting_root, &workspace) {
        (Some(root), Some(workspace)) => workspace
            .member_at(root)?
            .map(|member| (member.project.clone(), member.document.clone())),
        _ => None,
    };
    let current_project = acting_root.map(|root| match &member {
        Some((project, _)) => LocalSrcProject::new_member(root, None, project.clone()),
        // FIXME: assuming nominal path "." is incorrect
        None => LocalSrcProject::new_access(root, Some(EditablePath::current())),
    });

    if needs_a_project && workspace.is_none() && current_project.is_none() {
        return Err(NotInProject { dir: cwd }.into());
    }

    // A member's manifest was parsed with the workspace; any other
    // project's is the walk's parse, or the json pair.
    let current = match (&current_project, member) {
        (Some(_), Some((project, document))) => Some(ManifestSnapshot::toml(project, document)),
        (Some(project), None) => project.get_project_for_edit(project_parse)?,
        (None, _) => None,
    };

    // `sysand.toml` is read and written at the workspace root when there
    // is one, so a broken member does not move it.
    let config_root = workspace_root
        .or_else(|| project_root.clone())
        .unwrap_or_else(|| cwd.clone());
    let mut ctx = ProjectContext::new(workspace, current_project, current);
    ctx.cancellation = cancellation;
    ctx.current_directory = cwd;
    ctx.config_root = config_root;

    // A mutating command holds the workspace's advisory lock for the whole
    // invocation, taken once before the environment is read and handed to
    // every environment it writes.
    let state_root = ctx.state_root();
    if let Some(mode) = lock_mode(&state_root) {
        ctx.workspace_lock = Some(Arc::new(WorkspaceLock::acquire(
            &state_root,
            mode,
            lock_wait,
        )?));
    }

    Ok(Discovered {
        ctx,
        selected,
        project_root,
        scope,
        starts_at_workspace_root,
    })
}

/// Where `sysand.toml` is read for a command that has no context: at the
/// workspace root when `cwd` is in one, else at the project root, else in
/// `cwd`.
pub fn config_root_of(cwd: &Utf8Path) -> Result<Utf8PathBuf, ContextError> {
    let walk = Walk::of(cwd, false)?;
    Ok(walk
        .workspace
        .map(|(root, _, _)| root)
        .or(walk.project_root)
        .unwrap_or_else(|| cwd.to_owned()))
}

/// What the one upward walk from the working directory found.
struct Walk {
    /// The starting directory, resolved as
    /// [`Ancestry::walk_maybe_missing`] resolves it.
    start: Utf8PathBuf,
    /// The nearest project, as the walk spells it.
    project_root: Option<Utf8PathBuf>,
    /// The parse of that project's `model.toml`, if it has one.
    project_parse: Option<ParsedModelToml>,
    /// The workspace root and its table, kept because a member's manifest
    /// cannot be read without it.
    workspace: Option<(Utf8PathBuf, Arc<WorkspaceConfig>, TomlDocument)>,
    /// Whether the starting directory holds a workspace `model.toml`.
    starts_at_workspace_root: bool,
}

impl Walk {
    /// Each ancestor's manifest is read once. A workspace that cannot be
    /// established is an error only when `consults_workspace`: failing
    /// otherwise would take down every command that does not act in it.
    fn of(cwd: &Utf8Path, consults_workspace: bool) -> Result<Self, ContextError> {
        // `init` starts in the directory it is about to create.
        let ancestry = Ancestry::walk_maybe_missing(cwd, Seek::ProjectToo)?;
        let start = ancestry.start().to_owned();
        let project_root = ancestry.project().map(Utf8Path::to_owned);
        let project_parse = ancestry.project_model_toml().cloned();
        let starts_at_workspace_root = ancestry.starts_at_workspace_root();
        let workspace = match table_of(ancestry) {
            Ok(found) => found.map(|root| (root.dir, Arc::new(root.table), root.document)),
            Err(error) if consults_workspace => return Err(error.into()),
            Err(error) => {
                log::debug!("not reading configuration from a workspace root: {error}");
                None
            }
        };
        Ok(Self {
            start,
            project_root,
            project_parse,
            workspace,
            starts_at_workspace_root,
        })
    }
}
