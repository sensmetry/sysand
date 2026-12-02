// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

use std::sync::Arc;

use camino::{Utf8Path, Utf8PathBuf};
use fluent_uri::Iri;
use pyo3::{
    exceptions::{
        PyFileExistsError, PyFileNotFoundError, PyIOError, PyNotImplementedError, PyRuntimeError,
        PyTypeError, PyValueError,
    },
    prelude::*,
    types::PyDict,
};
use semver::Version;
use sysand::{
    CliAuthPolicy,
    cli::{AddProjectLocatorArgs, ResolutionOptions},
    commands::{
        add::command_add,
        info::usage_resolver,
        init::{InitArgs, InitFailure, init_project},
        lock::{LockFailure, resolve_lock},
        migrate::command_migrate,
        sync::{
            CliSyncError, CommandSyncError, SyncContextError, existing_lockfile,
            get_or_create_lockfile, sync_context,
        },
    },
    get_overrides, http_options_from_env, standard_auth_policy, sync_lock_mode,
};
use sysand_core::{
    auth::{GlobMapResult, StandardHTTPAuthenticationBuilder},
    build::{KParBuildError, KparCompressionMethod, do_build_kpar},
    cancel::{Cancellable, CancellationToken},
    commands::{
        env::{
            EnvError, EnvInstallError, EnvInstallPathError, do_env_install_path, do_env_local_dir,
        },
        init::{GivenProject, ProjectKind},
        lock::{LockError, LockProjectError},
        sync::SyncOutcome,
    },
    config::{
        Config,
        local_fs::{load_configs, read_config},
    },
    context::{EditError, ManifestStep, ProjectContext},
    context_discovery::{ContextError, ContextOptions, discover_context},
    discover::{Ancestry, Seek},
    env::{
        DEFAULT_ENV_NAME, PutProjectError, ReadEnvironment,
        any_index::AnyIndexError,
        discovery::DiscoveryError,
        index::{HttpFetchError, IndexEnvironmentError},
        local_directory::{
            LocalDirectoryEnvironment, LocalWriteError, METADATA_PATH,
            metadata::{
                EnvMetadataError, EnvProject, EnvProjectChecksum, ParseError as EnvParseError,
            },
        },
        local_index::LocalIndexError,
        null::NullEnvironment,
        utils::{CloneError, ErrorBound},
    },
    exclude::ExcludeFiles,
    include::IncludeFiles,
    index_location::IndexSource,
    info::{InfoError, InfoProjectError, do_info_project, do_info_usage},
    init::InitError,
    lock::{
        CURRENT_LOCK_VERSION, Lockfile, LockfileError, ParseError as LockParseError,
        Project as LockedProject, VersionError,
    },
    manifest::MODEL_TOML_FILE,
    model::{
        IndexName, IndexPublisher, InterchangeProjectChecksumRaw, InterchangeProjectInfoRaw,
        InterchangeProjectMetadataRaw, InterchangeProjectUsage, InterchangeProjectUsageRaw,
        InterchangeProjectValidationError, PROJECT_JSON_FILE, ProjectFieldError, ProjectName,
        ProjectPublisher, UsageRef, parse_index_usage_spelling,
    },
    project::{
        ProjectDefinition,
        local_src::{LocalSrcError, LocalSrcProject},
        memory::InMemoryProject,
        utils::{Identifier, wrapfs},
    },
    redact::{HttpFailure, RedactedUrl},
    remove::{RemoveError, RemoveUsage},
    resolve::{
        ResolutionInfo, ResolveRead, combined::CombinedResolverError,
        net_utils::create_reqwest_client_with, priority::PriorityError, standard::StandardResolver,
    },
    root::do_root,
    solve::pubgrub::SolveConflict,
    sources::{
        Dependencies, SourcesEnvError, do_sources_env, do_sources_local_src_definition,
        do_sources_local_src_project_no_deps, resolve_dependencies,
    },
    usage::{ConstraintChange, SetUsageConstraint, UsageTarget},
    utils::ProvidedProjects,
    utils::format_err,
    versions::do_versions,
    workspace::model_toml::{self, Selector},
    workspace_lock::{LockError as WorkspaceLockError, LockMode, WorkspaceLock},
};
use typed_path::Utf8UnixPathBuf;

#[pyfunction(name = "_run_cli")]
fn run_cli(py: Python<'_>, args: Vec<String>) -> u8 {
    // The CLI can run for seconds and talk to the network; holding the GIL
    // would block every other Python thread meanwhile, including an HTTP
    // server the CLI is talking to.
    py.detach(|| run_cli_blocking(args))
}

fn run_cli_blocking(args: Vec<String>) -> u8 {
    // CMD and PowerShell leave glob patterns to the program
    sysand::lib_main_with(
        sysand::expand_globs(args),
        sysand::ProcessOwnership::Embedded,
    )
}

/// Clap's long help for the command `args` names, as a string.
///
/// For an embedding CLI that needs help text as a string: clap writes to the
/// process's file descriptors, which a Python stream redirect of
/// `sys.stdout`/`sys.stderr` does not capture. `prog` is the program name to
/// spell in usage lines.
///
/// Unparsable arguments give clap's error text, not an exception.
#[pyfunction(name = "_render_long_help")]
#[pyo3(
    signature = (prog, args),
)]
fn render_long_help(prog: &str, args: Vec<String>) -> String {
    sysand::render_long_help(prog, args)
}

/// `sysand migrate`, as the CLI runs it.
///
/// Every failure arrives as one `anyhow::Error`, and so as one
/// `ProjectError`: migrate's failures are a list of diagnostics, which
/// has no variant structure to map onto Python exceptions the way
/// `init`'s do.
#[pyfunction(name = "do_migrate_py")]
#[pyo3(
    signature = (path, publisher, metamodel, allow_dirty, allow_no_vcs, resolution, auth=None),
)]
fn do_migrate_py(
    py: Python,
    path: String,
    publisher: Option<String>,
    metamodel: Option<String>,
    allow_dirty: bool,
    allow_no_vcs: bool,
    resolution: ResolutionSpec,
    auth: Option<AuthSpec>,
) -> PyResult<()> {
    common_init();

    // `py.detach`: the resolver stack is `!Send`.
    py.detach(|| {
        let auth = auth.unwrap_or_default();
        let path = Utf8PathBuf::from(path);
        // `Scope::Project`: an unlisted json project under a workspace
        // root is the one a user most wants to migrate.
        let ctx = project_context(&path, Scope::Project, |_| None)?;
        let config = config_for(&resolution, &ctx.config_root)?;
        let Transport {
            client,
            runtime,
            auth_policy,
        } = transport(&auth)?;

        command_migrate(
            Some(path),
            publisher,
            metamodel,
            allow_dirty,
            allow_no_vcs,
            resolution_options(&resolution)?,
            // A path is always given, so the workspace-root message is unused.
            false,
            &config,
            &ctx,
            client,
            runtime,
            auth_policy,
        )
        .map_err(|e| ProjectError::new_err(format!("{e:#}")))
    })
}

#[pyfunction(name = "do_init_py_local_file")]
#[pyo3(
    signature = (name, publisher, version, path, metamodel, kind, license=None),
)]
fn do_init_py_local_file(
    name: String,
    publisher: String,
    version: String,
    path: String,
    metamodel: String,
    kind: &str,
    license: Option<String>,
) -> PyResult<()> {
    let kind = match kind {
        "model-toml" => ProjectKind::ModelToml,
        "project-json" => ProjectKind::ProjectJson,
        other => {
            return Err(PyValueError::new_err(format!(
                "`{other}` is not a project kind;\nit is `model-toml` or `project-json`"
            )));
        }
    };
    // Initialize logger in each function independently to avoid setting up a
    // logger before `run_cli()` is called (CLI sets up its own logger). This
    // can't be put into pymodule definition, since importing any part of the
    // library from python runs it, and an embedder whose CLI is a Python
    // entry point imports this module before it can reach `_run_cli` at all.
    // When the order does go the other way, `_run_cli` passes
    // `ProcessOwnership::Embedded` and the CLI keeps the level without
    // complaining about the formatting.
    common_init();

    // In a workspace the project is checked with it and appended to
    // `members` before anything is written.
    let given = GivenProject::parse(name, publisher, version, license, metamodel)
        .map_err(init_error_to_pyerr)?;
    let mut ctx = init_context(Utf8Path::new(&path))?;
    let target = ctx.current_directory.clone();
    init_project(
        &mut ctx,
        &target,
        InitArgs {
            name: given.name,
            publisher: Some(given.publisher),
            version: Some(given.version),
            license: given.license,
            metamodel: Some(given.metamodel),
            kind,
        },
    )
    .map_err(|failure| match failure {
        InitFailure::Init(err) => init_error_to_pyerr(err),
        InitFailure::Refused(err) => ProjectError::new_err(format!("{err:#}")),
        InitFailure::JsonNeeds(key) => PyValueError::new_err(format!(
            "`{key}` is required for `ProjectKind.PROJECT_JSON`: a json project cannot inherit it"
        )),
    })
}

/// The exception for a failure to create a project.
fn init_error_to_pyerr(err: InitError<LocalSrcError>) -> PyErr {
    let e = format_err(&err);
    match err {
        InitError::Identifier(..) | InitError::ProjectField(..) => PyValueError::new_err(e),
        InitError::Manifest(..) | InitError::Validation(..) => PyRuntimeError::new_err(e),
        InitError::SemVerParse(..)
        | InitError::SPDXLicenseParse(..)
        | InitError::Metamodel(..)
        | InitError::Missing(..)
        | InitError::AmbiguousGroup { key: _, groups: _ }
        | InitError::JsonSysideMetamodel(..) => PyValueError::new_err(e),
        InitError::Project(err) => match err {
            LocalSrcError::AlreadyExists(_) => PyFileExistsError::new_err(e),
            LocalSrcError::Io(_) | LocalSrcError::Path(_) => PyIOError::new_err(e),
            LocalSrcError::Serialize(_)
            | LocalSrcError::ImpossibleRelativePath(_)
            | LocalSrcError::Deserialize(_)
            | LocalSrcError::Format { dir: _, problem: _ } => PyValueError::new_err(e),
            LocalSrcError::MissingMeta | LocalSrcError::MissingInfoMeta { missing: _ } => {
                PyFileNotFoundError::new_err(e)
            }
        },
    }
}

