// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

use std::{collections::HashMap, fmt::Debug};

#[cfg(feature = "filesystem")]
use camino::Utf8PathBuf;
use thiserror::Error;
use typed_path::Utf8UnixPathBuf;

use crate::{
    env::ReadEnvironment,
    manifest::project::UnlistedFiles,
    model::{InterchangeProjectUsage, InterchangeProjectValidationError},
    project::{ProjectDefinition, ProjectRead, memory::InMemoryProject, utils::Identifier},
    resolve::{
        env::EnvResolver,
        memory::{AcceptAll, MemoryResolver},
        priority::{PriorityProject, PriorityResolver},
    },
    solve::pubgrub::{self, SolverError},
    stdlib::known_std_libs,
    utils::ProvidedProjects,
};
#[cfg(feature = "filesystem")]
use crate::{
    env::local_directory::{LocalDirectoryEnvironment, LocalReadError, metadata::EnvProject},
    model::{InterchangeProjectUsageRaw, ProjectName, ProjectPublisher, UsageRef},
    project::local_src::{LocalSrcError, LocalSrcProject, PathError},
    project::utils::is_urn_sysand,
};
#[cfg(feature = "filesystem")]
use semver::{Version, VersionReq};

/// Selects which dependency sources a sources enumeration should yield. Whether
/// the project's own sources are listed is controlled separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dependencies {
    /// No dependency sources.
    None,
    /// Dependency sources, excluding standard libraries.
    Deps,
    /// Dependency sources, including standard libraries.
    DepsStd,
    /// Only standard-library dependency sources.
    Std,
}

#[derive(Error, Debug)]
#[error("invalid dependencies mode `{0}`")]
pub struct DependenciesParseError(String);

impl TryFrom<&str> for Dependencies {
    type Error = DependenciesParseError;
    fn try_from(value: &str) -> Result<Self, Self::Error> {
        match value {
            "NONE" => Ok(Self::None),
            "DEPS" => Ok(Self::Deps),
            "DEPS_STD" => Ok(Self::DepsStd),
            "STD" => Ok(Self::Std),
            _ => Err(DependenciesParseError(value.to_owned())),
        }
    }
}

impl TryFrom<String> for Dependencies {
    type Error = DependenciesParseError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::try_from(value.as_str())
    }
}

#[derive(Error, Debug)]
pub enum SourcesError<ProjectError> {
    #[error(transparent)]
    Project(ProjectError),
    #[error(transparent)]
    Unlisted(UnlistedFiles),
}

/// Enumerates source files in a project (as relative Unix-paths under the project root).
/// Combine with `find_project_dependencies` or `enumerate_projects_lock` to get source files
/// of project usages (dependencies).
pub fn do_sources_project_no_deps<Pr: ProjectRead>(
    project: &Pr,
    include_index: bool,
) -> Result<Vec<Utf8UnixPathBuf>, SourcesError<Pr::Error>> {
    match project.get_project().map_err(SourcesError::Project)? {
        None => Ok(vec![]),
        Some(definition) => do_sources_definition(&definition, include_index),
    }
}

/// [`do_sources_project_no_deps`] for a project whose manifest is already
/// read as `definition`.
pub fn do_sources_definition<ProjectError>(
    definition: &ProjectDefinition,
    include_index: bool,
) -> Result<Vec<Utf8UnixPathBuf>, SourcesError<ProjectError>> {
    let json = match definition {
        ProjectDefinition::Toml(project) => {
            return Ok(project
                .sources()
                .map_err(SourcesError::Unlisted)?
                .iter()
                .cloned()
                .collect());
        }
        ProjectDefinition::Json(json) => json,
    };

    Ok(json
        .validated_meta()
        .source_paths(include_index)
        .into_iter()
        .collect())
}

