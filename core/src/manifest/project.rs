// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

//! The `[project]` table of a `model.toml` as it is written, inheritance
//! markers included, and [`ResolvedProject`], what that metadata becomes
//! once the markers have been followed and the metamodel-dependent
//! validation has run.
//!
//! The two are separate because required-key checks that depend on the
//! metamodel (`sources`) run after inheritance has been resolved:
//! `metamodel` may itself be inherited. `manifest-version` and the keys
//! required by every metamodel (`publisher`, `name`, `version`) are checked
//! before that.
//!
//! So [`ProjectTable::validate`] checks everything a manifest can be
//! judged on by itself, and resolution checks what is left:
//! [`ProjectManifest::resolve`] for a project that is a member of no
//! workspace, [`WorkspaceConfig::resolve_member`] for a member.

use fluent_uri::Iri;
use semver::Version;
use spdx::Expression;

use thiserror::Error;
use typed_path::{Utf8UnixPath, Utf8UnixPathBuf};

use crate::manifest::common::{
    InheritFrom, Maintainer, NormalizedIdentity, PathKey, ResolvedUrls, Sources, StdlibStem, UrlsG,
    admitted_source, normalized_identity, root_path,
};
use crate::manifest::diagnostics::{
    Diagnostic, Diagnostics, KeyLocation, Position, ReadWarning, Validated, missing_key,
};
use crate::manifest::inherit::{
    MetaProperty, from_group, group_named, inheritable, inheritable_table, not_a_member, own,
    resolve_optional, resolve_property,
};
use crate::manifest::reader::{self, TableReader, describe, parsed};
use crate::manifest::usage::{MemberUsage, Usage, UsageRaw, read_usages};
use crate::manifest::view::{Node, Spanned, TableView};
use crate::manifest::workspace_config::{GroupProperties, WorkspaceConfig};
use crate::model::{IndexName, IndexPublisher, KnownMetamodel, MetamodelFamily};

/// Every `[project]` key, in the order a generated file writes them.
pub(crate) const PROJECT_KEYS: &[&str] = &[
    "publisher",
    "name",
    "version",
    "sources",
    "license",
    "description",
    "topics",
    "metamodel",
    "maintainers",
    "stdlib",
    "root",
    "urls",
];

/// How this table names itself in a message.
const TABLE: &str = "project";

/// The `urls` table of a `[project]`, as written.
///
/// `urls` is inheritable as a whole table or key by key, so both levels
/// are a [`MetaProperty`]; the two cannot be combined.
pub type Urls = UrlsG<MetaProperty<Iri<String>>>;

/// The `[project]` table as the file writes it.
#[derive(Clone, Debug)]
pub struct ProjectTable {
    pub name: IndexName,
    pub publisher: MetaProperty<IndexPublisher>,
    pub version: MetaProperty<Version>,
    /// Never inherited. Required by the OMG metamodel, which is checked in
    /// [`ProjectManifest::resolve`] since the metamodel may be inherited.
    pub sources: Option<Sources>,
    pub license: Option<MetaProperty<Expression>>,
    pub description: Option<String>,
    pub topics: Option<MetaProperty<Vec<String>>>,
    pub metamodel: Option<MetaProperty<KnownMetamodel>>,
    pub maintainers: Option<MetaProperty<Vec<Maintainer>>>,
    /// Not inheritable, so a plain value.
    pub stdlib: Option<StdlibStem>,
    /// `root`, **exactly as written and unjudged**. It belongs to the
    /// Syside schema: under that family it is a required key naming one of the
    /// `sources` entries, and under any other it is a foreign key that
    /// costs a warning and nothing else. [`ProjectManifest::resolve`] judges
    /// it once the family is known.
    pub root: Option<toml::Value>,
    pub urls: Option<MetaProperty<Urls>>,
    /// Where each `sources` entry is, in the order they were written, for
    /// the check of each entry against the metamodel.
    sources_at: Vec<Option<Position>>,
    /// Where the `sources` key is, for its refusal under the Syside
    /// metamodel.
    sources_key_at: Option<Position>,
    /// Where `stdlib` is, for the refusal that can only be decided once
    /// the metamodel is known.
    stdlib_at: Option<Position>,
    /// Where the table itself is, for the missing-`sources` error, which
    /// likewise waits for the metamodel.
    table_at: Option<Position>,
    /// Where `root` is, for every judgement of it, all of which wait for
    /// the metamodel.
    root_at: Option<Position>,
}