#[pyfunction(name = "do_env_py_local_dir")]
#[pyo3(
    signature = (path),
)]
fn do_env_py_local_dir(path: String) -> PyResult<()> {
    common_init();

    // `path` is the `.sysand` directory itself; the workspace it belongs
    // to is its parent, and creating it is a write under that lock.
    let path = Utf8Path::new(&path);
    let root = path
        .parent()
        .map_or_else(|| Utf8PathBuf::from("."), Utf8Path::to_path_buf);
    let _lock =
        WorkspaceLock::try_acquire(&root, LockMode::Exclusive).map_err(|err| match err {
            WorkspaceLockError::Held { root: _ } => PyLockHeldError::new_err(format_err(err)),
            WorkspaceLockError::Io(_) => PyIOError::new_err(format_err(err)),
        })?;
    do_env_local_dir(path).map_err(|err| {
        let e = format_err(&err);
        match err {
            EnvError::AlreadyExists(_) => PyFileExistsError::new_err(e),
            EnvError::Write(werr) => match werr {
                LocalWriteError::AlreadyExists(_) => PyFileExistsError::new_err(e),
                LocalWriteError::Deserialize(_)
                | LocalWriteError::Format(_)
                | LocalWriteError::Path(_)
                | LocalWriteError::Serialize(_)
                | LocalWriteError::ImpossibleRelativePath(_)
                | LocalWriteError::ProjectNotFound(_)
                | LocalWriteError::OverwriteNotInstalled {
                    identifier: _,
                    version: _,
                    kind: _,
                }
                | LocalWriteError::RemoveNotInstalled {
                    identifier: _,
                    version: _,
                    kind: _,
                } => PyValueError::new_err(e),
                LocalWriteError::Io(_)
                | LocalWriteError::TryMove(_)
                | LocalWriteError::LocalRead(_)
                | LocalWriteError::AddProject(_) => PyIOError::new_err(e),
                LocalWriteError::MissingMeta | LocalWriteError::MissingInfoMeta => {
                    PyFileNotFoundError::new_err(e)
                }
            },
        }
    })?;

    Ok(())
}

#[pyfunction(name = "do_info_py_path")]
#[pyo3(
    signature = (path),
)]
fn do_info_py_path(
    path: String,
) -> PyResult<(InterchangeProjectInfoRaw, InterchangeProjectMetadataRaw)> {
    common_init();

    let ctx = project_context_at(Utf8Path::new(&path), Scope::Workspace, |_| None)?;
    let project = ctx
        .current_project()
        .expect("BUG: the context of a project root holds the project");

    match do_info_project(project) {
        Ok(definition) => definition
            .into_json_documents()
            .map_err(|e| PyNotImplementedError::new_err(format_err(e))),
        Err(e @ (InfoProjectError::MissingProject | InfoProjectError::InvalidProject(..))) => {
            Err(PyRuntimeError::new_err(format_err(e)))
        }
    }
}

/// Pure configuration of an authentication policy, as `AuthPolicy._spec()`
/// emits it. The Rust policy is built per call, inside `py.detach`.
#[derive(FromPyObject, Debug)]
#[pyo3(from_item_all)]
struct AuthSpec {
    kind: String,
    #[pyo3(default)]
    keyring: bool,
    #[pyo3(default)]
    url_glob: Option<String>,
    #[pyo3(default)]
    secret: Option<String>,
    #[pyo3(default)]
    username: Option<String>,
    #[pyo3(default)]
    label: Option<String>,
}

impl Default for AuthSpec {
    fn default() -> Self {
        Self {
            kind: "none".to_owned(),
            keyring: false,
            url_glob: None,
            secret: None,
            username: None,
            label: None,
        }
    }
}

/// Pure configuration of index resolution, as `Resolution._spec()` emits
/// it; mirrors the CLI's `ResolutionOptions`.
#[derive(FromPyObject, Debug)]
#[pyo3(from_item_all)]
struct ResolutionSpec {
    #[pyo3(default)]
    index: Vec<String>,
    #[pyo3(default)]
    default_index: Vec<String>,
    use_index: bool,
    #[pyo3(default)]
    include_std: bool,
    use_config: bool,
    #[pyo3(default)]
    config_file: Option<String>,
}

/// Every `AuthPolicy` variant becomes the same concrete policy type as the
/// CLI's, so the resolver stack is monomorphised once. `none()` is an
/// empty credential map, which behaves as unauthenticated.
fn build_auth_policy(spec: &AuthSpec) -> PyResult<Arc<CliAuthPolicy>> {
    let policy = match spec.kind.as_str() {
        "none" => CliAuthPolicy::without_store(
            StandardHTTPAuthenticationBuilder::new()
                .build()
                .map_err(|e| PyAuthError::new_err(format_err(e)))?,
        ),
        "env" => {
            standard_auth_policy(spec.keyring).map_err(|e| PyAuthError::new_err(format_err(&*e)))?
        }
        "bearer" | "basic" => {
            let missing = || PyValueError::new_err("incomplete AuthPolicy specification");
            let url_glob = spec.url_glob.as_deref().ok_or_else(missing)?;
            let secret = spec.secret.as_deref().ok_or_else(missing)?;
            let mut builder = StandardHTTPAuthenticationBuilder::new();
            if spec.kind == "bearer" {
                builder.add_bearer_auth(
                    url_glob,
                    secret,
                    spec.label.as_deref().unwrap_or("python"),
                );
            } else {
                let username = spec.username.as_deref().ok_or_else(missing)?;
                builder.add_basic_auth(url_glob, username, secret);
            }
            CliAuthPolicy::without_store(builder.build().map_err(|e| {
                PyValueError::new_err(format!("invalid URL glob `{url_glob}`: {e}"))
            })?)
        }
        other => {
            return Err(PyValueError::new_err(format!(
                "unknown AuthPolicy kind `{other}`"
            )));
        }
    };
    Ok(Arc::new(policy))
}

fn parse_index_locations(urls: &[String]) -> PyResult<Vec<IndexSource>> {
    urls.iter()
        .map(|url| IndexSource::parse(url).map_err(|e| PyValueError::new_err(format_err(e))))
        .collect()
}

type StandardResolverError = <StandardResolver<CliAuthPolicy> as ResolveRead>::Error;