#[cfg(feature = "filesystem")]
#[derive(Error, Debug)]
pub enum LocalSourcesError {
    #[error(transparent)]
    Project(LocalSrcError),
    #[error(transparent)]
    Path(#[from] PathError),
    #[error(transparent)]
    Unlisted(UnlistedFiles),
}

#[cfg(feature = "filesystem")]
impl From<SourcesError<LocalSrcError>> for LocalSourcesError {
    fn from(value: SourcesError<LocalSrcError>) -> Self {
        match value {
            SourcesError::Project(error) => Self::Project(error),
            SourcesError::Unlisted(error) => Self::Unlisted(error),
        }
    }
}

#[cfg(feature = "filesystem")]
/// Enumerates source files in a local project (as real paths in the filesystem).
/// Combine with `find_project_dependencies` or `enumerate_projects_lock` to get source files
/// of project usages (dependencies).
pub fn do_sources_local_src_project_no_deps(
    project: &LocalSrcProject,
    include_index: bool,
) -> Result<Vec<Utf8PathBuf>, LocalSourcesError> {
    let unix_sources = do_sources_project_no_deps(project, include_index)?;
    real_source_paths(project, &unix_sources)
}

#[cfg(feature = "filesystem")]
/// [`do_sources_local_src_project_no_deps`] for a project whose manifest is
/// already read as `definition`.
pub fn do_sources_local_src_definition(
    project: &LocalSrcProject,
    definition: &ProjectDefinition,
    include_index: bool,
) -> Result<Vec<Utf8PathBuf>, LocalSourcesError> {
    let unix_sources = do_sources_definition::<LocalSrcError>(definition, include_index)?;
    real_source_paths(project, &unix_sources)
}

/// The resolver the dependency enumeration solves with: the provided
/// projects first, then the environment.
pub type EnvSolverResolver<Env> =
    PriorityResolver<MemoryResolver<AcceptAll, InMemoryProject>, EnvResolver<Env>>;

/// The error of resolving dependencies in an environment.
pub type EnvSolverError<Env> = SolverError<EnvSolverResolver<Env>>;

/// Transitively resolves a list of usages (typically the usages of some project)
/// in an environment and enumerates the resolved projects together with their IRIs.
///
/// `provided_usages` are assumed to have been satisfied (including their dependencies)
/// and are not included in the returned list
fn solve_dependencies<Env: ReadEnvironment + Debug + 'static>(
    requested: Vec<InterchangeProjectUsage>,
    env: Env,
    provided_usages: &ProvidedProjects,
) -> Result<Vec<(Identifier, <Env as ReadEnvironment>::InterchangeProjectRead)>, EnvSolverError<Env>>
{
    let resolver = PriorityResolver::new(
        MemoryResolver {
            iri_predicate: AcceptAll {},
            projects: provided_usages.to_owned(),
        },
        EnvResolver { env },
    );

    // `base_path` does not matter here, since the resolver only looks in env
    let mut resolved = pubgrub::solve(requested, None, resolver)?;

    Ok(resolved
        .drain()
        .filter_map(|(iri, project)| match project {
            PriorityProject::HigherProject(_) => None,
            PriorityProject::LowerProject(project) => Some((iri, project)),
        })
        .collect())
}

/// Transitively resolve a list of usages (typically the usages of some project)
/// in an environment and enumerate the resolved projects.
///
/// `provided_usages` are assumed to have been satisfied (including their dependencies)
/// and are not included in the returned list
pub fn find_project_dependencies<Env: ReadEnvironment + Debug + 'static>(
    requested: Vec<InterchangeProjectUsage>,
    env: Env,
    provided_usages: &ProvidedProjects,
) -> Result<Vec<<Env as ReadEnvironment>::InterchangeProjectRead>, EnvSolverError<Env>> {
    Ok(solve_dependencies(requested, env, provided_usages)?
        .into_iter()
        .map(|(_, project)| project)
        .collect())
}

