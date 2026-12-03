// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

use std::{
    fmt::{Debug, Display},
    sync::Arc,
};

#[cfg(feature = "filesystem")]
use crate::workspace::model_toml::Workspace;
use crate::{
    cancel::{Bridge, Cancellable, CancellationToken},
    env::{SyncStreamIter, utils::ErrorBound},
    model::{InterchangeProjectUsage, ProjectName, ProjectPublisher},
    project::{
        AsAsyncProject, AsSyncProjectTokio, ProjectRead, ProjectReadAsync,
        utils::{Identifier, wrapfs},
    },
};

use camino::{Utf8Path, Utf8PathBuf};
use fluent_uri::Iri;
use futures::stream::StreamExt as _;
use typed_path::Utf8UnixPath;

pub mod combined;
pub mod env;
#[cfg(feature = "filesystem")]
pub mod file;
#[cfg(all(feature = "filesystem", feature = "networking"))]
pub mod gix_git;
pub mod memory;
#[cfg(feature = "networking")]
pub mod net_utils;
pub mod null;
pub mod priority;
pub mod remote;
#[cfg(all(feature = "filesystem", feature = "networking"))]
pub mod reqwest_http;
pub mod sequential;
#[cfg(all(feature = "filesystem", feature = "networking"))]
pub mod standard;

#[derive(Debug)]
pub enum ResolutionOutcome<T> {
    /// Successfully resolved a `T`. If `T` is a collection/iterator,
    /// it must contain at least one element
    Resolved(T),
    /// Resolution failed due to an unsupported type of usage
    UnsupportedUsageType { reason: String },
    /// Usage is supported, but was not found
    NotFound { reason: String },
    /// Resolution failed due to an invalid usage that is in principle supported
    Unresolvable { reason: String },
}

/// A [`ResolutionOutcome`] that resolved nothing, with the reason.
#[derive(Debug)]
pub enum ResolutionFailure {
    UnsupportedUsageType { reason: String },
    NotFound { reason: String },
    Unresolvable { reason: String },
}

impl<T> From<ResolutionFailure> for ResolutionOutcome<T> {
    fn from(failure: ResolutionFailure) -> Self {
        match failure {
            ResolutionFailure::UnsupportedUsageType { reason } => {
                Self::UnsupportedUsageType { reason }
            }
            ResolutionFailure::NotFound { reason } => Self::NotFound { reason },
            ResolutionFailure::Unresolvable { reason } => Self::Unresolvable { reason },
        }
    }
}

impl<T> ResolutionOutcome<T> {
    /// The resolved value, or why there is none.
    pub fn into_result(self) -> Result<T, ResolutionFailure> {
        match self {
            Self::Resolved(t) => Ok(t),
            Self::UnsupportedUsageType { reason } => {
                Err(ResolutionFailure::UnsupportedUsageType { reason })
            }
            Self::NotFound { reason } => Err(ResolutionFailure::NotFound { reason }),
            Self::Unresolvable { reason } => Err(ResolutionFailure::Unresolvable { reason }),
        }
    }

    pub fn map<U, F: FnOnce(T) -> U>(self, op: F) -> ResolutionOutcome<U> {
        match self.into_result() {
            Ok(t) => ResolutionOutcome::Resolved(op(t)),
            Err(failure) => failure.into(),
        }
    }

    /// [`Self::map`] where deciding what was resolved can fail.
    ///
    /// A resolver that refuses a target (e.g. one under a workspace root
    /// that is in neither of its lists) reports an error: `Unresolvable`
    /// would let the solve continue and report something else later.
    pub fn try_map<U, E, F: FnOnce(T) -> Result<U, E>>(
        self,
        op: F,
    ) -> Result<ResolutionOutcome<U>, E> {
        Ok(match self.into_result() {
            Ok(t) => ResolutionOutcome::Resolved(op(t)?),
            Err(failure) => failure.into(),
        })
    }
}

/// Information needed to resolve a usage
#[derive(Debug, Clone)]
pub struct ResolutionInfo {
    usage: InterchangeProjectUsage,
    /// Base path to resolve this usage against. Not relevant for
    /// usages that do not involve filesystem paths
    base_path: Option<Utf8PathBuf>,
    /// The identifier of the project that declared this usage, set when
    /// there is more than one declaring project (a workspace lock, where it
    /// is the member) and `None` for a single-project lock. It reaches the
    /// user as `SolveConflict::required_by`, so it is an `Identifier`
    /// string.
    declared_by: Option<String>,
}