/// What to tell the user about an HTTP 401/403 from `url`, given the
/// policy that was in force. Never includes a secret.
fn auth_hint(auth: &AuthSpec, policy: &CliAuthPolicy, url: &RedactedUrl) -> String {
    match auth.kind.as_str() {
        "none" => format!(
            "no credentials were configured for `{url}`;\n\
            pass `auth=AuthPolicy.bearer(...)`, `AuthPolicy.basic(...)` or `AuthPolicy.from_env()`"
        ),
        "bearer" | "basic" => {
            let glob = auth.url_glob.as_deref().unwrap_or("");
            format!(
                "the {} credential for URL glob `{glob}`\n\
                was rejected by, or does not match, `{url}`",
                auth.kind
            )
        }
        _ => match policy.env_policy().publish_bearer_auth_map() {
            Ok(map) => match map.lookup(url.unredacted().as_str()) {
                GlobMapResult::Found(entry) => format!(
                    "the bearer token in `SYSAND_CRED_{label}_BEARER_TOKEN` (URL glob\n\
                     `SYSAND_CRED_{label}`) was rejected by `{url}`",
                    label = entry.label
                ),
                GlobMapResult::NotFound => {
                    format!("no `SYSAND_CRED_*` bearer token matches `{url}`")
                }
                GlobMapResult::Ambiguous(entries) => format!(
                    "several `SYSAND_CRED_*` URL globs match `{url}`:\n{}",
                    entries
                        .iter()
                        .map(|(_, e)| format!("`SYSAND_CRED_{}`", e.label))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            },
            // any failure to use the credentials is reported as a rejection
            // ast-grep-ignore: empty-err-arm
            Err(_) => format!("credentials from `SYSAND_CRED_*` were rejected by `{url}`"),
        },
    }
}

/// Typed exception for a failed `info`. The resolver's error type is known
/// statically, so this matches variants rather than walking `source()`
/// (the `transparent` wrappers in between would collapse that chain).
fn info_error_to_pyerr<OverrideError: ErrorBound>(
    err: InfoError<PriorityError<OverrideError, StandardResolverError>>,
    auth: &AuthSpec,
    policy: &CliAuthPolicy,
) -> PyErr {
    let message = format_err(&err);
    match &err {
        InfoError::NotFound {
            usage: _,
            reason: _,
        } => PyNotFoundError::new_err(message),
        InfoError::Resolution(PriorityError::Lower(inner)) => {
            combined_error_to_pyerr(inner, message, auth, policy)
        }
        _ => PyResolutionError::new_err(message),
    }
}

fn combined_error_to_pyerr<F, L, R>(
    err: &CombinedResolverError<F, L, R, Cancellable<AnyIndexError>>,
    message: String,
    auth: &AuthSpec,
    policy: &CliAuthPolicy,
) -> PyErr {
    match err {
        // The binding hands out no token, so a cancelled bridge cannot
        // happen here; the variant is still mapped.
        CombinedResolverError::Index(Cancellable::Cancelled(_)) => {
            PyResolutionError::new_err(message)
        }
        CombinedResolverError::Index(Cancellable::Inner(AnyIndexError::Remote(
            IndexEnvironmentError::Discovery(DiscoveryError::Fetch(fetch))
            | IndexEnvironmentError::Fetch(fetch),
        ))) => match fetch {
            HttpFetchError::Http(HttpFailure::BadHttpStatus { url, status })
                if matches!(status.as_u16(), 401 | 403) =>
            {
                PyAuthError::new_err(format!(
                    "{message}\n  {}",
                    auth_hint(auth, policy, url.requested())
                ))
            }
            // Connection-level failures are not the index's fault.
            HttpFetchError::Http(HttpFailure::Request { url: _, source: _ }) => {
                PyResolutionError::new_err(message)
            }
            _ => PyIndexProtocolError::new_err(message),
        },
        // A filesystem index that cannot be reached or is not an index
        // at all is the caller's configuration, like a refused
        // connection; a directory that is an index but breaks the
        // protocol's rules is malformed, like a bad `versions.json`.
        CombinedResolverError::Index(Cancellable::Inner(AnyIndexError::Filesystem(
            LocalIndexError::NotAnIndex { path: _ }
            | LocalIndexError::NotADirectory { path: _ }
            | LocalIndexError::Io(_),
        ))) => PyResolutionError::new_err(message),
        CombinedResolverError::Index(_) => PyIndexProtocolError::new_err(message),
        _ => PyResolutionError::new_err(message),
    }
}

/// What a resolving call needs besides its context.
struct Transport {
    client: reqwest_middleware::ClientWithMiddleware,
    runtime: Arc<tokio::runtime::Runtime>,
    auth_policy: Arc<CliAuthPolicy>,
}

/// The CLI's HTTP client, a current-thread runtime, and the policy `auth`
/// builds.
fn transport(auth: &AuthSpec) -> PyResult<Transport> {
    Ok(Transport {
        client: http_client()?,
        runtime: Arc::new(sysand_core::cancel::current_thread_runtime()?),
        auth_policy: build_auth_policy(auth)?,
    })
}

/// The HTTP client the CLI would use, with timeouts and retries from the
/// same `SYSAND_HTTP_*` variables.
fn http_client() -> PyResult<reqwest_middleware::ClientWithMiddleware> {
    let options = http_options_from_env().map_err(|e| PyValueError::new_err(format_err(&*e)))?;
    create_reqwest_client_with(options).map_err(|e| PyRuntimeError::new_err(format_err(e)))
}

/// The resolver stack `info` and `versions` use, built as the CLI's `info`
/// builds it from `start`: the enclosing project's (or workspace's)
/// `.sysand` environment, the overrides and indexes of the configuration,
/// and the authentication policy. Must run inside `py.detach` (the stack is
/// `!Send`).
fn cli_resolver_for(
    start: &Utf8Path,
    resolution: &ResolutionSpec,
    auth: &AuthSpec,
) -> PyResult<(
    impl ResolveRead<Error = PriorityError<impl ErrorBound, StandardResolverError>>,
    Arc<CliAuthPolicy>,
)> {
    // The environment is the workspace's when the directory is inside one,
    // and the configuration the workspace root's
    let ctx = project_context(start, Scope::Any, |_| None)?;

    let config = config_for(resolution, &ctx.config_root)?;
    let index_urls = resolution_options(resolution)?.index_urls(&config);
    let Transport {
        client,
        runtime,
        auth_policy,
    } = transport(auth)?;
    let overrides = get_overrides(&config, &ctx, &client, runtime.clone(), auth_policy.clone())
        .map_err(|e| ProjectError::new_err(format_err(&*e)))?;
    let resolver = usage_resolver(
        overrides,
        ctx.env,
        client,
        index_urls,
        runtime,
        auth_policy.clone(),
        ctx.cancellation,
    );
    Ok((resolver, auth_policy))
}

fn parse_iri(iri: String) -> PyResult<Iri<String>> {
    Iri::parse(iri)
        .map_err(|(e, input)| PyValueError::new_err(format!("invalid IRI `{input}`: {e}")))
}

/// The project an `info` or `versions` call names: the project `iri`
/// identifies, or the index usage of `publisher`/`name`, which any version
/// satisfies. Raises `TypeError` unless exactly one of `iri` and `publisher`
/// with `name` is given, and `ValueError` when the one given is not valid
fn lookup_resolution(
    function: &str,
    iri: Option<String>,
    publisher: Option<String>,
    name: Option<String>,
) -> PyResult<ResolutionInfo> {
    Ok(match NamedRaw::select(function, iri, publisher, name)? {
        NamedRaw::Iri(iri) => ResolutionInfo::iri(parse_iri(iri)?),
        NamedRaw::PublisherName { publisher, name } => {
            let (publisher, name) = parse_index_usage_spelling(&publisher, &name)
                .map_err(|e| PyValueError::new_err(format_err(e)))?;
            ResolutionInfo::new(
                InterchangeProjectUsage::Index {
                    publisher,
                    name,
                    version_constraint: semver::VersionReq::STAR,
                },
                None,
            )
        }
    })
}

#[pyfunction(name = "do_info_py")]
#[pyo3(
    signature = (path, iri, publisher, name, resolution, auth),
)]
fn do_info_py(
    py: Python,
    path: String,
    iri: Option<String>,
    publisher: Option<String>,
    name: Option<String>,
    resolution: ResolutionSpec,
    auth: Option<AuthSpec>,
) -> PyResult<(InterchangeProjectInfoRaw, InterchangeProjectMetadataRaw)> {
    common_init();

    let resolve = lookup_resolution("info", iri, publisher, name)?;
    py.detach(|| {
        let auth = auth.unwrap_or_default();
        let (resolver, auth_policy) = cli_resolver_for(Utf8Path::new(&path), &resolution, &auth)?;
        do_info_usage(resolve, &resolver)
            .map_err(|e| info_error_to_pyerr(e, &auth, &auth_policy))?
            .0
            .into_json_documents()
            .map_err(|e| PyNotImplementedError::new_err(format_err(e)))
    })
}

/// `(identifier, versions highest first, ignored non-semver strings)`.
#[pyfunction(name = "do_versions_py")]
#[pyo3(
    signature = (path, iri, publisher, name, resolution, auth),
)]
fn do_versions_py(
    py: Python,
    path: String,
    iri: Option<String>,
    publisher: Option<String>,
    name: Option<String>,
    resolution: ResolutionSpec,
    auth: Option<AuthSpec>,
) -> PyResult<(String, Vec<String>, Vec<String>)> {
    common_init();

    let resolve = lookup_resolution("versions", iri, publisher, name)?;
    py.detach(|| {
        let auth = auth.unwrap_or_default();
        let (resolver, auth_policy) = cli_resolver_for(Utf8Path::new(&path), &resolution, &auth)?;
        let identifier = resolve.id().into_string();
        let listing = do_versions(resolve, &resolver)
            .map_err(|e| info_error_to_pyerr(e, &auth, &auth_policy))?;
        Ok((
            identifier,
            listing.versions.iter().map(Version::to_string).collect(),
            listing.ignored,
        ))
    })
}

/// A project the caller provides itself, as `ProvidedProject` dicts arrive.
#[derive(FromPyObject)]
#[pyo3(from_item_all)]
struct ProvidedSpec {
    #[pyo3(default)]
    iri: Option<String>,
    info: InterchangeProjectInfoRaw,
    meta: InterchangeProjectMetadataRaw,
}

impl ProvidedSpec {
    /// The identifier of `iri`, or else of the publisher and name in `info`.
    /// Raises `ValueError` when the one used is not valid
    fn identifier(&self) -> PyResult<Identifier> {
        if let Some(iri) = &self.iri {
            return Ok(Identifier::from_iri_owned(parse_iri(iri.clone())?));
        }
        let Some(publisher) = &self.info.publisher else {
            return Err(PyValueError::new_err(format!(
                "provided project `{}` declares no publisher; give it an `iri`",
                self.info.name
            )));
        };
        let (publisher, name) = Named::project_spelling(
            publisher.clone(),
            self.info.name.clone(),
            PyValueError::new_err,
        )?;
        Ok(Identifier::from_project(&publisher, &name))
    }
}

fn provided_projects(specs: Vec<ProvidedSpec>) -> PyResult<ProvidedProjects> {
    let mut provided = ProvidedProjects::default();
    for spec in specs {
        let identifier = spec.identifier()?;
        provided
            .entry(identifier)
            .or_default()
            .push(InMemoryProject::from_info_meta(spec.info, spec.meta));
    }
    Ok(provided)
}

/// Whether an entry point acts on the workspace a path sits in.
///
/// The answer differs per command: `lock` acts on the whole workspace,
/// while `migrate` does not: an unlisted json project under a workspace
/// root is the one a user wants to migrate.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// The enclosing workspace, when the path is in one: its lockfile,
    /// its `.sysand`, its configuration.
    Workspace,
    /// The project alone, whatever it sits inside.
    Project,
    /// [`Scope::Workspace`], from a directory that need not be inside a
    /// project.
    Any,
}

/// The CLI's view of where a call runs (see [`discover_context`]): the
/// enclosing project and, under [`Scope::Workspace`], the workspace it
/// belongs to. `lock` is given the state root and picks the advisory lock
/// to take there, fail-fast: an embedder retries itself.
///
/// Fails when `start` is not inside a project *and* is not a workspace
/// root, except under [`Scope::Any`]. `start` is where discovery starts, as
/// the working directory is for the CLI.
fn project_context(
    start: &Utf8Path,
    scope: Scope,
    lock: impl FnOnce(&Utf8Path) -> Option<LockMode>,
) -> PyResult<ProjectContext> {
    let cwd = wrapfs::canonicalize(start).map_err(|e| ProjectError::new_err(format_err(e)))?;
    match discover_context(
        cwd,
        ContextOptions {
            consults_workspace: scope != Scope::Project,
            selector: Selector::Current,
            needs_a_member: false,
            needs_a_project: scope != Scope::Any,
            lock_wait: None,
            cancellation: CancellationToken::new(),
        },
        lock,
    ) {
        Ok(discovered) => Ok(discovered.ctx),
        Err(err) => Err(context_error_to_pyerr(err)),
    }
}

/// The context `init` creates a project in: `start` need not exist yet.
fn init_context(start: &Utf8Path) -> PyResult<ProjectContext> {
    let start = wrapfs::absolute(start).map_err(|e| ProjectError::new_err(format_err(e)))?;
    match discover_context(
        start,
        ContextOptions {
            consults_workspace: true,
            selector: Selector::Current,
            needs_a_member: false,
            needs_a_project: false,
            lock_wait: None,
            cancellation: CancellationToken::new(),
        },
        |_| None,
    ) {
        Ok(discovered) => Ok(discovered.ctx),
        Err(err) => Err(context_error_to_pyerr(err)),
    }
}