/// A `model.toml` that defines a project: the `[project]` table plus the
/// top-level `inline-usages` array.
#[derive(Clone, Debug)]
pub struct ProjectManifest {
    pub project: ProjectTable,
    pub inline_usages: Vec<MemberUsage>,
}

/// `[project]` metadata with every marker followed and the
/// metamodel-dependent validation done. This is what commands work with.
#[derive(Clone, Debug)]
pub struct ResolvedProject {
    pub name: IndexName,
    pub publisher: IndexPublisher,
    pub version: Version,
    /// `sources` or `root`, as the metamodel family decides.
    pub files: ProjectFiles,
    pub license: Option<Expression>,
    pub description: Option<String>,
    pub topics: Vec<String>,
    /// Mandatory in a `model.toml` and one of exactly four values, so the
    /// family, spec kind and release date are always known.
    pub metamodel: KnownMetamodel,
    pub maintainers: Vec<Maintainer>,
    pub stdlib: Option<StdlibStem>,
    pub urls: ResolvedUrls,
    /// Every usage, the inherited ones included, with its `dir` or
    /// `kpar-path` relative to the project.
    pub usages: Vec<Usage>,
}

impl ResolvedProject {
    pub fn identity(&self) -> NormalizedIdentity {
        normalized_identity(&self.publisher, &self.name)
    }

    /// The `sources` entries of an OMG-metamodel project. A
    /// Syside-metamodel project lists no files: they are reached from its
    /// `root`, which Sysand cannot follow yet.
    pub fn sources(&self) -> Result<&Sources, UnlistedFiles> {
        match &self.files {
            ProjectFiles::Sources(sources) => Ok(sources),
            ProjectFiles::Root(root) => Err(UnlistedFiles {
                project: format!("{}/{}", self.publisher, self.name),
                root: root.to_string(),
            }),
        }
    }

    /// The entry point of a Syside-metamodel project.
    pub fn root(&self) -> Option<&Utf8UnixPathBuf> {
        match &self.files {
            ProjectFiles::Sources(_) => None,
            ProjectFiles::Root(root) => Some(root),
        }
    }
}

/// How a project's files are given, which its metamodel family decides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectFiles {
    /// An OMG-metamodel project lists every file in `sources`.
    Sources(Sources),
    /// A Syside-metamodel project names its entry point, `root`, from
    /// which its other files are reached.
    Root(Utf8UnixPathBuf),
}

/// A command needs the files of a Syside-metamodel project, which are
/// reached from its `root`.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error(
    "`{project}` is a Syside-metamodel project, whose files are reached from its `root` \
     `{root}`; finding them is not supported yet"
)]
pub struct UnlistedFiles {
    pub project: String,
    pub root: String,
}

impl ProjectTable {
    /// A `[project]` table built from values: the three keys every
    /// metamodel requires, and nothing else.
    ///
    /// Every other key is public; the caller sets what it has.
    ///
    /// The returned table has **no `sources`**, so it does not resolve
    /// until the caller sets some: a project with no source files has
    /// `Some(Sources::default())`, written `sources = []`.
    ///
    /// The private position fields cannot be set from outside, so the
    /// diagnostics a built manifest raises in [`ProjectManifest::resolve`]
    /// are unpositioned.
    pub fn new(
        publisher: MetaProperty<IndexPublisher>,
        name: IndexName,
        version: MetaProperty<Version>,
    ) -> Self {
        Self {
            name,
            publisher,
            version,
            sources: None,
            license: None,
            description: None,
            topics: None,
            metamodel: None,
            maintainers: None,
            stdlib: None,
            root: None,
            urls: None,
            sources_at: Vec::new(),
            sources_key_at: None,
            stdlib_at: None,
            table_at: None,
            root_at: None,
        }
    }