/// Resolves the dependencies of `requested` in `env` and returns the projects
/// selected by `dependencies`.
///
/// Standard libraries are identified via [`known_std_libs`]: [`Dependencies::Deps`]
/// excludes them, [`Dependencies::Std`] keeps only them and [`Dependencies::DepsStd`]
/// keeps everything. Returns an empty list for [`Dependencies::None`].
pub fn resolve_dependencies<Env: ReadEnvironment + Debug + 'static>(
    requested: Vec<InterchangeProjectUsage>,
    env: Env,
    dependencies: Dependencies,
) -> Result<Vec<<Env as ReadEnvironment>::InterchangeProjectRead>, EnvSolverError<Env>> {
    // No need to resolve dependencies if they are not gonna be used
    if dependencies == Dependencies::None {
        return Ok(Vec::new());
    }
    let std_libs = known_std_libs();

    // For `Deps` the standard libraries are treated as already provided so the
    // solver omits them; otherwise everything is resolved and filtered below.
    let empty = HashMap::default();
    let provided_iris = match dependencies {
        Dependencies::Deps => &std_libs,
        _ => &empty,
    };

    let resolved = solve_dependencies(requested, env, provided_iris)?;

    Ok(resolved
        .into_iter()
        .filter(|(iri, _)| match dependencies {
            Dependencies::Std => std_libs.contains_key(iri),
            // std_libs are already filtered out by `solve_dependencies`
            Dependencies::Deps | Dependencies::DepsStd => true,
            Dependencies::None => false,
        })
        .map(|(_, project)| project)
        .collect())
}

#[cfg(feature = "filesystem")]
#[derive(Error, Debug)]
pub enum SourcesEnvError {
    #[error(transparent)]
    EnvRead(#[from] LocalReadError),
    #[error(transparent)]
    ProjectRead(#[from] LocalSrcError),
    #[error("unable to find project `{project}`{} in local environment", version.as_ref().map_or_default(|vr| format!(" ({vr})")))]
    NotFound {
        project: Box<str>,
        version: Option<VersionReq>,
    },
    #[error("project `{0}` is missing project information")]
    MissingInfo(Box<str>),
    /// The publisher and name match more than one installed project after
    /// normalizing, and none of them is spelled exactly so. Each project is
    /// listed by its IRI, or by its spelling when its IRI is internal.
    #[error(
        "`{project}` matches more than one installed project: {}\n\
        spell the publisher and name exactly as one of them does, or name it by its IRI",
        matches.iter().map(|m| format!("`{m}`")).collect::<Vec<_>>().join(", ")
    )]
    Ambiguous {
        project: Box<str>,
        matches: Vec<String>,
    },
    #[error("project `{project}` has invalid metadata")]
    InvalidMetadata {
        project: Box<str>,
        source: InterchangeProjectValidationError,
    },
    #[error(transparent)]
    Sources(#[from] LocalSourcesError),
    #[error("failed to resolve dependencies of project `{project}`")]
    Dependencies {
        project: Box<str>,
        source: Box<EnvSolverError<LocalDirectoryEnvironment>>,
    },
}

/// Enumerates source files (as real paths in the filesystem) of `project`
/// installed in `env`, and (depending on `dependencies`) of its dependencies
/// installed in `env`. If `version` is given, the first installed version
/// matching it is used, otherwise the first installed version.
///
/// The project is looked up by the identifier it is installed under: the
/// IRI, or the publisher and name the environment records for it, matched
/// after normalizing both. When they match more than one project, the one
/// spelled exactly as given is used.
#[cfg(feature = "filesystem")]
pub fn do_sources_env(
    env: LocalDirectoryEnvironment,
    project: UsageRef<'_>,
    version: Option<&VersionReq>,
    no_own: bool,
    dependencies: Dependencies,
) -> Result<Vec<Utf8PathBuf>, SourcesEnvError> {
    let mut candidates = match project {
        UsageRef::Resource(iri) => env.candidate_projects(Identifier::from_iri(&iri))?,
        UsageRef::Typed(publisher, name) => installed_as_spelled(&env, publisher, name)?,
    }
    .into_iter();

    // The manifest a version constraint had to read, kept.
    let found = match version {
        None => candidates.next().map(|candidate| (candidate, None)),
        Some(vr) => loop {
            let Some(candidate) = candidates.next() else {
                break None;
            };
            // Projects with non-semver versions cannot match the constraint
            if let Some(definition) = candidate.get_project()? {
                match Version::parse(&definition.version()) {
                    Ok(v) if vr.matches(&v) => break Some((candidate, Some(definition))),
                    Ok(_) => {}
                    Err(e) => log::debug!(
                        "ignoring env project `{}` because it has invalid semver version:\n{e}",
                        definition.name()
                    ),
                }
            }
        },
    };
    let Some((installed, definition)) = found else {
        return Err(SourcesEnvError::NotFound {
            project: project.to_string().into(),
            version: version.cloned(),
        });
    };
    let definition = match definition {
        Some(definition) => definition,
        None => installed
            .get_project()?
            .ok_or_else(|| SourcesEnvError::MissingInfo(project.to_string().into()))?,
    };

    let mut result = vec![];
    if !no_own {
        result.extend(do_sources_local_src_definition(
            &installed,
            &definition,
            true,
        )?);
    }

    if dependencies != Dependencies::None {
        let usages = definition
            .usages()
            .iter()
            .map(InterchangeProjectUsageRaw::validate)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|source| SourcesEnvError::InvalidMetadata {
                project: project.to_string().into(),
                source,
            })?;
        let deps = resolve_dependencies(usages, env, dependencies).map_err(|e| {
            SourcesEnvError::Dependencies {
                project: project.to_string().into(),
                source: Box::new(e),
            }
        })?;
        for dep in deps {
            result.extend(do_sources_local_src_project_no_deps(&dep, true)?);
        }
    }