/// [`project_context`] for a call that acts on the project whose root is
/// `path`: a `path` inside a project, or in none, is refused.
fn project_context_at(
    path: &Utf8Path,
    scope: Scope,
    lock: impl FnOnce(&Utf8Path) -> Option<LockMode>,
) -> PyResult<ProjectContext> {
    let ctx = project_context(path, scope, lock)?;
    let to_err = |e| ProjectError::new_err(format_err(e));
    let canonical = wrapfs::canonicalize(path).map_err(to_err)?;
    match ctx.project_root() {
        Some(root) if wrapfs::canonicalize(&root).map_err(to_err)? == canonical => Ok(ctx),
        Some(_) | None => Err(ProjectError::new_err(format!(
            "`{path}` is not the root of a project"
        ))),
    }
}

/// A held workspace lock is a `LockHeldError`, failing to take one an
/// `OSError`, and an unreadable `.sysand` an `EnvError`; anything else is
/// a `ProjectError`.
fn context_error_to_pyerr(err: ContextError) -> PyErr {
    let message = format_err(&err);
    match err {
        ContextError::Environment(err) => env_error(&err),
        ContextError::Lock(WorkspaceLockError::Held { root: _ }) => {
            PyLockHeldError::new_err(message)
        }
        ContextError::Lock(WorkspaceLockError::Io(_)) => PyIOError::new_err(message),
        ContextError::Fs(_)
        | ContextError::Workspace(_)
        | ContextError::Load(_)
        | ContextError::Select(_)
        | ContextError::Project(_)
        | ContextError::ForeignLock(_)
        | ContextError::NotInProject(_)
        | ContextError::MemberNeedsWorkspace {
            selector: _,
            cwd: _,
        } => ProjectError::new_err(message),
    }
}

fn resolution_options(spec: &ResolutionSpec) -> PyResult<ResolutionOptions> {
    Ok(ResolutionOptions {
        index: parse_index_locations(&spec.index)?,
        default_index: parse_index_locations(&spec.default_index)?,
        no_index: !spec.use_index,
        include_std: spec.include_std,
    })
}

/// The CLI's configuration merge: the named `config_file` first, then, with
/// `use_config`, the user's and the project's configuration files.
fn config_for(spec: &ResolutionSpec, project_root: &Utf8Path) -> PyResult<Config> {
    let to_err = |e| ProjectError::new_err(format_err(e));
    let mut config = match &spec.config_file {
        Some(path) => read_config(path).map_err(to_err)?,
        None => Config::default(),
    };
    if spec.use_config {
        config.merge(load_configs(project_root).map_err(to_err)?);
    }
    Ok(config)
}

/// A failure computed without the GIL, turned into a Python exception once
/// the thread is attached again (the typed classes take keyword arguments
/// that `new_err` cannot pass).
enum Failure {
    Py(PyErr),
    Solve {
        message: String,
        report: String,
        kind: &'static str,
        conflicts: Vec<SolveConflict>,
    },
    /// The lockfile write itself failed after a successful solve.
    Wrote(String),
    /// `sync` failed part-way; `partial` is what it had done. Boxed: the
    /// outcome carries several lists, and the enum travels in `Result`s.
    Sync {
        message: String,
        wrote: bool,
        partial: Box<SyncOutcome>,
    },
    /// The environment could not be read or written.
    Env {
        message: String,
        wrote: bool,
    },
}

impl From<PyErr> for Failure {
    fn from(err: PyErr) -> Self {
        Self::Py(err)
    }
}

fn conflict_to_dict<'py>(
    py: Python<'py>,
    conflict: &SolveConflict,
) -> PyResult<Bound<'py, PyDict>> {
    let dict = PyDict::new(py);
    match conflict {
        SolveConflict::Constraint {
            iri,
            constraint,
            required_by,
        } => {
            dict.set_item("kind", "Constraint")?;
            dict.set_item("iri", iri)?;
            dict.set_item("constraint", constraint)?;
            dict.set_item("required_by", required_by)?;
        }
        SolveConflict::NoVersions {
            iri,
            constraint,
            defaulted,
            found,
            required_by,
        } => {
            dict.set_item("kind", "NoVersions")?;
            dict.set_item("iri", iri)?;
            dict.set_item("constraint", constraint)?;
            dict.set_item("defaulted", defaulted)?;
            dict.set_item("found", found)?;
            dict.set_item("required_by", required_by)?;
        }
        SolveConflict::NotFound { iri, reason } => {
            dict.set_item("kind", "NotFound")?;
            dict.set_item("iri", iri)?;
            dict.set_item("reason", reason)?;
        }
    }
    Ok(dict)
}

impl Failure {
    fn into_pyerr(self, py: Python<'_>) -> PyErr {
        match self {
            Self::Py(err) => err,
            Self::Solve {
                message,
                report,
                kind,
                conflicts,
            } => {
                let kwargs = PyDict::new(py);
                let conflicts: PyResult<Vec<_>> =
                    conflicts.iter().map(|c| conflict_to_dict(py, c)).collect();
                let result = conflicts
                    .and_then(|conflicts| kwargs.set_item("conflicts", conflicts))
                    .and_then(|()| kwargs.set_item("report", report))
                    .and_then(|()| kwargs.set_item("kind", kind));
                match result {
                    Ok(()) => PySolveError::new_err_with(py, message, &kwargs),
                    Err(err) => err,
                }
            }
            Self::Wrote(message) => {
                let kwargs = PyDict::new(py);
                match kwargs.set_item("wrote", true) {
                    Ok(()) => ProjectError::new_err_with(py, message, &kwargs),
                    Err(err) => err,
                }
            }
            Self::Sync {
                message,
                wrote,
                partial,
            } => {
                let kwargs = PyDict::new(py);
                let result = kwargs
                    .set_item("partial", *partial)
                    .and_then(|()| kwargs.set_item("wrote", wrote));
                match result {
                    Ok(()) => PySyncError::new_err_with(py, message, &kwargs),
                    Err(err) => err,
                }
            }
            Self::Env { message, wrote } => {
                let kwargs = PyDict::new(py);
                match kwargs.set_item("wrote", wrote) {
                    Ok(()) => PyEnvError::new_err_with(py, message, &kwargs),
                    Err(err) => err,
                }
            }
        }
    }
}

/// Typed failure for a lock that failed: solver failures become
/// `SolveError` with their conflicts, unless the solver itself hit a
/// transport or authentication problem, which is classified like `info`'s.
fn lock_error_to_failure(
    err: LockFailure<CliAuthPolicy>,
    auth: &AuthSpec,
    policy: &CliAuthPolicy,
) -> Failure {
    match err {
        LockFailure::Lockfile(err) => Failure::Py(lockfile_read_error(&err)),
        LockFailure::Lock(err) => {
            let message = format_err(&*err);
            match *err {
                LockProjectError::LockError(LockError::Solver(solver)) => {
                    if let Some(PriorityError::Lower(inner)) = solver.resolution_error() {
                        return Failure::Py(combined_error_to_pyerr(inner, message, auth, policy));
                    }
                    Failure::Solve {
                        message,
                        report: format_err(&solver),
                        kind: solver.kind(),
                        conflicts: solver.conflicts(),
                    }
                }
                _ => Failure::Py(ProjectError::new_err(message)),
            }
        }
        LockFailure::Other(err) => Failure::Py(ProjectError::new_err(format_err(&*err))),
    }
}

/// Returns `(canonical lockfile text, projects)`
#[pyfunction(name = "do_lock_py")]
#[pyo3(
    signature = (path, resolution, auth, provided, write),
)]
fn do_lock_py(
    py: Python,
    path: String,
    resolution: ResolutionSpec,
    auth: Option<AuthSpec>,
    provided: Vec<ProvidedSpec>,
    write: bool,
) -> PyResult<(String, Vec<LockedProject>)> {
    common_init();

    let provided = provided_projects(provided)?;
    let outcome: Result<(String, Vec<LockedProject>), Failure> = py.detach(|| {
        let auth = auth.unwrap_or_default();
        let ctx = project_context(Utf8Path::new(&path), Scope::Workspace, |_| {
            write.then_some(LockMode::Exclusive)
        })?;
        let root = ctx.state_root();
        // At the root the workspace's configuration is read: a
        // member-local `sysand.toml` is not the workspace's.
        let config = config_for(&resolution, &ctx.config_root)?;
        let Transport {
            client,
            runtime,
            auth_policy,
        } = transport(&auth)?;

        // The whole workspace in one solve when the path is in one.
        let lock = resolve_lock(
            resolution_options(&resolution)?,
            &config,
            provided,
            client,
            runtime,
            auth_policy.clone(),
            &ctx,
        )
        .map_err(|e| lock_error_to_failure(e, &auth, &auth_policy))?;

        let lockfile = Lockfile::new(&root, lock);
        if write {
            lockfile
                .write()
                .map_err(|e| Failure::Wrote(format_err(e)))?;
        }
        let text = Lockfile::to_text(lockfile.lock());
        Ok((text, lockfile.into_lock().projects))
    });
    outcome.map_err(|failure| failure.into_pyerr(py))
}

/// `command_sync`'s failure as the exception to raise, with what had been
/// done before it, `wrote_lock` being whether a lockfile was written first.
/// Environment failures, including writing its metadata after the sync
/// loop, are `EnvError`s; anything else is a `SyncError`.
fn sync_failure(err: CommandSyncError, outcome: SyncOutcome, wrote_lock: bool) -> Failure {
    let message = format_err(&err);
    let wrote = wrote_lock || outcome.wrote();
    match err {
        CommandSyncError::Sync(CliSyncError::EnvRead(_) | CliSyncError::EnvWrite(_))
        | CommandSyncError::WriteMetadata(_)
        // `--verify` reading the environment, or `--repair` removing a
        // mismatched or unrecorded installation from it.
        | CommandSyncError::Verify(_)
        | CommandSyncError::Remove { path: _, source: _ }
        | CommandSyncError::RemoveUnrecorded(_) => Failure::Env { message, wrote },
        CommandSyncError::Sync(_)
        | CommandSyncError::IncludeStd(_)
        | CommandSyncError::Relock(_) => Failure::Sync {
            message,
            wrote,
            partial: Box::new(outcome),
        },
    }
}