    /// Read and check the contents of a `[project]` table.
    ///
    /// Every key is read, and every problem pushed, before the value is
    /// built.
    pub fn validate(reader: &TableReader<'_>) -> Result<Validated<Self>, Diagnostics> {
        let mut report = Diagnostics::new();

        // Read first so that a failing metamodel is reported first.
        let metamodel = inheritable(reader, "metamodel", &mut report, |report| {
            reader::metamodel(reader, report)
        });
        let name = own(
            reader,
            "name",
            "it identifies one project",
            &mut report,
            |report| {
                let raw = reader.string("name", report)?;
                parsed(IndexName::parse(raw), reader, "name", report)
            },
        );
        let publisher = inheritable(reader, "publisher", &mut report, |report| {
            reader::publisher(reader, report)
        });
        let version = inheritable(reader, "version", &mut report, |report| {
            reader::version(reader, report)
        });
        let sources = own(
            reader,
            "sources",
            "every member writes out its own source files in full",
            &mut report,
            |report| sources(reader, report),
        );
        let (sources, sources_at) = match sources {
            Some((sources, at)) => (Some(sources), at),
            None => (None, Vec::new()),
        };
        let license = inheritable(reader, "license", &mut report, |report| {
            reader::license(reader, report)
        });
        let description = own(
            reader,
            "description",
            "it identifies one project",
            &mut report,
            |report| reader.string("description", report).map(ToOwned::to_owned),
        );
        let topics = inheritable(reader, "topics", &mut report, |report| {
            reader::topics(reader, report)
        });
        let maintainers = inheritable(reader, "maintainers", &mut report, |report| {
            reader::maintainers(reader, report)
        });
        let stdlib = own(
            reader,
            "stdlib",
            "it is a per-project identifier",
            &mut report,
            |report| {
                let raw = reader.string("stdlib", report)?;
                parsed(StdlibStem::parse(raw), reader, "stdlib", report)
            },
        );
        // Kept as written and judged in `resolve`, where the family is
        // known.
        let root = own(
            reader,
            "root",
            "it is a per-project entry point",
            &mut report,
            |_| reader.get("root").map(written),
        );
        let urls = inheritable_table(reader, "urls", &mut report, |report| {
            reader::urls(reader, report, |urls, key, report| {
                inheritable(urls, key, report, |report| reader::url(urls, key, report))
            })
        });

        for (key, present) in [
            ("publisher", publisher.is_some()),
            ("name", name.is_some()),
            ("version", version.is_some()),
        ] {
            // A key that is written but could not be read has already
            // been reported.
            if !present && !reader.has(key) {
                report.push(missing_key(key, reader.location(), None).at_opt(reader.here()));
            }
        }

        // No unsupported-metamodel suffix: that is for json projects only,
        // and an unrecognized metamodel here is already an error.
        report.extend(reader.unknown_keys(PROJECT_KEYS, None));
        report.sort_by_position();

        // The value is built only once every key has been read.
        match (name, publisher, version) {
            (Some(name), Some(publisher), Some(version)) => report.into_result(Self {
                name,
                publisher,
                version,
                sources,
                license,
                description,
                topics,
                metamodel,
                maintainers,
                stdlib,
                root,
                urls,
                sources_at,
                sources_key_at: reader.at("sources"),
                stdlib_at: reader.at("stdlib"),
                table_at: reader.here(),
                root_at: reader.at("root"),
            }),
            _ => Err(report),
        }
    }
}

/// A value kept exactly as written, owned, to be judged and written back
/// later.
fn written(value: Spanned<'_>) -> toml::Value {
    node_value(value.get_ref())
}

fn node_value(node: &Node<'_>) -> toml::Value {
    match node {
        Node::String(text) => toml::Value::String((*text).to_owned()),
        Node::Integer(integer) => toml::Value::Integer(*integer),
        Node::Float(float) => toml::Value::Float(*float),
        Node::Boolean(flag) => toml::Value::Boolean(*flag),
        Node::Datetime(datetime) => toml::Value::Datetime(*datetime),
        Node::Array(elements) => toml::Value::Array(
            elements
                .iter()
                .map(|element| node_value(element.get_ref()))
                .collect(),
        ),
        Node::Table(table) => toml::Value::Table(
            table
                .iter()
                .map(|(key, value)| (key.get_ref().to_owned(), node_value(value.get_ref())))
                .collect(),
        ),
    }
}

/// The rules are [`Sources::new`]'s; what is added here is where each
/// complaint points.
fn sources(
    reader: &TableReader<'_>,
    report: &mut Diagnostics,
) -> Option<(Sources, Vec<Option<Position>>)> {
    let raw = reader.strings("sources", report)?;
    let paths = raw
        .iter()
        .map(|entry| Utf8UnixPathBuf::from(*entry))
        .collect();
    match Sources::check(paths) {
        Ok(sources) => {
            let at = (0..raw.len())
                .map(|index| reader.at_element("sources", index))
                .collect();
            Some((sources, at))
        }
        Err(problems) => {
            for (index, error) in problems {
                report.push(
                    Diagnostic::error(error.to_string())
                        .at_opt(reader.at_element("sources", index)),
                );
            }
            None
        }
    }
}

