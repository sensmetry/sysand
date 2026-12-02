// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

//! Cancellation at the bridges.

use crate::project::VersionAndUsage;

use super::*;
use crate::{
    env::{ReadEnvironment as _, ReadEnvironmentAsync, SyncStreamIter},
    project::{ProjectRead as _, ProjectReadAsync, cached, memory},
};
use std::assert_matches;
#[cfg(not(feature = "networking"))]
use std::time::Duration;

#[cfg(feature = "networking")]
impl GitInterrupt {
    /// Whether gix's flag is currently raised.
    fn flag_raised() -> bool {
        gix::interrupt::IS_INTERRUPTED.load(atomic::Ordering::SeqCst)
    }
}

fn runtime() -> Arc<tokio::runtime::Runtime> {
    Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
    )
}

/// Cancel `token` from another thread after `after`.
fn cancel_later(token: &CancellationToken, after: Duration) {
    let token = token.clone();
    std::thread::spawn(move || {
        std::thread::sleep(after);
        token.cancel();
    });
}

#[test]
fn bridge_returns_the_future_s_result() {
    let bridge = Bridge::new(runtime(), CancellationToken::new());
    let value: Result<u8, Cancellable<()>> = bridge.run(async { Ok::<_, ()>(7) });
    assert_eq!(value.unwrap(), 7);
    let error: Result<u8, Cancellable<&str>> = bridge.run(async { Err("boom") });
    assert_matches!(error, Err(Cancellable::Inner("boom")));
}

#[test]
fn bridge_is_cancelled_mid_future() {
    let token = CancellationToken::new();
    let bridge = Bridge::new(runtime(), token.clone());
    cancel_later(&token, Duration::from_millis(100));
    let started = std::time::Instant::now();
    let result: Result<(), Cancellable<std::io::Error>> =
        bridge.run(std::future::pending::<Result<(), std::io::Error>>());
    assert_matches!(result, Err(Cancellable::Cancelled(_)));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(result.unwrap_err().to_string(), "cancelled");
}

/// A project whose every read never completes.
#[derive(Debug)]
struct Stalled;

impl ProjectReadAsync for Stalled {
    type Error = !;

    fn format(&self) -> Result<crate::project::ProjectFormat, Self::Error> {
        Ok(crate::project::ProjectFormat::Json)
    }

    async fn get_project_async(
        &self,
    ) -> Result<Option<crate::project::ProjectDefinition>, Self::Error> {
        std::future::pending().await
    }

    type SourceReader<'a>
        = futures::io::Empty
    where
        Self: 'a;

    async fn read_source_async<P: AsRef<typed_path::Utf8UnixPath>>(
        &self,
        _path: P,
    ) -> Result<Self::SourceReader<'_>, Self::Error> {
        std::future::pending().await
    }

    async fn sources_async(
        &self,
        _ctx: &crate::context::ProjectContext,
    ) -> Result<Vec<crate::lock::Source>, Self::Error> {
        std::future::pending().await
    }

    fn source_may_offer_multiple_versions(&self) -> bool {
        false
    }

    async fn version_and_usage_async(&self) -> Result<Option<VersionAndUsage>, Self::Error> {
        std::future::pending().await
    }

    async fn checksum_canonical_variant_async(
        &self,
    ) -> Result<crate::project::ProjectChecksum, Self::Error> {
        std::future::pending().await
    }

    fn project_root(&self) -> Option<&camino::Utf8Path> {
        None
    }
}

#[test]
fn project_adapter_reports_cancelled() {
    let token = CancellationToken::new();
    let project = Stalled.to_tokio_sync(runtime(), token.clone());
    cancel_later(&token, Duration::from_millis(100));
    assert_matches!(project.get_project(), Err(Cancellable::Cancelled(_)));
    // Once cancelled, every further bridge answers at once.
    assert_matches!(project.version_and_usage(), Err(Cancellable::Cancelled(_)));
    assert_matches!(
        project.checksum_canonical_hex(),
        Err(crate::project::CanonicalizationError::ProjectRead(
            Cancellable::Cancelled(_)
        ))
    );
    assert!(!project.is_definitely_invalid());
}

#[test]
fn a_cached_project_reports_its_remote_s_cancellation() {
    let token = CancellationToken::new();
    let project = cached::CachedProject::new(
        memory::InMemoryProject::new(),
        Stalled.to_tokio_sync(runtime(), token.clone()),
    );
    token.cancel();
    assert_matches!(
        project.sources(&crate::context::ProjectContext::default()),
        Err(cached::CachedProjectError::Remote(Cancellable::Cancelled(
            _
        )))
    );
}