/// The outcome as a `SyncOutcome` dict, and the environment's entries once
/// it is written, from which the Python side takes each synced project's
/// install path.
#[pyfunction(name = "do_sync_py")]
#[pyo3(
    signature = (path, lock_text, resolution, auth, provided, verify=false, repair=false),
)]
fn do_sync_py(
    py: Python,
    path: String,
    lock_text: Option<String>,
    resolution: ResolutionSpec,
    auth: Option<AuthSpec>,
    provided: Vec<ProvidedSpec>,
    verify: bool,
    repair: bool,
) -> PyResult<(SyncOutcome, Vec<EnvProject>)> {
    common_init();

    let extra_provided = provided_projects(provided)?;
    let outcome: Result<_, Failure> = py.detach(|| {
        let auth = auth.unwrap_or_default();
        // As `lock`: the lockfile and the environment are the workspace's
        let mut ctx = project_context(Utf8Path::new(&path), Scope::Workspace, |_| {
            Some(sync_lock_mode(verify, repair))
        })?;

        let Transport {
            client,
            runtime,
            auth_policy,
        } = transport(&auth)?;
        let resolution_opts = resolution_options(&resolution)?;
        let provided = resolution_opts.provided_iris(extra_provided.clone());

        // The lockfile is read, or written, before the environment is
        // created, so a failure to lock leaves no environment behind.
        let (lock, wrote_lock) = if let Some(text) = lock_text {
            let lock = Lockfile::parse_text(&text).map_err(|e| lockfile_error(None, &e))?;
            (lock, false)
        } else {
            let config = config_for(&resolution, &ctx.config_root)?;
            let (lockfile, fresh) = if verify || repair {
                existing_lockfile(&ctx).map(|lockfile| (lockfile, false))
            } else {
                get_or_create_lockfile(
                    resolution_opts,
                    &config,
                    extra_provided,
                    client.clone(),
                    runtime.clone(),
                    auth_policy.clone(),
                    &ctx,
                )
            }
            .map_err(|e| lock_error_to_failure(e, &auth, &auth_policy))?;
            if fresh {
                lockfile
                    .write()
                    .map_err(|e| Failure::Wrote(format_err(e)))?;
            }
            (lockfile.into_lock(), fresh)
        };

        let mut outcome = SyncOutcome::default();
        // Findings are data here: the outcome carries them and the caller
        // decides; only reading or repairing failing is an error.
        if let Err(err) = sync_context(
            &lock,
            &mut ctx,
            verify,
            repair,
            // Always prune: `no_prune` is not exposed.
            false,
            client,
            &provided,
            runtime,
            auth_policy,
            &mut outcome,
        ) {
            return Err(match err {
                SyncContextError::Manifests(e) => Failure::Py(ProjectError::new_err(format_err(e))),
                SyncContextError::Env(e) => Failure::Env {
                    message: format_err(&*e),
                    wrote: wrote_lock,
                },
                SyncContextError::Sync(e) => sync_failure(e, outcome, wrote_lock),
            });
        }
        let projects = ctx
            .env
            .as_ref()
            .map_or_default(|env| env.projects().to_vec());
        Ok((outcome, projects))
    });
    outcome.map_err(|failure| failure.into_pyerr(py))
}

#[pyfunction(name = "do_root_py")]
#[pyo3(
    signature = (path),
)]
fn do_root_py(path: String) -> PyResult<Option<String>> {
    common_init();

    let root = do_root(Utf8PathBuf::from(path)).map_err(|e| PyIOError::new_err(format_err(e)))?;
    Ok(root.map(Utf8PathBuf::into_string))
}

#[pyfunction(name = "do_build_py")]
#[pyo3(
    signature = (output_path, project_path, compression, allow_path_usage),
)]
fn do_build_py(
    output_path: String,
    project_path: String,
    compression: Option<String>,
    allow_path_usage: bool,
) -> PyResult<()> {
    common_init();

    let ctx = project_context_at(Utf8Path::new(&project_path), Scope::Workspace, |_| None)?;
    let project = ctx
        .current_project()
        .expect("BUG: the context of a project root holds the project");

    let compression = match compression {
        Some(compression) => match KparCompressionMethod::try_from(compression) {
            Ok(compression) => compression,
            Err(err) => return Err(PyValueError::new_err(format_err(err))),
        },
        None => KparCompressionMethod::default(),
    };

    match do_build_kpar(project, &output_path, compression, true, allow_path_usage) {
        Ok(_) => Ok(()),
        Err(err) => Err({
            let e = format_err(&err);
            match err {
                KParBuildError::Validation { name: _, source: _ }
                | KParBuildError::Symbols(_)
                | KParBuildError::MissingInfo
                | KParBuildError::MissingInfoMeta
                | KParBuildError::LocalTargetMissing { usage: _, path: _ }
                | KParBuildError::LocalTargetSpelling {
                    usage: _,
                    path: _,
                    declared: _,
                }
                | KParBuildError::LocalTargetRead {
                    usage: _,
                    path: _,
                    source: _,
                }
                | KParBuildError::MissingIndexSymbol(_, _)
                | KParBuildError::Unlisted(_)
                | KParBuildError::KeepIndexOnRoot => PyValueError::new_err(e),
                KParBuildError::PathUsage(_) => PyValueError::new_err(format!(
                    "{e}\nto build anyway, pass `allow_path_usage=True`"
                )),
                KParBuildError::Io(_) | KParBuildError::Zip(_) => PyIOError::new_err(e),
                KParBuildError::ProjectRead(_) => PyRuntimeError::new_err(e),
            }
        }),
    }
}

/// Collects the source files of the dependencies of `usages` selected by
/// `dependencies` (resolved in `env`).
fn collect_dependency_sources<
    Env: ReadEnvironment<InterchangeProjectRead = LocalSrcProject> + std::fmt::Debug + 'static,
>(
    env: Env,
    usages: Vec<InterchangeProjectUsage>,
    dependencies: Dependencies,
) -> PyResult<Vec<String>> {
    let mut result = vec![];
    for dep in resolve_dependencies(usages, env, dependencies)
        .map_err(|e| PyRuntimeError::new_err(format_err(e)))?
    {
        for src_path in do_sources_local_src_project_no_deps(&dep, true)
            .map_err(|e| PyRuntimeError::new_err(format_err(e)))?
        {
            result.push(src_path.into_string());
        }
    }
    Ok(result)
}

#[pyfunction(name = "do_sources_env_py")]
#[pyo3(
    signature = (env_path, iri, publisher, name, version, include_own, dependencies),
)]
pub fn do_sources_env_py(
    env_path: String,
    iri: Option<String>,
    publisher: Option<String>,
    name: Option<String>,
    version: Option<String>,
    include_own: bool,
    dependencies: String,
) -> PyResult<Vec<String>> {
    common_init();

    let dependencies = Dependencies::try_from(dependencies.as_str())
        .map_err(|e| PyValueError::new_err(format_err(e)))?;

    let project = Named::installed("sources", iri, publisher, name)?;
    let version = version
        .map(|vr| {
            semver::VersionReq::parse(&vr).map_err(|e| {
                PyValueError::new_err(format!("invalid version constraint `{vr}`: {e}"))
            })
        })
        .transpose()?;

    let env = LocalDirectoryEnvironment::read(&env_path).map_err(env_read_to_pyerr)?;

    let sources = do_sources_env(
        env,
        project.usage_ref(),
        version.as_ref(),
        !include_own,
        dependencies,
    )
    .map_err(|err| {
        let e = format_err(&err);
        match err {
            SourcesEnvError::NotFound {
                project: _,
                version: _,
            } => PyNotFoundError::new_err(e),
            SourcesEnvError::Ambiguous {
                project: _,
                matches: _,
            } => PyValueError::new_err(e),
            // The installed project (or its dependencies) cannot be read,
            // is malformed, or is missing from the env: the env is broken
            // or out of date
            SourcesEnvError::EnvRead(_)
            | SourcesEnvError::ProjectRead(_)
            | SourcesEnvError::MissingInfo(_)
            | SourcesEnvError::InvalidMetadata {
                project: _,
                source: _,
            }
            | SourcesEnvError::Sources(_)
            | SourcesEnvError::Dependencies {
                project: _,
                source: _,
            } => PyEnvError::new_err(e),
        }
    })?;

    Ok(sources.into_iter().map(Utf8PathBuf::into_string).collect())
}

#[pyfunction(name = "do_sources_project_py")]
#[pyo3(
    signature = (path, include_own, dependencies, env_path),
)]
pub fn do_sources_project_py(
    path: String,
    include_own: bool,
    dependencies: String,
    env_path: Option<String>,
) -> PyResult<Vec<String>> {
    common_init();

    let dependencies = Dependencies::try_from(dependencies.as_str())
        .map_err(|e| PyValueError::new_err(format_err(e)))?;

    let mut result = vec![];

    // The project and its workspace are read once; the environment is the
    // workspace's, or else the project's own, if there is one.
    let ctx = project_context_at(Utf8Path::new(&path), Scope::Workspace, |_| None)?;

    if include_own
        && let (Some(project), Some(definition)) = (ctx.current_project(), ctx.current_definition())
    {
        for src_path in do_sources_local_src_definition(project, definition, true)
            .map_err(|e| PyRuntimeError::new_err(format_err(e)))?
        {
            result.push(src_path.into_string());
        }
    }

    if dependencies != Dependencies::None {
        // TODO: Better bail early?
        let Some(definition) = ctx.current_definition() else {
            return Err(PyRuntimeError::new_err(
                "project is missing project information",
            ));
        };

        let usages = definition.validated_usages();

        let env = if let Some(env_path) = env_path {
            Some(LocalDirectoryEnvironment::read(&env_path).map_err(env_read_to_pyerr)?)
        } else {
            ctx.env
        };
        result.extend(match env {
            Some(env) => collect_dependency_sources(env, usages, dependencies)?,
            None => collect_dependency_sources(
                NullEnvironment::<LocalSrcProject>::new(),
                usages,
                dependencies,
            )?,
        });
    }

    Ok(result)
}