impl ProjectManifest {
    /// Read the project side of a document: the `[project]` table and the
    /// top-level `inline-usages` array.
    ///
    /// An absent `[project]` is read as an empty one, so it comes back as
    /// the three required keys missing.
    pub fn validate(top: &TableReader<'_>) -> Result<Validated<Self>, Diagnostics> {
        let mut report = Diagnostics::new();

        // A `project` that is written but is not a table has already been
        // reported; reading an empty table on top would add three
        // missing-key errors.
        let empty = toml_edit::Table::new();
        let table = top.table(TABLE, &mut report);
        let malformed = table.is_none() && top.has(TABLE);
        let project = if malformed {
            None
        } else {
            let table = table.unwrap_or_else(|| {
                TableReader::new(
                    TableView::of_table(&empty),
                    None,
                    KeyLocation::Table(TABLE.to_owned()),
                    top.source(),
                )
            });
            report.merge(ProjectTable::validate(&table))
        };

        let inline_usages =
            read_usages(top, "inline-usages", &mut report, UsageRaw::validate_member);

        report.sort_by_position();
        match project {
            Some(project) => report.into_result(Self {
                project,
                inline_usages,
            }),
            None => Err(report),
        }
    }

    /// Resolve a project that is a member of no workspace: every
    /// inheritance marker is an error.
    pub fn resolve(self) -> Result<Validated<ResolvedProject>, Diagnostics> {
        self.resolve_as(None)
    }

