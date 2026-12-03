// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

use std::{fmt::Debug, iter::Peekable};

use indexmap::IndexMap;
use thiserror::Error;
use typed_path::Utf8UnixPath;

#[cfg(feature = "filesystem")]
use crate::workspace::model_toml::Workspace;
use crate::{
    context::ProjectContext,
    lock::Source,
    project::{ProjectFormat, ProjectRead, cached::CachedProject},
    resolve::{ResolutionInfo, ResolutionOutcome, ResolveRead, null::NullResolver},
    utils::{Sha256HexDigest, format_err},
};

/// Implements "standard" resolution logic given a set of individual resolvers.
/// Use [`NullResolver`] to skip any of the steps.
/// The logic is as follows:
/// 1. Do not resolve any further if file_resolver resolves the usage, or refuses it as
///    unresolvable. An unsupported usage type or NotFound falls through to the other
///    resolvers; NotFound does so mainly to accommodate environment resolver, which may
///    resolve the usage by its identifier only (no other resolvers should resolve such a
///    usage, environment is special here). Otherwise go to step 2.
/// 2. If remote_resolver produces any results, discard any that do not point to a valid
///    project (i.e. do not produce both a info and meta). If at least one project is found
///    proceed to step 4. (skipping 3.)
/// 3. If index_resolver produces any results, proceed to step 4.
/// 4. If local_resolver resolves anything, collect all the results. Iterate over the results
///    from previous steps, but interleave results from local_resolver when they have
///    identical hashes. Any results from local_resolver that were not interleaved are
///    returned at the end.
///
///    Cached values are returned exactly once (so if the underlying resolver gives duplicates
///    they will appear cached only one time).
///
/// The above procedure basically amounts to:
/// - file_resolver represents private projects
/// - remote_resolver is prioritised, but may be ignored if it does not resolve valid projects
///   (typically due to using non-resolving URLs to reference a resource)
/// - index_resolver wraps a sysand index server and is what will typically be
///   hit by index usages and non-resolvable IRIs
/// - local_resolver serves to provide a cache, but may contain "dangling" cached projects
///
/// Each resolver is optional, and can be skipped by passing `None`. `NO_RESOLVER` is a typed `None`
/// value that can be used to avoid ambiguous typing.
#[derive(Debug)]
pub struct CombinedResolver<FileResolver, LocalResolver, RemoteResolver, IndexResolver> {
    /// A resolver for whatever is considered a local file in the environment,
    /// would *typically* accept only file:// URLs
    pub file_resolver: Option<FileResolver>,
    /// A resolver for whatever is considered local environments/local caches
    pub local_resolver: Option<LocalResolver>,
    /// A resolver for whatever is considered remote URLs, would typically resolves
    /// http(s) and git-URLs, as well as, possibly, FTP, rsync, scp, ...
    pub remote_resolver: Option<RemoteResolver>,
    /// A resolver for a sysand index server.
    pub index_resolver: Option<IndexResolver>,
}

/// Utility resolver
pub const NO_RESOLVER: Option<NullResolver> = None;

#[derive(Error, Debug)]
pub enum CombinedResolverError<FileError, LocalError, RemoteError, IndexError> {
    #[error(transparent)]
    File(FileError),
    #[error(transparent)]
    Local(LocalError),
    #[error(transparent)]
    Remote(RemoteError),
    #[error(transparent)]
    Index(IndexError),
}

/// Outcome of a standard resolution remembers the (resolver) source of the project.
/// Can either be taken apart or used directly as a project storage.
#[derive(Debug, ProjectRead)]
pub enum CombinedProjectStorage<
    FileProjectStorage: ProjectRead,
    LocalProjectStorage: ProjectRead,
    RemoteProjectStorage: ProjectRead,
    IndexProjectStorage: ProjectRead,
> {
    File(FileProjectStorage),
    Remote(RemoteProjectStorage),
    Index(IndexProjectStorage),
    CachedRemote(CachedProject<LocalProjectStorage, RemoteProjectStorage>),
    CachedIndex(CachedProject<LocalProjectStorage, IndexProjectStorage>),
    DanglingLocal(LocalProjectStorage),
}

#[expect(
    missing_debug_implementations,
    reason = "fields include trait objects and associated iterator types without `Debug`"
)]
pub enum CombinedIteratorState<
    FileResolver: ResolveRead,
    RemoteResolver: ResolveRead,
    IndexResolver: ResolveRead,