/// The usage a `remove` call names: the resource usage of `iri`, taken
/// literally, or the usage of any kind of `publisher`/`name`
enum Named {
    Iri(Iri<String>),
    PublisherName {
        publisher: ProjectPublisher,
        name: ProjectName,
    },
}

/// The usage an `add` or `set_usage_constraint` call names: the resource
/// usage of `iri`, taken literally, or the index usage of `publisher`/`name`
enum NamedIndex {
    Iri(Iri<String>),
    PublisherName {
        publisher: IndexPublisher,
        name: IndexName,
    },
}

impl NamedIndex {
    /// `publisher`/`name` must be spelled as an index usage can spell them,
    /// as `sysand add` checks
    fn parse(
        function: &str,
        iri: Option<String>,
        publisher: Option<String>,
        name: Option<String>,
    ) -> PyResult<Self> {
        Ok(match NamedRaw::select(function, iri, publisher, name)? {
            NamedRaw::Iri(iri) => Self::Iri(validate_iri(iri)?),
            NamedRaw::PublisherName { publisher, name } => {
                let (publisher, name) = match parse_index_usage_spelling(&publisher, &name) {
                    Ok(spelling) => spelling,
                    // Not even a project spelling is reported as that, which
                    // says what is wrong with it
                    Err(error) => {
                        Named::project_spelling(publisher, name, ProjectError::new_err)?;
                        return Err(ProjectError::new_err(format_err(error)));
                    }
                };
                Self::PublisherName { publisher, name }
            }
        })
    }
}

/// What `iri`, `publisher` and `name` of a call name, before they are parsed
enum NamedRaw {
    Iri(String),
    PublisherName { publisher: String, name: String },
}

impl NamedRaw {
    /// Raises `TypeError` unless `function` (the Python function, for the
    /// message) was given exactly one of `iri` and `publisher` with `name`
    fn select(
        function: &str,
        iri: Option<String>,
        publisher: Option<String>,
        name: Option<String>,
    ) -> PyResult<Self> {
        if publisher.is_some() != name.is_some() {
            return Err(PyTypeError::new_err(format!(
                "{function}() takes `publisher` and `name` together"
            )));
        }
        match (iri, publisher, name) {
            (Some(iri), None, None) => Ok(Self::Iri(iri)),
            (None, Some(publisher), Some(name)) => Ok(Self::PublisherName { publisher, name }),
            _ => Err(PyTypeError::new_err(format!(
                "{function}() takes exactly one of `iri` and `publisher` with `name`"
            ))),
        }
    }
}

impl Named {
    /// For `remove`: `publisher`/`name` are checked as `sysand remove`
    /// checks them, so that a usage of any kind can be named, whether or not
    /// an index usage could spell it
    ///
    /// Raises `TypeError` unless `function` (the Python function, for the
    /// message) was given exactly one of `iri` and `publisher` with `name`
    fn any_usage(
        function: &str,
        iri: Option<String>,
        publisher: Option<String>,
        name: Option<String>,
    ) -> PyResult<Self> {
        match NamedRaw::select(function, iri, publisher, name)? {
            NamedRaw::Iri(iri) => Ok(Self::Iri(validate_iri(iri)?)),
            NamedRaw::PublisherName { publisher, name } => {
                let (publisher, name) =
                    Self::project_spelling(publisher, name, ProjectError::new_err)?;
                Ok(Self::PublisherName { publisher, name })
            }
        }
    }

    /// For the environment functions: the project `iri` identifies, or the
    /// one spelled `publisher`/`name`, as `sysand env sources` takes them.
    /// Raises `TypeError` unless `function` (the Python function, for the
    /// message) was given exactly one of `iri` and `publisher` with `name`,
    /// and `ValueError` when the one given is not valid
    fn installed(
        function: &str,
        iri: Option<String>,
        publisher: Option<String>,
        name: Option<String>,
    ) -> PyResult<Self> {
        match NamedRaw::select(function, iri, publisher, name)? {
            NamedRaw::Iri(iri) => Ok(Self::Iri(parse_iri(iri)?)),
            NamedRaw::PublisherName { publisher, name } => {
                let (publisher, name) =
                    Self::project_spelling(publisher, name, PyValueError::new_err)?;
                Ok(Self::PublisherName { publisher, name })
            }
        }
    }

    fn usage_ref(&self) -> UsageRef<'_> {
        match self {
            Self::Iri(iri) => UsageRef::Resource(iri.borrow()),
            Self::PublisherName { publisher, name } => UsageRef::Typed(publisher, name),
        }
    }

    /// The identifier the project is installed under
    fn identifier(&self) -> Identifier {
        match self {
            Self::Iri(iri) => Identifier::from_iri(&iri.borrow()),
            Self::PublisherName { publisher, name } => Identifier::from_project(publisher, name),
        }
    }

    /// `publisher`/`name` as the spelling of a project of any kind; an
    /// invalid one is raised as the exception `error` makes of the message
    fn project_spelling(
        publisher: String,
        name: String,
        error: impl Fn(String) -> PyErr,
    ) -> PyResult<(ProjectPublisher, ProjectName)> {
        let invalid =
            |(value, e): (String, ProjectFieldError)| error(format!("`{value}` is invalid: {e}"));
        Ok((
            ProjectPublisher::parse(publisher).map_err(invalid)?,
            ProjectName::parse(name).map_err(invalid)?,
        ))
    }
}

/// Adds the usage `add()` names, with `version_constraint`, as `sysand add`
/// does: then locks and syncs, unless `no_lock` or `no_sync`. Returns whether
/// `.project.json` changed (see `add()`).
#[pyfunction(name = "do_add_py")]
#[pyo3(
    signature = (path, iri, publisher, name, version_constraint, no_lock, no_sync, no_prune, resolution, auth),
)]
#[expect(
    clippy::too_many_arguments,
    reason = "the arguments are the Python function's parameters"
)]
fn do_add_py(
    py: Python,
    path: String,
    iri: Option<String>,
    publisher: Option<String>,
    name: Option<String>,
    version_constraint: String,
    no_lock: bool,
    no_sync: bool,
    no_prune: bool,
    resolution: ResolutionSpec,
    auth: Option<AuthSpec>,
) -> PyResult<bool> {
    common_init();

    // The errors are the ones the manifest gives for the same usage
    let (locator, version_constraint) = match NamedIndex::parse("add", iri, publisher, name)? {
        NamedIndex::Iri(iri) => {
            let constraint = semver::VersionReq::parse(&version_constraint).map_err(|source| {
                ProjectError::new_err(format_err(
                    InterchangeProjectValidationError::InvalidUsageVersionConstraint {
                        resource: iri.as_str().to_owned(),
                        constraint: version_constraint,
                        source,
                    },
                ))
            })?;
            let locator = AddProjectLocatorArgs {
                identifier: None,
                dir: None,
                kpar_path: None,
                iri: Some(iri),
                iri_path: None,
            };
            (locator, constraint)
        }
        NamedIndex::PublisherName { publisher, name } => {
            let constraint = semver::VersionReq::parse(&version_constraint).map_err(|source| {
                ProjectError::new_err(format_err(
                    InterchangeProjectValidationError::InvalidIndexUsageVersionConstraint {
                        publisher: publisher.as_str().to_owned(),
                        name: name.as_str().to_owned(),
                        constraint: version_constraint,
                        source,
                    },
                ))
            })?;
            let locator = AddProjectLocatorArgs {
                identifier: Some((publisher, name)),
                dir: None,
                kpar_path: None,
                iri: None,
                iri_path: None,
            };
            (locator, constraint)
        }
    };

    let outcome: Result<bool, Failure> = py.detach(|| {
        let auth = auth.unwrap_or_default();
        // `add` re-locks the workspace the project is in, and holds its
        // advisory lock while it does
        let ctx = project_context_at(Utf8Path::new(&path), Scope::Workspace, |_| {
            Some(LockMode::Exclusive)
        })?;
        let config = config_for(&resolution, &ctx.config_root)?;
        let Transport {
            client,
            runtime,
            auth_policy,
        } = transport(&auth)?;

        command_add(
            locator,
            Some(version_constraint),
            no_lock,
            no_sync,
            no_prune,
            resolution_options(&resolution)?,
            Box::default(),
            config,
            None,
            // No source is added, so no configuration file is written
            true,
            ctx,
            client,
            runtime,
            auth_policy.clone(),
        )
        .map_err(|err| lock_error_to_failure(err, &auth, &auth_policy))
    });
    outcome.map_err(|failure| failure.into_pyerr(py))
}

/// Refuses anything that is not an IRI a resource usage could name. Returns
/// the parsed IRI.
fn validate_iri(iri: String) -> PyResult<Iri<String>> {
    match (InterchangeProjectUsageRaw::Resource {
        resource: iri,
        version_constraint: None,
    })
    .validate()
    {
        Ok(InterchangeProjectUsage::Resource {
            resource,
            version_constraint: _,
        }) => Ok(resource),
        Ok(_) => unreachable!("a resource usage validates to a resource usage"),
        Err(e) => Err(ProjectError::new_err(format_err(e))),
    }
}

/// The exception classes live in Python (`_errors.py`); the Rust side raises
/// them and is handed them by `_register_errors`.
#[expect(
    dead_code,
    reason = "the macro gives every class both constructors, and most classes \
              are only ever raised one of the two ways"
)]
mod py_errors {
    use pyo3::{
        Bound, Py, PyErr, PyResult, Python,
        exceptions::PyRuntimeError,
        pyfunction,
        sync::PyOnceLock,
        types::{PyAnyMethods as _, PyDict, PyType},
    };

    /// Raised in place of the intended class when nothing registered one.
    ///
    /// Reachable only by importing this extension without the Python package
    /// that owns it, so the message names that missing import.
    fn unregistered(message: &str) -> PyErr {
        PyRuntimeError::new_err(format!(
            "{message}\n\nnote: sysand's exception classes have not been\n\
             registered with this extension module. Import the Python\n\
             package that owns it before calling into the bindings."
        ))
    }