#[test]
fn reader_adapter_returns_interrupted() {
    use std::io::Read as _;
    let token = CancellationToken::new();
    token.cancel();
    let mut reader =
        crate::project::AsSyncReaderTokio::new(Bridge::new(runtime(), token), futures::io::empty());
    let error = reader.read(&mut [0; 4]).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::Other);
    assert_eq!(error.to_string(), "cancelled");
    // The kind matters: `read_to_end` retries `Interrupted` forever.
    let mut sink = Vec::new();
    reader.read_to_end(&mut sink).unwrap_err();
}

#[test]
fn stream_iter_yields_cancelled_once() {
    let token = CancellationToken::new();
    let items: Vec<Result<u8, ()>> = vec![Ok(1), Ok(2)];
    let mut iter = SyncStreamIter::new(
        Bridge::new(runtime(), token.clone()),
        futures::stream::iter(items),
    );
    assert_matches!(iter.next(), Some(Ok(1)));
    token.cancel();
    assert_matches!(iter.next(), Some(Err(Cancellable::Cancelled(_))));
    assert!(iter.next().is_none());
}

#[test]
fn environment_adapter_propagates_the_token() {
    // A never-cancelled environment whose project is handed out with the
    // adapter's token: cancelling the token cancels the project too.
    #[derive(Debug)]
    struct OneProject;
    impl ReadEnvironmentAsync for OneProject {
        type ReadError = !;
        type UriStream = futures::stream::Iter<std::vec::IntoIter<Result<String, Self::ReadError>>>;
        async fn uris_async(&self) -> Result<Self::UriStream, Self::ReadError> {
            Ok(futures::stream::iter(vec![Ok("urn:one".to_owned())]))
        }
        async fn has_async<S: AsRef<str>>(&self, uri: S) -> Result<bool, Self::ReadError> {
            crate::env::has_by_scan_async(self, uri.as_ref()).await
        }
        type VersionStream =
            futures::stream::Iter<std::vec::IntoIter<Result<semver::Version, Self::ReadError>>>;
        async fn versions_async<S: AsRef<str>>(
            &self,
            _uri: S,
        ) -> Result<Self::VersionStream, Self::ReadError> {
            Ok(futures::stream::iter(vec![Ok(semver::Version::new(
                1, 0, 0,
            ))]))
        }
        type InterchangeProjectRead = Stalled;
        async fn get_project_async<S: AsRef<str>>(
            &self,
            _uri: S,
            _version: &semver::Version,
        ) -> Result<Self::InterchangeProjectRead, Self::ReadError> {
            Ok(Stalled)
        }
    }
    let token = CancellationToken::new();
    let env = OneProject.to_tokio_sync(runtime(), token.clone());
    let uris: Vec<_> = env.uris().unwrap().collect();
    assert_eq!(uris.len(), 1);
    let project = env
        .get_project("urn:one", &semver::Version::new(1, 0, 0))
        .unwrap();
    token.cancel();
    assert_matches!(project.get_project(), Err(Cancellable::Cancelled(_)));
    assert_matches!(env.uris(), Err(Cancellable::Cancelled(_)));
}

#[cfg(feature = "networking")]
#[test]
fn git_interrupt_guard_serializes_and_cancels_independently() {
    let a = CancellationToken::new();
    let b = CancellationToken::new();
    {
        let guard = GitInterrupt::begin(&a).unwrap();
        // Another operation's token has no effect on this clone.
        b.cancel();
        std::thread::sleep(Duration::from_millis(150));
        assert!(!GitInterrupt::flag_raised());
        assert!(!guard.is_cancelled());
        // This clone's token raises the flag.
        a.cancel();
        std::thread::sleep(Duration::from_millis(200));
        assert!(GitInterrupt::flag_raised());
        assert!(guard.is_cancelled());
    }
    // Dropped: the flag is lowered for the next holder ...
    assert!(!GitInterrupt::flag_raised());
    // ... and a clone whose token was already cancelled never starts.
    // `GitInterrupt` is not `Debug`, which `assert_matches!` needs.
    // ast-grep-ignore: assert-matches
    assert!(matches!(GitInterrupt::begin(&b), Err(Cancelled)));
    GitInterrupt::begin(&CancellationToken::new()).unwrap();
}

/// A local repository stands in for the remote.
#[cfg(all(feature = "filesystem", feature = "networking"))]
#[test]
fn git_clone_is_cancelled_before_it_starts() {
    use crate::project::gix_git_download::{
        GixDownloadedError, GixDownloadedProject, tests::git_commit_files,
    };
    let dir = camino_tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    git_commit_files(&repo, &[]).unwrap();
    let token = CancellationToken::new();
    token.cancel();
    let project = GixDownloadedProject::new(repo.as_str())
        .unwrap()
        .with_cancellation(token);
    assert_matches!(project.get_project(), Err(GixDownloadedError::Cancelled(_)));
}