    /// Follow every marker, then run the validation that needs the effective
    /// metamodel.
    ///
    /// `member_of` is the workspace member this project is, and `None` for
    /// every other project.
    ///
    /// Every marker is followed before the two checks that need the
    /// result, so a project with three failing markers reports three.
    pub(super) fn resolve_as(
        self,
        member_of: Option<MemberOf<'_>>,
    ) -> Result<Validated<ResolvedProject>, Diagnostics> {
        let workspace = member_of.map(|member_of| member_of.config);
        let mut report = Diagnostics::new();
        let Self {
            project,
            inline_usages,
        } = self;
        let ProjectTable {
            name,
            publisher,
            version,
            sources,
            license,
            description,
            topics,
            metamodel,
            maintainers,
            stdlib,
            root,
            urls,
            sources_at,
            sources_key_at,
            stdlib_at,
            table_at,
            root_at,
        } = project;

        let publisher = collect(
            resolve_property(publisher, "publisher", workspace, |group| {
                group.publisher.clone()
            }),
            &mut report,
        );
        let version = collect(
            resolve_property(version, "version", workspace, |group| group.version.clone()),
            &mut report,
        );
        let license = collect(
            resolve_optional(license, "license", workspace, |group| group.license.clone()),
            &mut report,
        )
        .flatten();
        let topics = collect(
            resolve_optional(topics, "topics", workspace, |group| group.topics.clone()),
            &mut report,
        )
        .flatten()
        .unwrap_or_default();
        let maintainers = collect(
            resolve_optional(maintainers, "maintainers", workspace, |group| {
                group.maintainers.clone()
            }),
            &mut report,
        )
        .flatten()
        .unwrap_or_default();
        // The outer `Option` is whether the key resolved at all, as
        // opposed to being absent; the checks below are skipped when it did
        // not.
        let metamodel = collect(
            resolve_optional(metamodel, "metamodel", workspace, |group| {
                group.metamodel.clone()
            }),
            &mut report,
        );
        // Mandatory, checked after inheritance so that a marker satisfies it.
        let metamodel = match metamodel {
            None => None,
            Some(None) => {
                report.push(
                    Diagnostic::error(format!(
                        "missing key `metamodel` in {};\nevery project declares one of {list}",
                        KeyLocation::Table(TABLE.to_owned()),
                        list = KnownMetamodel::RECOGNIZED,
                    ))
                    .at_opt(table_at.clone()),
                );
                None
            }
            Some(Some(value)) => Some(value),
        };
        let urls = resolve_urls(urls, workspace, &mut report);

        let mut usages = Vec::with_capacity(inline_usages.len());
        for entry in inline_usages {
            match entry {
                MemberUsage::Declared(usage) => usages.push(usage),
                MemberUsage::Inherited {
                    publisher,
                    name,
                    from,
                    at,
                } => match from_group_usage(member_of, publisher.as_ref(), &name, &from, at) {
                    Ok(usage) => usages.push(usage),
                    Err(problem) => report.push(problem),
                },
            }
        }

        // `root` is judged now, against the effective metamodel.
        let location = KeyLocation::Table(TABLE.to_owned());
        let family = metamodel.as_ref().map(|known| known.family);
        let root_written = root.is_some();
        let root = match (root, family) {
            (None, _) => None,
            // A string in the form a `sources` entry takes.
            (Some(toml::Value::String(raw)), Some(MetamodelFamily::Syside)) => {
                match root_path(&raw) {
                    Ok(path) => Some(path),
                    Err(problem) => {
                        report.push(Diagnostic::error(problem.to_string()).at_opt(root_at.clone()));
                        None
                    }
                }
            }
            (Some(other), Some(MetamodelFamily::Syside)) => {
                report.push(
                    Diagnostic::error(format!(
                        "`root` in {location} must be a string, but it is {}",
                        describe(other.type_str())
                    ))
                    .at_opt(root_at.clone()),
                );
                None
            }
            // Only a warning, whatever the value; the project is built from
            // `sources`.
            (Some(_), Some(MetamodelFamily::Omg)) => {
                report.push(
                    Diagnostic::from(ReadWarning::ForeignSchemaKey {
                        location: location.clone(),
                        key: "root".to_owned(),
                        supported_by: MetamodelFamily::Syside,
                    })
                    .at_opt(root_at.clone()),
                );
                None
            }
            // No family to judge against: the metamodel is missing or
            // failed to resolve, and that is already in the report.
            (Some(_), None) => None,
        };

        // An OMG project lists its files in `sources`; a Syside one names
        // `root` and lists none. Without a family neither is judged: the
        // missing metamodel is already in the report.
        let syside = family == Some(MetamodelFamily::Syside);
        if family == Some(MetamodelFamily::Omg) && sources.is_none() {
            report.push(missing_sources().at_opt(table_at.clone()));
        }
        if syside && sources.is_some() {
            report.push(
                Diagnostic::error(format!(
                    "`sources` in {location} is not used by the Syside metamodel; a Syside \
                     project names `root`,\nand its other files are reached from it"
                ))
                .at_opt(sources_key_at.or_else(|| table_at.clone())),
            );
        }
        // A `root` that was written and refused above is not also missing.
        if syside && !root_written {
            report.push(
                Diagnostic::error(format!(
                    "missing key `root` in {location}; the Syside metamodel requires it"
                ))
                .at_opt(table_at.clone()),
            );
        }

        // The spec kind bounds which language `sources` and `root` may
        // name. Checked here because the metamodel may be inherited.
        if let (Some(root), Some(kind)) = (root.as_ref(), metamodel.as_ref())
            && let Err(problem) = admitted_source(PathKey::Root, root, kind)
        {
            report.push(problem.at_opt(root_at.or_else(|| table_at.clone())));
        }
        if let (Some(sources), Some(kind)) = (sources.as_ref(), metamodel.as_ref()) {
            for (index, entry) in sources.iter().enumerate() {
                if let Err(problem) = admitted_source(PathKey::Sources, entry, kind) {
                    report.push(
                        problem.at_opt(
                            sources_at
                                .get(index)
                                .cloned()
                                .flatten()
                                .or_else(|| table_at.clone()),
                        ),
                    );
                }
            }
        }

        // `stdlib` needs a publisher normalizing to `omg` and an OMG
        // metamodel, declared or inherited.
        if stdlib.is_some()
            && let Some(publisher) = publisher.as_ref()
            && let Some(kind) = metamodel.as_ref()
            && (!publisher.is_stdlib_publisher() || kind.family != MetamodelFamily::Omg)
        {
            report.push(
                Diagnostic::error(format!(
                    "`stdlib` is only allowed for the standard library itself: a publisher \
                     normalizing to `omg` and an OMG metamodel;\n\
                     found publisher `{publisher}` and {}",
                    kind.describe()
                ))
                .at_opt(stdlib_at),
            );
        }

        report.sort_by_position();
        let files = match (family, sources, root) {
            (Some(MetamodelFamily::Omg), Some(sources), _) => Some(ProjectFiles::Sources(sources)),
            (Some(MetamodelFamily::Syside), None, Some(root)) => Some(ProjectFiles::Root(root)),
            _ => None,
        };
        match (publisher, version, files, metamodel, urls) {
            (Some(publisher), Some(version), Some(files), Some(metamodel), Some(urls)) => report
                .into_result(ResolvedProject {
                    name,
                    publisher,
                    version,
                    files,
                    license,
                    description,
                    topics,
                    metamodel,
                    maintainers,
                    stdlib,
                    urls,
                    usages,
                }),
            _ => Err(report),
        }
    }
}

