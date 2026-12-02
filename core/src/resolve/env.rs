// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

#[cfg(feature = "filesystem")]
use crate::workspace::model_toml::Workspace;
use crate::{
    env::{ReadEnvironment, ReadEnvironmentAsync},
    resolve::{ResolutionInfo, ResolutionOutcome, ResolveRead, ResolveReadAsync},
};

/// Resolves a usage to the versions of its project an environment holds,
/// highest first (see [`highest_first`])
#[derive(Debug)]
pub struct EnvResolver<Env> {
    pub env: Env,
}

/// `versions`, highest first by semver precedence (the solver takes the
/// first candidate a source lists). The sort is stable, so versions of equal
/// precedence keep their order. Versions that could not be read come last,
/// in their order.
fn highest_first<E: std::fmt::Display>(
    versions: impl IntoIterator<Item = Result<semver::Version, E>>,
) -> Vec<Result<semver::Version, E>> {
    let mut versions: Vec<_> = versions.into_iter().collect();
    versions.sort_by(|a, b| match (a, b) {
        (Ok(a), Ok(b)) => b.cmp_precedence(a),
        (Ok(_), Err(_)) => std::cmp::Ordering::Less,
        (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
        (Err(_), Err(_)) => std::cmp::Ordering::Equal,
    });
    for err in versions.iter().filter_map(|version| version.as_ref().err()) {
        log::debug!("could not read a version: {err}");
    }
    versions
}

impl<Env: ReadEnvironment> ResolveRead for EnvResolver<Env> {
    type Error = Env::ReadError;

    #[cfg(feature = "filesystem")]
    fn within_workspace(self, _workspace: std::sync::Arc<Workspace>) -> Self {
        // This resolver reads no local targets.
        self
    }

    type ProjectStorage = Env::InterchangeProjectRead;

    type ResolvedStorages = Vec<Result<Self::ProjectStorage, Self::Error>>;

    fn resolve_read(
        &self,
        resolve: &ResolutionInfo,
    ) -> Result<ResolutionOutcome<Self::ResolvedStorages>, Self::Error> {
        let id = resolve.id().into_string();
        let versions = highest_first(self.env.versions(&id)?);

        let projects: Self::ResolvedStorages = versions
            .into_iter()
            .map(
                |version| -> Result<Env::InterchangeProjectRead, Env::ReadError> {
                    self.env.get_project(&id, &version?)
                },
            )
            .collect();
        if projects.is_empty() {
            Ok(ResolutionOutcome::NotFound {
                reason: String::from("environment does not contain this project"),
            })
        } else {
            Ok(ResolutionOutcome::Resolved(projects))
        }
    }
}

impl<Env: ReadEnvironmentAsync> ResolveReadAsync for EnvResolver<Env> {
    type Error = Env::ReadError;

    #[cfg(feature = "filesystem")]
    fn within_workspace(self, _workspace: std::sync::Arc<Workspace>) -> Self {
        // This resolver reads no local targets.
        self
    }

    type ProjectStorage = Env::InterchangeProjectRead;

    type ResolvedStorages =
        futures::stream::Iter<
            <Vec<
                Result<
                    <Self as ResolveReadAsync>::ProjectStorage,
                    <Self as ResolveReadAsync>::Error,
                >,
            > as IntoIterator>::IntoIter,
        >;

    async fn resolve_read_async(
        &self,
        resolve: &ResolutionInfo,
    ) -> Result<ResolutionOutcome<Self::ResolvedStorages>, Self::Error> {
        use futures::StreamExt as _;

        let id = resolve.id().into_string();
        let versions: Vec<Result<semver::Version, _>> =
            self.env.versions_async(&id).await?.collect().await;
        let versions = highest_first(versions);
        if versions.is_empty() {
            return Ok(ResolutionOutcome::NotFound {
                reason: String::from("environment does not contain this project"),
            });
        }

        let projects = futures::future::join_all(
            versions
                .into_iter()
                .map(async |version| self.env.get_project_async(&id, &version?).await),
        )
        .await;

        Ok(ResolutionOutcome::Resolved(futures::stream::iter(projects)))
    }
}

#[cfg(test)]
#[path = "./env_tests.rs"]
mod tests;