/// Information needed to resolve a usage, which determines equivalency
/// by `Identifier`.
#[derive(Debug, Clone)]
pub struct CoalescingUsage {
    usage: ResolutionInfo,
    id: Identifier,
}

impl CoalescingUsage {
    pub fn new_usage(usage: InterchangeProjectUsage, base_path: Option<Utf8PathBuf>) -> Self {
        let usage = ResolutionInfo::new(usage, base_path);
        Self {
            id: usage.id(),
            usage,
        }
    }

    /// The same as [`Self::new_usage`], for a usage whose
    /// [`ResolutionInfo`] the caller has already built.
    pub fn from_info(usage: ResolutionInfo) -> Self {
        Self {
            id: usage.id(),
            usage,
        }
    }

    pub fn to_usage(&self) -> ResolutionInfo {
        self.usage.clone()
    }

    pub fn to_id(&self) -> Identifier {
        self.id.clone()
    }

    pub fn usage(&self) -> &ResolutionInfo {
        &self.usage
    }

    pub fn id(&self) -> &Identifier {
        &self.id
    }

    pub fn into_parts(self) -> (ResolutionInfo, Identifier) {
        (self.usage, self.id)
    }
}

// The derived `Hash` of `ResolutionInfo` must not be used for resolution:
// pubgrub seemingly identifies packages by their hash, so usages of the same
// package with different version requirements would be treated as distinct
// packages and all be included in the solution. `PartialEq` must match this
// impl because of how dependency solving is implemented.
impl std::hash::Hash for CoalescingUsage {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        // Mention all fields here to remember to update whenever
        // the struct changes
        let Self { usage: _, id } = self;
        id.hash(state);
    }
}

impl PartialEq for CoalescingUsage {
    fn eq(&self, other: &Self) -> bool {
        // Mention all fields here to remember to update whenever
        // the struct changes
        let Self {
            usage: _,
            id: id_self,
        } = self;
        let Self {
            usage: _,
            id: id_other,
        } = other;
        id_self == id_other
    }
}

impl Eq for CoalescingUsage {}

impl ResolutionInfo {
    pub fn new(usage: InterchangeProjectUsage, base_path: Option<Utf8PathBuf>) -> Self {
        Self {
            usage,
            base_path,
            declared_by: None,
        }
    }

    /// Records the project that declared this usage; see `declared_by`.
    #[must_use]
    pub fn declared_by(mut self, declarer: Option<String>) -> Self {
        self.declared_by = declarer;
        self
    }

    pub fn iri(iri: Iri<String>) -> Self {
        Self::new(
            InterchangeProjectUsage::Resource {
                resource: iri,
                version_constraint: None,
            },
            None,
        )
    }

    pub fn usage(&self) -> &InterchangeProjectUsage {
        &self.usage
    }

    pub fn base_path(&self) -> Option<&Utf8Path> {
        self.base_path.as_deref()
    }

    /// The project that declared this usage, if it is worth reporting;
    /// see the field.
    pub fn declarer(&self) -> Option<&str> {
        self.declared_by.as_deref()
    }

    /// Identifier of this usage, to be used in lock/env.
    // TODO: how to take versions/requirements into account here?
    pub fn id(&self) -> Identifier {
        Identifier::from(&self.usage)
    }
}

impl ResolutionInfo {
    /// A local usage of `publisher`/`name` at `path`, relative to the base
    /// path when it is known.
    fn fmt_local(
        &self,
        f: &mut std::fmt::Formatter<'_>,
        publisher: &ProjectPublisher,
        name: &ProjectName,
        path: &Utf8UnixPath,
    ) -> std::fmt::Result {
        if let Some(bp) = &self.base_path {
            let abs_path = bp.join(path.as_str());
            let abs_path = wrapfs::absolute(&abs_path).unwrap_or(abs_path);
            write!(f, "`{publisher}/{name}` from `{abs_path}`")
        } else {
            write!(f, "`{publisher}/{name}` from `{path}` (base path unknown)")
        }
    }
}