    macro_rules! registered_exceptions {
        ($($field:ident => $name:ident),+ $(,)?) => {
            struct ErrorTypes {
                $($field: Py<PyType>,)+
            }

            static ERROR_TYPES: PyOnceLock<ErrorTypes> = PyOnceLock::new();

            /// Hand this extension the exception classes it should raise.
            ///
            /// Called by `_errors.py` when the package is imported.
            ///
            /// The first registration wins. All subsequent ones are ignored, since
            /// the calling module may be initialized multiple times (e.g. `importlib.reload`)
            #[pyfunction(name = "_register_errors")]
            #[pyo3(signature = (*, $($field),+))]
            pub fn register_errors(
                py: Python<'_>,
                $($field: Py<PyType>,)+
            ) -> PyResult<()> {
                if ERROR_TYPES.set(py, ErrorTypes { $($field,)+ }).is_err() {
                    log::debug!(
                        "sysand's exception classes are already registered; \
                         keeping the ones registered first"
                    );
                }
                Ok(())
            }

            $(
                pub struct $name;

                impl $name {
                    /// Raise the registered class with `message` alone.
                    pub fn new_err(message: impl Into<String>) -> PyErr {
                        Python::attach(|py| Self::raise(py, message.into(), None))
                    }

                    /// Raise it with keyword arguments as well (`wrote`,
                    /// `conflicts`, `partial`, ...).
                    pub fn new_err_with<'py>(
                        py: Python<'py>,
                        message: String,
                        kwargs: &Bound<'py, PyDict>,
                    ) -> PyErr {
                        Self::raise(py, message, Some(kwargs))
                    }

                    fn raise<'py>(
                        py: Python<'py>,
                        message: String,
                        kwargs: Option<&Bound<'py, PyDict>>,
                    ) -> PyErr {
                        let Some(types) = ERROR_TYPES.get(py) else {
                            return unregistered(&message);
                        };
                        match types.$field.bind(py).call((message,), kwargs) {
                            Ok(exception) => PyErr::from_value(exception),
                            Err(err) => err,
                        }
                    }
                }
            )+
        };
    }

    registered_exceptions! {
        project => ProjectError,
        env => EnvError,
        resolution => ResolutionError,
        not_found => NotFoundError,
        auth => AuthError,
        index_protocol => IndexProtocolError,
        solve => SolveError,
        sync => SyncError,
        lock_held => LockHeldError,
    }
}
// Aliased with a `Py` prefix: core's `EnvError` is already in scope.
use py_errors::{
    AuthError as PyAuthError, EnvError as PyEnvError, IndexProtocolError as PyIndexProtocolError,
    LockHeldError as PyLockHeldError, NotFoundError as PyNotFoundError, ProjectError,
    ResolutionError as PyResolutionError, SolveError as PySolveError, SyncError as PySyncError,
    register_errors,
};

/// Returns `(found, changed, old_version_constraint, new_version_constraint)`
/// for the usage `set_usage_constraint()` names.
///
/// Every failure raises `ProjectError` (`wrote` stays `False`: nothing is
/// written unless the edit succeeds), as for add and remove. A missing
/// usage is an error only with `must_exist`; otherwise `found` is `False`.
#[pyfunction(name = "do_set_usage_constraint_py")]
#[pyo3(
    signature = (path, iri, publisher, name, version_constraint, must_exist),
)]
fn do_set_usage_constraint_py(
    path: String,
    iri: Option<String>,
    publisher: Option<String>,
    name: Option<String>,
    version_constraint: String,
    must_exist: bool,
) -> PyResult<(bool, bool, Option<String>, Option<String>)> {
    common_init();

    let named = NamedIndex::parse("set_usage_constraint", iri, publisher, name)?;
    let constraint = semver::VersionReq::parse(&version_constraint).map_err(|e| {
        ProjectError::new_err(format!(
            "`{version_constraint}` is not a valid version requirement\n  caused by: {e}"
        ))
    })?;
    let mut ctx = project_context_at(Utf8Path::new(&path), Scope::Workspace, |_| None)?;
    let target = match &named {
        NamedIndex::Iri(iri) => UsageTarget::Resource(iri.as_str().to_owned()),
        NamedIndex::PublisherName { publisher, name } => UsageTarget::Index {
            publisher: publisher.clone(),
            name: name.clone(),
        },
    };
    let changed = ctx.edit(SetUsageConstraint { target, constraint });
    match changed {
        Ok(ConstraintChange::Replaced { old, new }) => Ok((true, true, old, Some(new))),
        Ok(ConstraintChange::Unchanged { constraint }) => {
            Ok((true, false, Some(constraint.clone()), Some(constraint)))
        }
        Ok(ConstraintChange::NotFound) if must_exist => {
            let manifest = match ctx.current_definition() {
                Some(ProjectDefinition::Toml(_)) => MODEL_TOML_FILE,
                Some(ProjectDefinition::Json(_)) | None => PROJECT_JSON_FILE,
            };
            let usage = match &named {
                NamedIndex::Iri(iri) => iri.as_str().to_owned(),
                NamedIndex::PublisherName { publisher, name } => format!("{publisher}/{name}"),
            };
            Err(ProjectError::new_err(format!(
                "usage `{usage}` is not declared in `{}`",
                Utf8Path::new(&path).join(manifest)
            )))
        }
        Ok(ConstraintChange::NotFound) => Ok((false, false, None, None)),
        Err(e) => Err(ProjectError::new_err(format_err(e))),
    }
}

/// Removes the usages `remove()` names. Returns the usages that were
/// removed, in declaration order.
#[pyfunction(name = "do_remove_py")]
#[pyo3(
    signature = (path, iri, publisher, name),
)]
fn do_remove_py(
    path: String,
    iri: Option<String>,
    publisher: Option<String>,
    name: Option<String>,
) -> PyResult<Vec<InterchangeProjectUsageRaw>> {
    common_init();

    let named = Named::any_usage("remove", iri, publisher, name)?;
    // As `sysand remove --no-lock`: the workspace's advisory lock is held,
    // and nothing is re-locked or synced.
    let mut ctx = project_context_at(Utf8Path::new(&path), Scope::Workspace, |_| {
        Some(LockMode::Exclusive)
    })?;

    let removed = match &named {
        Named::Iri(iri) => ctx.edit(RemoveUsage::new(UsageRef::Resource(iri.borrow()))),
        Named::PublisherName { publisher, name } => {
            ctx.edit(RemoveUsage::new(UsageRef::Typed(publisher, name)))
        }
    };
    match removed {
        Ok(usages) => Ok(usages
            .into_iter()
            .map(InterchangeProjectUsageRaw::from)
            .collect()),
        Err(EditError::Edit(ManifestStep::Edit(RemoveError::UsageIsTyped {
            identifier,
            kind,
            usage: _,
        }))) => Err(ProjectError::new_err(format!(
            "`{identifier}` is declared as {kind} usage; name it by `publisher` and `name`"
        ))),
        Err(err) => Err(ProjectError::new_err(format_err(err))),
    }
}

/// `src_path` must be relative to and under the project root
/// and use Unix separators. No normalization will be performed
#[pyfunction(name = "do_include_py")]
#[pyo3(
    signature = (path, src_path, compute_checksum, index_symbols),
)]
fn do_include_py(
    path: String,
    src_path: String,
    compute_checksum: bool,
    index_symbols: bool,
) -> PyResult<()> {
    common_init();

    let mut ctx = project_context_at(Utf8Path::new(&path), Scope::Workspace, |_| None)?;

    ctx.edit(IncludeFiles {
        paths: vec![Utf8UnixPathBuf::from(src_path)],
        compute_checksum,
        index_symbols,
        force_format: None,
    })
    .map_err(|e| PyRuntimeError::new_err(format_err(e)))
}

/// `src_path` must be relative to and under the project root
/// and use Unix separators. No normalization will be performed
#[pyfunction(name = "do_exclude_py")]
#[pyo3(
    signature = (path, src_path),
)]
fn do_exclude_py(path: String, src_path: String) -> PyResult<()> {
    common_init();

    let mut ctx = project_context_at(Utf8Path::new(&path), Scope::Workspace, |_| None)?;
    // TODO: print the whole error chain
    ctx.edit(ExcludeFiles {
        paths: vec![Utf8UnixPathBuf::from(src_path)],
    })
    .map_err(|e| PyRuntimeError::new_err(format_err(e)))?;

    Ok(())
}

#[pyfunction(name = "do_env_install_path_py")]
#[pyo3(
    signature = (env_path, iri, publisher, name, location),
)]
fn do_env_install_path_py(
    env_path: String,
    iri: Option<String>,
    publisher: Option<String>,
    name: Option<String>,
    location: String,
) -> PyResult<()> {
    common_init();

    let named = Named::installed("install_path", iri, publisher, name)?;
    let identifier = named.identifier();
    let mut env = LocalDirectoryEnvironment::read(env_path).map_err(env_read_to_pyerr)?;

    // Like the env sync, replace an installation of the same version
    do_env_install_path(&identifier, Utf8Path::new(&location), &mut env, true, true).map_err(
        |err| {
            let e = format_err(&err);
            match err {
                // The project at `location` is missing, unreadable or malformed
                EnvInstallPathError::Io(_)
                | EnvInstallPathError::NotFound(_)
                | EnvInstallPathError::MissingInfo(_)
                | EnvInstallPathError::ProjectRead(_)
                | EnvInstallPathError::Workspace(_)
                | EnvInstallPathError::Installation(
                    EnvInstallError::ProjectRead(_)
                    | EnvInstallError::Installation(PutProjectError::Callback(
                        CloneError::ProjectRead(_)
                        | CloneError::IncompleteSource(_)
                        | CloneError::TomlProject(_),
                    )),
                ) => ProjectError::new_err(e),
                EnvInstallPathError::TomlProject(_) => ProjectError::new_err(e),
                EnvInstallPathError::Installation(EnvInstallError::IdentityMismatch {
                    identifier: _,
                    project,
                }) => PyValueError::new_err(match &named {
                    Named::Iri(_) => e,
                    Named::PublisherName { publisher, name } => format!(
                        "project `{project}` cannot be installed as `{publisher}/{name}`, \
                         which names a project of another publisher or name"
                    ),
                }),
                EnvInstallPathError::Installation(
                    EnvInstallError::AlreadyInstalled(_)
                    | EnvInstallError::AlreadyInstalledVersion(..)
                    | EnvInstallError::AlreadyInstalledUnknownVersion(_)
                    | EnvInstallError::EnvRead(_)
                    | EnvInstallError::MissingSpec
                    | EnvInstallError::Installation(
                        PutProjectError::Write(_)
                        | PutProjectError::IriParse(..)
                        | PutProjectError::Callback(CloneError::EnvWrite(_) | CloneError::Io(_)),
                    ),
                ) => PyEnvError::new_err(e),
            }
        },
    )
}