fn collect<T>(result: Result<T, Diagnostic>, report: &mut Diagnostics) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(problem) => {
            report.push(problem);
            None
        }
    }
}

/// The resolved `urls`, or `None` with every key that does not resolve
/// reported.
fn resolve_urls(
    urls: Option<MetaProperty<Urls>>,
    workspace: Option<&WorkspaceConfig>,
    report: &mut Diagnostics,
) -> Option<ResolvedUrls> {
    let url = |get: fn(&ResolvedUrls) -> &Option<Iri<String>>| {
        move |group: &GroupProperties| {
            let urls = group.urls.as_ref()?;
            get(urls).clone()
        }
    };
    match urls {
        None => Some(ResolvedUrls::default()),
        // Whole-table inheritance takes the group's `urls` as it is.
        Some(MetaProperty::Inherited(inherited)) => collect(
            from_group(&inherited, "urls", workspace, |group| group.urls.clone()),
            report,
        ),
        Some(MetaProperty::Provided(urls)) => {
            let website = collect(
                resolve_optional(
                    urls.website,
                    "urls.website",
                    workspace,
                    url(|urls| &urls.website),
                ),
                report,
            );
            let documentation = collect(
                resolve_optional(
                    urls.documentation,
                    "urls.documentation",
                    workspace,
                    url(|urls| &urls.documentation),
                ),
                report,
            );
            let repository = collect(
                resolve_optional(
                    urls.repository,
                    "urls.repository",
                    workspace,
                    url(|urls| &urls.repository),
                ),
                report,
            );
            Some(ResolvedUrls {
                website: website?,
                documentation: documentation?,
                repository: repository?,
            })
        }
    }
}

/// A project read as a workspace member: the workspace's config, and the
/// member's `members` entry.
#[derive(Clone, Copy, Debug)]
pub(super) struct MemberOf<'a> {
    pub config: &'a WorkspaceConfig,
    /// Relative to the workspace root, with normal components only.
    pub path: &'a Utf8UnixPath,
}

/// An entry that gives only the identity plus a marker takes the
/// matching group entry whole. Entries are matched by publisher and name,
/// compared literally, so an opt-in must spell both exactly as the group
/// entry does, including declaring no publisher for a standard-library
/// entry.
/// The group entry an opt-in names, as the member inherits it (see
/// [`Usage::inherited_by`]).
fn from_group_usage(
    member_of: Option<MemberOf<'_>>,
    publisher: Option<&IndexPublisher>,
    name: &IndexName,
    from: &InheritFrom,
    at: Option<Position>,
) -> Result<Usage, Diagnostic> {
    let label = match publisher {
        Some(publisher) => format!("usage `{publisher}/{name}`"),
        None => format!("usage `{name}`"),
    };
    let Some(member_of) = member_of else {
        return Err(not_a_member(&label, from, at));
    };
    let group = group_named(&label, from, at.clone(), Some(member_of.config))?;
    let entry = group
        .inline_usages
        .iter()
        .find(|usage| {
            // Compared literally, and absence is part of the spelling: a
            // group entry that declares no publisher is a standard-library
            // usage, and only an opt-in that likewise declares none names it.
            let publisher_matches = match (publisher, usage.publisher()) {
                (Some(wanted), Some(declared)) => wanted.as_str() == declared.as_str(),
                (None, None) => true,
                _ => false,
            };
            publisher_matches && usage.name().as_str() == name.as_str()
        })
        .cloned()
        .ok_or_else(|| {
            Diagnostic::error(format!(
                "{label} inherits from {from}, which has no entry with that publisher and name"
            ))
            .at_opt(at.clone())
        })?;
    let path = entry.local_path().map(ToString::to_string);
    entry.inherited_by(member_of.path).ok_or_else(|| {
        Diagnostic::error(format!(
            "{label} inherits from {from} the path `{path}`, which is this member itself",
            path = path.unwrap_or_default()
        ))
        .at_opt(at)
    })
}

/// The missing-`sources` error, one text per family. The Syside text
/// says where `root` fits: the schema needs `sources` like the OMG one.
fn missing_sources() -> Diagnostic {
    let location = KeyLocation::Table(TABLE.to_owned());
    Diagnostic::error(format!(
        "missing key `sources` in {location}; the OMG metamodel requires it\n\
         (a project with no source files writes `sources = []`)"
    ))
}

#[cfg(test)]
#[path = "./project_tests.rs"]
mod tests;