impl Display for ResolutionInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.usage {
            InterchangeProjectUsage::Resource {
                resource,
                version_constraint,
            } => {
                write!(f, "IRI `{resource}`")?;
                if let Some(vc) = version_constraint {
                    write!(f, " ({vc})")?;
                }
            }
            InterchangeProjectUsage::Directory {
                dir,
                publisher,
                name,
            } => self.fmt_local(f, publisher, name, dir)?,
            InterchangeProjectUsage::KparPath {
                kpar_path,
                publisher,
                name,
            } => self.fmt_local(f, publisher, name, kpar_path)?,
            InterchangeProjectUsage::RemoteKpar {
                kpar_url: _,
                publisher: _,
                name: _,
            }
            | InterchangeProjectUsage::Index {
                publisher: _,
                name: _,
                version_constraint: _,
            } => Display::fmt(&self.usage, f)?,
        }
        Ok(())
    }
}

impl Display for CoalescingUsage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        Display::fmt(&self.usage, f)
    }
}

pub trait ResolveRead {
    type Error: ErrorBound;

    type ProjectStorage: ProjectRead;
    type ResolvedStorages: IntoIterator<Item = Result<Self::ProjectStorage, Self::Error>>;

    fn resolve_read(
        &self,
        resolve: &ResolutionInfo,
    ) -> Result<ResolutionOutcome<Self::ResolvedStorages>, Self::Error>;

    /// Treat this `ResolveRead` as a (trivial) `ResolveReadAsync`
    fn to_async(self) -> AsAsyncResolve<Self>
    where
        Self: Sized,
    {
        AsAsyncResolve { inner: self }
    }

    /// Read local targets under the root of `workspace` as its members,
    /// with the manifests the workspace resolved.
    ///
    /// A member that inherits a key resolves its manifest only against its
    /// workspace, so a target read without one fails with "not a member of
    /// any workspace". The workspace has to travel with the resolver because
    /// a solve reaches the target through it.
    ///
    /// A wrapper forwards this to every resolver it holds.
    #[cfg(feature = "filesystem")]
    #[must_use]
    fn within_workspace(self, workspace: Arc<Workspace>) -> Self
    where
        Self: Sized;
}

pub trait ResolveReadAsync {
    type Error: ErrorBound;

    type ProjectStorage: ProjectReadAsync;
    type ResolvedStorages: futures::Stream<Item = Result<Self::ProjectStorage, Self::Error>>;

    fn resolve_read_async(
        &self,
        resolve: &ResolutionInfo,
    ) -> impl Future<Output = Result<ResolutionOutcome<Self::ResolvedStorages>, Self::Error>>;

    // Maybe make this return an associated type instead? Would, for example, allow
    // .as_async.as_tokio_sync == .as_tokio_sync.as_async == id
    /// Treat this `ResolveReadAsync` as a `ResolveRead` run on `runtime`,
    /// observing `token` at every bridge.
    /// See [`ResolveRead::within_workspace`].
    #[cfg(feature = "filesystem")]
    #[must_use]
    fn within_workspace(self, workspace: Arc<Workspace>) -> Self
    where
        Self: Sized;

    fn to_tokio_sync(
        self,
        runtime: Arc<tokio::runtime::Runtime>,
        token: CancellationToken,
    ) -> AsSyncResolveTokio<Self>
    where
        Self: Sized,
    {
        AsSyncResolveTokio::new(Bridge::new(runtime, token), self)
    }
}

/// Wrapper intended to wrap a `ResolveRead`, indicating that it should
/// be treated as a (trivial) `ResolveReadAsync`.
#[repr(transparent)]
#[derive(Debug)]
pub struct AsAsyncResolve<T> {
    inner: T,
}