> {
    /// The IRI was resolved as a local path
    ResolvedFile(<<FileResolver as ResolveRead>::ResolvedStorages as IntoIterator>::IntoIter),
    /// The IRI was resolved to (at least one) valid remote project
    ResolvedRemote(
        Peekable<<<RemoteResolver as ResolveRead>::ResolvedStorages as IntoIterator>::IntoIter>,
    ),
    /// We rely on the sysand index
    ResolvedIndex(<<IndexResolver as ResolveRead>::ResolvedStorages as IntoIterator>::IntoIter),
    /// At most some local hits (not resolved otherwise) remain
    Done,
}

#[expect(
    missing_debug_implementations,
    reason = "fields include trait objects and associated iterator types without `Debug`"
)]
pub struct CombinedIterator<
    FileResolver: ResolveRead,
    LocalResolver: ResolveRead,
    RemoteResolver: ResolveRead,
    IndexResolver: ResolveRead,
> {
    pub state: CombinedIteratorState<FileResolver, RemoteResolver, IndexResolver>,
    pub locals: IndexMap<Sha256HexDigest, LocalResolver::ProjectStorage>,
}

impl<
    FileResolver: ResolveRead,
    LocalResolver: ResolveRead,
    RemoteResolver: ResolveRead,
    IndexResolver: ResolveRead,
> Iterator for CombinedIterator<FileResolver, LocalResolver, RemoteResolver, IndexResolver>
{
    type Item = Result<
        CombinedProjectStorage<
            FileResolver::ProjectStorage,
            LocalResolver::ProjectStorage,
            RemoteResolver::ProjectStorage,
            IndexResolver::ProjectStorage,
        >,
        CombinedResolverError<
            FileResolver::Error,
            LocalResolver::Error,
            RemoteResolver::Error,
            IndexResolver::Error,
        >,
    >;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.state {
            CombinedIteratorState::ResolvedFile(iter) => iter.next().map(|r| match r {
                Ok(t) => Ok(CombinedProjectStorage::File(t)),
                Err(e) => Err(CombinedResolverError::File(e)),
            }),
            CombinedIteratorState::Done => self
                .locals
                .pop()
                .map(|v| Ok(CombinedProjectStorage::DanglingLocal(v.1))),
            CombinedIteratorState::ResolvedRemote(iter) => {
                if let Some(r) = iter.next() {
                    let next = match r {
                        Ok(project) => {
                            let cached = self.take_cached_local(&project, "remote");

                            let p = if let Some(local_project) = cached {
                                CombinedProjectStorage::CachedRemote(CachedProject::new(
                                    local_project,
                                    project,
                                ))
                            } else {
                                CombinedProjectStorage::Remote(project)
                            };
                            Ok(p)
                        }
                        Err(e) => Err(CombinedResolverError::Remote(e)),
                    };
                    Some(next)
                } else {
                    self.state = CombinedIteratorState::Done;
                    self.next()
                }
            }
            CombinedIteratorState::ResolvedIndex(iter) => {
                if let Some(r) = iter.next() {
                    let next = match r {
                        Ok(project) => {
                            let cached = self.take_cached_local(&project, "index");

                            let p = if let Some(local_project) = cached {
                                CombinedProjectStorage::CachedIndex(CachedProject::new(
                                    local_project,
                                    project,
                                ))
                            } else {
                                CombinedProjectStorage::Index(project)
                            };
                            Ok(p)
                        }
                        Err(e) => Err(CombinedResolverError::Index(e)),
                    };
                    Some(next)
                } else {
                    self.state = CombinedIteratorState::Done;
                    self.next()
                }
            }
        }
    }
}

impl<
    FileResolver: ResolveRead,
    LocalResolver: ResolveRead,
    RemoteResolver: ResolveRead,
    IndexResolver: ResolveRead,
> CombinedIterator<FileResolver, LocalResolver, RemoteResolver, IndexResolver>
{
    /// The locally cached copy of `project`, if one is waiting to be matched.
    ///
    /// Matching needs the candidate's canonical checksum, which for a remote
    /// or index candidate means fetching its `.project.json` and
    /// `.meta.json`, so the probe is skipped when nothing is left to match.
    /// This keeps a version listing over an index to one `versions.json`
    /// request.
    fn take_cached_local<P: ProjectRead>(
        &mut self,
        project: &P,
        kind: &str,
    ) -> Option<LocalResolver::ProjectStorage> {
        if self.locals.is_empty() {
            return None;
        }
        let checksum = match project.checksum_canonical_hex() {
            Ok(checksum) => checksum?,
            Err(err) => {
                log::debug!(
                    "{kind}-project checksum_canonical_hex failed; skipping local-cache match: {}",
                    format_err(err)
                );
                return None;
            }
        };
        self.locals.shift_remove(&checksum)
    }
}