#[pymodule(name = "_sysand_core")]
pub fn sysand_py(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(register_errors, m)?)?;
    m.add_function(wrap_pyfunction!(run_cli, m)?)?;
    m.add_function(wrap_pyfunction!(render_long_help, m)?)?;
    m.add_function(wrap_pyfunction!(do_init_py_local_file, m)?)?;
    m.add_function(wrap_pyfunction!(do_migrate_py, m)?)?;
    m.add_function(wrap_pyfunction!(do_env_py_local_dir, m)?)?;
    m.add_function(wrap_pyfunction!(do_info_py_path, m)?)?;
    m.add_function(wrap_pyfunction!(do_model_roundtrip_py, m)?)?;
    m.add_function(wrap_pyfunction!(do_info_py, m)?)?;
    m.add_function(wrap_pyfunction!(do_versions_py, m)?)?;
    m.add_function(wrap_pyfunction!(do_lock_py, m)?)?;
    m.add_function(wrap_pyfunction!(do_sync_py, m)?)?;
    m.add_function(wrap_pyfunction!(do_root_py, m)?)?;
    m.add_function(wrap_pyfunction!(do_build_py, m)?)?;
    m.add_function(wrap_pyfunction!(do_sources_env_py, m)?)?;
    m.add_function(wrap_pyfunction!(do_sources_project_py, m)?)?;
    m.add_function(wrap_pyfunction!(do_add_py, m)?)?;
    m.add_function(wrap_pyfunction!(do_set_usage_constraint_py, m)?)?;
    m.add_function(wrap_pyfunction!(do_remove_py, m)?)?;
    m.add_function(wrap_pyfunction!(do_include_py, m)?)?;
    m.add_function(wrap_pyfunction!(do_exclude_py, m)?)?;
    m.add_function(wrap_pyfunction!(do_env_install_path_py, m)?)?;
    m.add_function(wrap_pyfunction!(do_env_projects_py, m)?)?;
    m.add_function(wrap_pyfunction!(do_discover_py, m)?)?;

    m.add("DEFAULT_ENV_NAME", DEFAULT_ENV_NAME)?;
    Ok(())
}

/// The way out of an environment a newer release wrote, in this API's words
/// (the CLI prints the same beneath its error, naming its commands).
fn newer_environment_hint(err: &EnvMetadataError) -> Option<String> {
    matches!(
        err,
        EnvMetadataError::Parse(_, EnvParseError::NewerVersion(_))
    )
    .then(|| {
        format!(
            "upgrade to the release that wrote `{DEFAULT_ENV_NAME}/{METADATA_PATH}`, or delete \
             the `{DEFAULT_ENV_NAME}` directory and call `sync()` to recreate it for this release"
        )
    })
}

/// `message`, with the way out beneath it when there is one.
fn with_hint(message: String, hint: Option<String>) -> String {
    match hint {
        Some(hint) => format!("{}\n{hint}", message.trim_end()),
        None => message,
    }
}

/// `ProjectError` for an environment that could not be read.
fn env_error(err: &EnvMetadataError) -> PyErr {
    let hint = newer_environment_hint(err);
    ProjectError::new_err(with_hint(format_err(err), hint))
}

/// `EnvError` for an environment that could not be read, where the
/// environment itself is the subject of the call.
fn env_read_to_pyerr(err: EnvMetadataError) -> PyErr {
    let hint = newer_environment_hint(&err);
    PyEnvError::new_err(with_hint(format_err(err), hint))
}

/// `ProjectError` for a lockfile that could not be parsed: the one at `path`,
/// or text the caller supplied.
fn lockfile_error(path: Option<&Utf8Path>, err: &LockParseError) -> PyErr {
    let hint = matches!(err, LockParseError::Version(VersionError::Newer(_))).then(|| {
        format!(
            "upgrade to the release that wrote the lockfile, or call `lock()`, which writes \
             version `{CURRENT_LOCK_VERSION}` and reverts the file for everyone who shares it"
        )
    });
    let message = match path {
        Some(path) => format!("invalid lockfile `{path}`:\n{}", format_err(err)),
        None => format!("invalid lockfile: {}", format_err(err)),
    };
    ProjectError::new_err(with_hint(message, hint))
}

/// `ProjectError` for a lockfile that could not be read from disk.
fn lockfile_read_error(err: &LockfileError) -> PyErr {
    match err {
        LockfileError::Parse(path, err) => lockfile_error(Some(path), err),
        LockfileError::Io(_) | LockfileError::Missing(_) => ProjectError::new_err(format_err(err)),
    }
}

/// The entries of the environment's `env.toml`, each converted to a dict by
/// `EnvProject`'s `IntoPyObject`. `path` is returned verbatim (relative to the
/// environment directory, or to the workspace/project root for editable
/// entries).
#[pyfunction(name = "do_env_projects_py")]
#[pyo3(
    signature = (env_path),
)]
fn do_env_projects_py(env_path: String) -> PyResult<Vec<EnvProject>> {
    common_init();

    let env = LocalDirectoryEnvironment::read(env_path).map_err(env_read_to_pyerr)?;
    Ok(env.projects().to_vec())
}

/// `(project_root, workspace_root)`, both canonicalized as `do_root_py` does,
/// found by walking up from `path` exactly as the CLI does before every
/// command.
///
/// The workspace is a `model.toml` holding a `[workspace]` table, found
/// by `discover_table`, as `run_cli` does. Does not read the members, so a
/// malformed member does not fail it. It can still fail on the workspace file
/// itself, on a nested workspace, which every command rejects, and on a
/// `path` that does not exist.
#[pyfunction(name = "do_discover_py")]
#[pyo3(
    signature = (path),
)]
fn do_discover_py(path: String) -> PyResult<(Option<String>, Option<String>)> {
    common_init();

    let path = Utf8PathBuf::from(path);
    let ancestry = Ancestry::walk(&path, Seek::ProjectToo)
        .map_err(|e| ProjectError::new_err(format_err(e)))?;
    let project_root = ancestry
        .project()
        .map(wrapfs::canonicalize)
        .transpose()
        .map_err(|e| ProjectError::new_err(format_err(e)))?;
    let workspace_root = model_toml::table_of(ancestry)
        .map_err(|e| ProjectError::new_err(format_err(e)))?
        .map(|found| found.dir);
    Ok((
        project_root.map(Utf8PathBuf::into_string),
        workspace_root.map(Utf8PathBuf::into_string),
    ))
}

// Test-only helper: converts the python dicts to the Rust model types and
// back, so tests can verify that the typed dicts in `_model.py` stay in sync
// with `core/src/model.rs`. It cannot be compiled out of
// release wheels because CI runs pytest against the wheels it ships.
#[pyfunction(name = "_do_model_roundtrip_py")]
#[pyo3(
    signature = (info, metadata),
)]
fn do_model_roundtrip_py(
    info: &Bound<'_, PyAny>,
    metadata: &Bound<'_, PyAny>,
) -> PyResult<(InterchangeProjectInfoRaw, InterchangeProjectMetadataRaw)> {
    Ok((info.extract()?, metadata.extract()?))
}

// Break the build when core types gain, lose, or rename a field/variant,
// since the typed dicts in `_model.py` cannot catch that on their own and
// must be updated together with this match.
// If this breaks, look if types in other bindings also need to be updated.
#[expect(
    unused,
    clippy::single_match,
    reason = "the function exists only so the build breaks when the fields change"
)]
fn info_and_metadata_fields_guard(
    info: InterchangeProjectInfoRaw,
    meta: InterchangeProjectMetadataRaw,
) {
    let InterchangeProjectInfoRaw {
        name,
        publisher,
        description,
        version,
        license,
        maintainer,
        website,
        topic,
        usage,
    } = info;

    for usage in usage {
        match usage {
            InterchangeProjectUsageRaw::Resource {
                resource,
                version_constraint,
            } => {}
            InterchangeProjectUsageRaw::Directory {
                dir,
                publisher,
                name,
            } => {}
            InterchangeProjectUsageRaw::KparPath {
                kpar_path,
                publisher,
                name,
            } => {}
            InterchangeProjectUsageRaw::RemoteKpar {
                kpar_url,
                publisher,
                name,
            } => {}
            InterchangeProjectUsageRaw::Index {
                publisher,
                name,
                version_constraint,
            } => {}
        }
    }

    let InterchangeProjectMetadataRaw {
        index,
        root,
        exports,
        created,
        metamodel,
        includes_derived,
        includes_implied,
        checksum,
    } = meta;

    match checksum {
        Some(c) => {
            for (path, cksum) in c {
                let InterchangeProjectChecksumRaw { value, algorithm } = cksum;
            }
        }
        None => (),
    }
}

// Same purpose as `info_and_metadata_fields_guard`, for the `EnvProject`
// typed dict in `_model.py`.
#[expect(unused, reason = "the match only checks that the fields exist")]
fn env_project_fields_guard(project: EnvProject) {
    let EnvProject {
        publisher,
        name,
        version,
        path,
        identifiers,
        usages,
        editable,
        workspace,
        checksum,
    } = project;

    match checksum {
        Some(EnvProjectChecksum::Kpar { kpar_cksum }) => {}
        Some(EnvProjectChecksum::Project { src_cksum }) => {}
        None => (),
    }
}

fn common_init() {
    let _ignored_noncritical_error = pyo3_log::try_init();
}