    Ok(result)
}

/// The installed versions of the project spelled `publisher`/`name`, as
/// [`do_sources_env`] looks it up.
#[cfg(feature = "filesystem")]
fn installed_as_spelled(
    env: &LocalDirectoryEnvironment,
    publisher: &ProjectPublisher,
    name: &ProjectName,
) -> Result<Vec<LocalSrcProject>, SourcesEnvError> {
    // Each matching project, by the key that tells projects apart (its
    // canonical identifier, or the path of an editable project without
    // one), with its spelling and installed versions.
    let mut projects: Vec<(&str, String, Vec<&EnvProject>)> = Vec::new();
    for entry in env.projects() {
        let Some(entry_publisher) = &entry.publisher else {
            continue;
        };
        if entry_publisher.normalized() != publisher.normalized()
            || entry.name.normalized() != name.normalized()
        {
            continue;
        }
        let key = entry
            .identifiers
            .first()
            .map_or(entry.path.as_str(), String::as_str);
        match projects.iter_mut().find(|(k, _, _)| *k == key) {
            Some((_, _, versions)) => versions.push(entry),
            None => projects.push((
                key,
                format!("{entry_publisher}/{}", entry.name),
                vec![entry],
            )),
        }
    }

    let requested = format!("{publisher}/{name}");
    let exact = |(_, spelling, _): &(&str, String, Vec<&EnvProject>)| *spelling == requested;
    if projects.len() > 1 {
        if projects.iter().filter(|project| exact(project)).count() == 1 {
            projects.retain(exact);
        } else {
            return Err(SourcesEnvError::Ambiguous {
                project: requested.into(),
                matches: projects
                    .into_iter()
                    .map(|(key, spelling, _)| {
                        if is_urn_sysand(key) {
                            spelling
                        } else {
                            key.to_owned()
                        }
                    })
                    .collect(),
            });
        }
    }
    projects
        .into_iter()
        .flat_map(|(_, _, versions)| versions)
        .map(|entry| {
            env.get_project_storage(entry)
                .map_err(SourcesEnvError::from)
        })
        .collect()
}

#[cfg(feature = "filesystem")]
fn real_source_paths(
    project: &LocalSrcProject,
    unix_sources: &[Utf8UnixPathBuf],
) -> Result<Vec<Utf8PathBuf>, LocalSourcesError> {
    let sources: Result<Vec<_>, _> = unix_sources
        .iter()
        .map(|path| project.get_source_path(path))
        .collect();

    Ok(sources?)
}