impl<
    FileResolver: ResolveRead,
    LocalResolver: ResolveRead,
    RemoteResolver: ResolveRead,
    IndexResolver: ResolveRead,
> ResolveRead for CombinedResolver<FileResolver, LocalResolver, RemoteResolver, IndexResolver>
{
    /// Only the file resolver reads local paths, so only it is told.
    #[cfg(feature = "filesystem")]
    fn within_workspace(mut self, workspace: std::sync::Arc<Workspace>) -> Self {
        self.file_resolver = self
            .file_resolver
            .map(|resolver| resolver.within_workspace(workspace));
        self
    }

    type Error = CombinedResolverError<
        FileResolver::Error,
        LocalResolver::Error,
        RemoteResolver::Error,
        IndexResolver::Error,
    >;

    type ProjectStorage = CombinedProjectStorage<
        FileResolver::ProjectStorage,
        LocalResolver::ProjectStorage,
        RemoteResolver::ProjectStorage,
        IndexResolver::ProjectStorage,
    >;

    // TODO: Replace this with something more efficient
    type ResolvedStorages =
        CombinedIterator<FileResolver, LocalResolver, RemoteResolver, IndexResolver>;

    fn resolve_read(
        &self,
        resolve: &ResolutionInfo,
    ) -> Result<ResolutionOutcome<Self::ResolvedStorages>, Self::Error> {
        let mut at_least_one_supports = false;

        // The file resolver goes first.
        // TODO: autodetect git (and possibly other VCSs), and use appropriate (e.g. git) resolver for them.
        if let Some(file_resolver) = &self.file_resolver {
            match file_resolver
                .resolve_read(resolve)
                .map_err(CombinedResolverError::File)?
            {
                ResolutionOutcome::Resolved(r) => {
                    return Ok(ResolutionOutcome::Resolved(CombinedIterator {
                        state: CombinedIteratorState::ResolvedFile(r.into_iter()),
                        locals: IndexMap::new(),
                    }));
                }
                ResolutionOutcome::UnsupportedUsageType { reason } => {
                    log::debug!("file resolver does not support usage type of {resolve}: {reason}");
                }
                ResolutionOutcome::NotFound { reason } => {
                    log::debug!("file resolver did not find the project: {reason}");
                    at_least_one_supports = true;
                }
                ResolutionOutcome::Unresolvable { reason } => {
                    return Ok(ResolutionOutcome::Unresolvable {
                        reason: format!(
                            "file resolver refused to resolve the project, no other sources will be tried: {reason}"
                        ),
                    });
                }
            }
        }

        // Collect local cached projects
        let mut locals: IndexMap<Sha256HexDigest, LocalResolver::ProjectStorage> = IndexMap::new();

        if let Some(local_resolver) = &self.local_resolver {
            match local_resolver
                .resolve_read(resolve)
                .map_err(CombinedResolverError::Local)?
            {
                ResolutionOutcome::Resolved(projects) => {
                    at_least_one_supports = true;
                    for res in projects {
                        match res {
                            Err(err) => {
                                log::debug!(
                                    "local resolver rejected project {resolve}: {}",
                                    format_err(err)
                                );
                            }
                            // A `model.toml` project has no project hash to
                            // match by.
                            Ok(project) if matches!(project.format(), Ok(ProjectFormat::Toml)) => {
                                log::debug!(
                                    "local resolver skipping `model.toml` project for {resolve}: it has no project hash"
                                );
                            }
                            Ok(project) => match project.checksum_canonical_hex() {
                                Ok(Some(checksum)) => {
                                    locals.insert(checksum, project);
                                }
                                Ok(None) => {
                                    log::debug!(
                                        "local resolver rejected project {resolve}: no manifest",
                                    );
                                }
                                Err(err) => {
                                    log::debug!(
                                        "local resolver rejected project {resolve}: {}",
                                        format_err(err)
                                    );
                                }
                            },
                        }
                    }
                }
                ResolutionOutcome::UnsupportedUsageType { reason } => {
                    log::debug!(
                        "local resolver does not support usage type of {resolve}: {reason}"
                    );
                }
                ResolutionOutcome::NotFound { reason } => {
                    at_least_one_supports = true;
                    log::debug!("local resolver did not find {resolve}: {reason}");
                }
                ResolutionOutcome::Unresolvable { reason } => {
                    at_least_one_supports = true;
                    log::debug!("local resolver rejected {resolve}: {reason}")
                }
            }
        }

        // Need in reverse order for pop-ing
        locals.reverse();

        if let Some(remote_resolver) = &self.remote_resolver {
            // Skip over remote resolution if unresolvable or if only invalid projects are produced.
            match remote_resolver
                .resolve_read(resolve)
                .map_err(CombinedResolverError::Remote)?
            {
                ResolutionOutcome::UnsupportedUsageType { reason } => {
                    log::debug!("remote resolver rejected {resolve}: {reason}");
                }
                ResolutionOutcome::NotFound { reason } => {
                    at_least_one_supports = true;
                    log::debug!("remote resolver unable to resolve {resolve}: {reason}");
                }
                ResolutionOutcome::Resolved(remote_projects) => {
                    at_least_one_supports = true;
                    // See if at least one project is valid
                    let mut remote_projects = remote_projects.into_iter().peekable();

                    loop {
                        match remote_projects.peek() {
                            Some(Err(err)) => {
                                log::debug!(
                                    "remote resolver skipping project for {resolve} due to: {}",
                                    format_err(err)
                                );
                                remote_projects.next();
                            }
                            Some(Ok(project)) => {
                                if project.is_definitely_invalid() {
                                    remote_projects.next();
                                    continue;
                                }

                                match project.get_project() {
                                    Ok(Some(_)) => {
                                        // Found at least one nominally valid project
                                        return Ok(ResolutionOutcome::Resolved(CombinedIterator {
                                            state: CombinedIteratorState::ResolvedRemote(
                                                remote_projects,
                                            ),
                                            locals,
                                        }));
                                    }
                                    Ok(None) => {
                                        log::debug!(
                                            "remote resolver skipping project for {resolve} due to missing manifest"
                                        );
                                        remote_projects.next();
                                    }
                                    Err(err) => {
                                        log::debug!(
                                            "remote resolver skipping project for {resolve}: {}",
                                            format_err(err)
                                        );
                                        remote_projects.next();
                                    }
                                }
                            }
                            None => {
                                log::debug!(
                                    "remote resolver unable to find valid project for {resolve}"
                                );
                                break;
                            }
                        }
                    }
                }
                ResolutionOutcome::Unresolvable { reason } => {
                    at_least_one_supports = true;
                    log::debug!("remote resolver rejected {resolve}: {reason}")
                }
            }
        }

        // Finally try the sysand index if neither file/remote gave anything useful
        if let Some(index_resolver) = &self.index_resolver {
            match index_resolver
                .resolve_read(resolve)
                .map_err(CombinedResolverError::Index)?
            {
                ResolutionOutcome::Resolved(x) => {
                    return Ok(ResolutionOutcome::Resolved(CombinedIterator {
                        state: CombinedIteratorState::ResolvedIndex(x.into_iter()),
                        locals,
                    }));
                }
                ResolutionOutcome::Unresolvable { reason } => {
                    at_least_one_supports = true;
                    log::debug!("index resolver unable to resolve {resolve}: {reason}");
                }
                ResolutionOutcome::UnsupportedUsageType { reason } => {
                    log::debug!("index resolver rejected {resolve}: {reason}");
                }
                ResolutionOutcome::NotFound { reason } => {
                    at_least_one_supports = true;
                    log::debug!("index resolver unable to resolve {resolve}: {reason}");
                }
            }
        }

        // As a last resort, use only locally cached projects, if any were found
        if !at_least_one_supports {
            Ok(ResolutionOutcome::UnsupportedUsageType {
                reason: String::from("no resolver supports the project type"),
            })
        } else if locals.is_empty() {
            // TODO: this is not alywas correct. Project resolution can fail in various
            // ways by different resolvers. How to represent it here?
            Ok(ResolutionOutcome::NotFound {
                reason: String::from("no resolver was able to resolve the project"),
            })
        } else {
            Ok(ResolutionOutcome::Resolved(CombinedIterator {
                state: CombinedIteratorState::Done,
                locals,
            }))
        }
    }
}

#[cfg(test)]
#[path = "./combined_tests.rs"]
mod tests;