impl<T: ResolveRead> ResolveReadAsync for AsAsyncResolve<T>
where
    for<'a> <<T as ResolveRead>::ProjectStorage as ProjectRead>::SourceReader<'a>: Unpin,
{
    type Error = <T as ResolveRead>::Error;

    #[cfg(feature = "filesystem")]
    fn within_workspace(self, workspace: Arc<Workspace>) -> Self {
        Self {
            inner: self.inner.within_workspace(workspace),
        }
    }

    type ProjectStorage = AsAsyncProject<<T as ResolveRead>::ProjectStorage>;

    type ResolvedStorages = futures::stream::Iter<
        std::iter::Map<
            <<T as ResolveRead>::ResolvedStorages as IntoIterator>::IntoIter,
            fn(
                Result<<T as ResolveRead>::ProjectStorage, <T as ResolveRead>::Error>,
            ) -> Result<
                AsAsyncProject<<T as ResolveRead>::ProjectStorage>,
                <T as ResolveRead>::Error,
            >,
        >,
    >;

    async fn resolve_read_async(
        &self,
        resolve: &ResolutionInfo,
    ) -> Result<ResolutionOutcome<Self::ResolvedStorages>, Self::Error> {
        Ok(match self.inner.resolve_read(resolve)? {
            ResolutionOutcome::Resolved(projects) => ResolutionOutcome::Resolved({
                let projects_map: std::iter::Map<_, fn(_) -> _> = projects
                    .into_iter()
                    .map(|proj| Ok(AsAsyncProject { inner: proj? }));

                futures::stream::iter(projects_map)
            }),
            ResolutionOutcome::UnsupportedUsageType { reason } => {
                ResolutionOutcome::UnsupportedUsageType { reason }
            }
            ResolutionOutcome::Unresolvable { reason } => {
                ResolutionOutcome::Unresolvable { reason }
            }
            ResolutionOutcome::NotFound { reason } => ResolutionOutcome::NotFound { reason },
        })
    }
}

/// Wrapper intended to wrap `ResolveReadAsync`, indicating that it should be treated as a
/// `ResolveRead`, using a provided tokio runtime; every bridge observes
/// the cancellation token (`crate::cancel`).
#[derive(Debug)]
#[non_exhaustive]
pub struct AsSyncResolveTokio<T> {
    bridge: Bridge,
    inner: T,
}

impl<T> AsSyncResolveTokio<T> {
    pub fn new(bridge: Bridge, inner: T) -> Self {
        Self { bridge, inner }
    }
}

impl<T: ResolveReadAsync> ResolveRead for AsSyncResolveTokio<T>
where
    <T as ResolveReadAsync>::ResolvedStorages: Unpin,
{
    type Error = Cancellable<<T as ResolveReadAsync>::Error>;

    #[cfg(feature = "filesystem")]
    fn within_workspace(self, workspace: Arc<Workspace>) -> Self {
        Self {
            bridge: self.bridge,
            inner: self.inner.within_workspace(workspace),
        }
    }

    type ProjectStorage = AsSyncProjectTokio<<T as ResolveReadAsync>::ProjectStorage>;

    type ResolvedStorages = SyncStreamIter<
        futures::stream::Map<
            <T as ResolveReadAsync>::ResolvedStorages,
            // TODO: Replace this with a more concrete type
            Box<
                dyn Fn(
                    Result<<T as ResolveReadAsync>::ProjectStorage, <T as ResolveReadAsync>::Error>,
                ) -> Result<
                    AsSyncProjectTokio<<T as ResolveReadAsync>::ProjectStorage>,
                    <T as ResolveReadAsync>::Error,
                >,
            >,
        >,
    >;

    fn resolve_read(
        &self,
        resolve: &ResolutionInfo,
    ) -> Result<ResolutionOutcome<Self::ResolvedStorages>, Self::Error> {
        Ok(
            match self.bridge.run(self.inner.resolve_read_async(resolve))? {
                ResolutionOutcome::Resolved(storages) => {
                    let bridge = self.bridge.clone();
                    let inner: futures::stream::Map<_, Box<dyn Fn(_) -> _>> =
                        storages.map(Box::new(move |project| {
                            Ok(AsSyncProjectTokio::new(bridge.clone(), project?))
                        }));

                    ResolutionOutcome::Resolved(SyncStreamIter::new(self.bridge.clone(), inner))
                }
                ResolutionOutcome::UnsupportedUsageType { reason } => {
                    ResolutionOutcome::UnsupportedUsageType { reason }
                }
                ResolutionOutcome::Unresolvable { reason } => {
                    ResolutionOutcome::Unresolvable { reason }
                }
                ResolutionOutcome::NotFound { reason } => ResolutionOutcome::NotFound { reason },
            },
        )
    }
}
