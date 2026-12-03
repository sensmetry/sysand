// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

//! Core types for interchange projects, based on the KerML 1.0 spec with
//! extensions.
//!
//! IMPORTANT: when updating any of these types, update the corresponding
//! bindings' types (in `_model.py` for Python and various Java classes)

use crate::paths::{DirectoryPath, FilePath, PathKind, UnixPathError, parse_unix_path};
use std::{clone::Clone, collections::HashSet, fmt::Display, hash::Hash};

use digest::array::{Array, typenum};
use fluent_uri::Iri;
use icu_properties::props::GeneralCategoryGroup;
use indexmap::IndexMap;
#[cfg(feature = "python")]
use pyo3::{FromPyObject, IntoPyObject, pyclass};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use typed_path::{Utf8UnixPath, Utf8UnixPathBuf};

use crate::manifest::{
    common,
    diagnostics::{
        Diagnostic, Diagnostics, KeyLocation, ReadWarning, UnknownKeys, Validated, missing_key,
    },
};
use crate::project::utils::{self, Identifier};
use crate::purl::parse_sysand_purl;
use crate::symbols::Language;
use crate::utils::{
    CASE_MAPPER, GENERAL_CATEGORY, IGNORABLE, NFKC_NORMALIZER, NFKD_NORMALIZER,
    PROJECT_FIELD_ASCII_PUNCTUATION, PURL_NAME_SEPARATOR, PURL_SEPARATOR, Sha256HexDigest,
    UNNORMALIZED_PURL_SEPARATOR, XID_CONTINUE,
};

/// The two families of `metamodel` values Sysand recognizes: the OMG
/// specifications, and the Syside metamodels that extend them and mirror
/// the OMG value they extend.
///
/// A manifest key may belong to the schema of one family only (`root` is
/// Syside's). The full parse of a metamodel value (specification kind and
/// release date) is [`Metamodel`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MetamodelFamily {
    /// `https://www.omg.org/spec/<spec-kind>/<date>`
    Omg,
    /// `https://www.sysand.com/spec/<spec-kind>/<date>`
    Syside,
}

impl MetamodelFamily {
    /// The prefix every metamodel value of this family starts with, up to
    /// and including the trailing `/`.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Omg => "https://www.omg.org/spec/",
            Self::Syside => "https://www.sysand.com/spec/",
        }
    }

    /// The host of [`Self::prefix`], without its `www.`.
    pub fn host(self) -> &'static str {
        match self {
            Self::Omg => "omg.org",
            Self::Syside => "sysand.com",
        }
    }
}

impl Display for MetamodelFamily {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Omg => "OMG",
            Self::Syside => "Syside",
        })
    }
}

/// The specification a metamodel value names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpecKind {
    SysMl,
    KerMl,
}

impl SpecKind {
    /// The segment a metamodel value spells this specification with.
    pub fn segment(self) -> &'static str {
        match self {
            Self::SysMl => "SysML",
            Self::KerMl => "KerML",
        }
    }

    /// The extension every source file of a project with this
    /// specification has.
    pub fn file_ext(self) -> &'static str {
        match self {
            Self::SysMl => ".sysml",
            Self::KerMl => ".kerml",
        }
    }

    /// Whether a source file of this language belongs to a project with
    /// this specification.
    ///
    /// A `KerML` project admits `.kerml` files only; a `SysML` project
    /// admits `.sysml` and `.kerml`, SysML being layered on KerML. Both
    /// families answer this the same way.
    pub fn admits(self, language: Language) -> bool {
        match (self, language) {
            (Self::KerMl, Language::KerML) => true,
            (Self::KerMl, Language::SysML) => false,
            (Self::SysMl, _) => true,
        }
    }

    fn parse(segment: &str) -> Option<Self> {
        match segment {
            "SysML" => Some(Self::SysMl),
            "KerML" => Some(Self::KerMl),
            _ => None,
        }
    }
}

impl Display for SpecKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.segment())
    }
}

/// Why a `metamodel` value is not a metamodel.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum MetamodelParseError {
    #[error("`{value}` is not a URL")]
    NotUrl {
        value: String,
        #[source]
        error: fluent_uri::ParseError,
    },
    /// The prefix of a recognized metamodel, but not a release after it.
    #[error(
        "metamodel `{metamodel}` has an invalid release `{release}`; a release is eight digits \
         `20YYMMNN`, with month `MM` between `01` and `12`"
    )]
    InvalidRelease { metamodel: String, release: String },
}

/// A project's `metamodel`, parsed.
///
/// A value of the form `<family prefix><spec-kind>/<release>` is `Known`.
/// A value with a recognized `<family prefix><spec-kind>/` but anything
/// other than a release after it does not parse. Every other IRI is
/// `Other`, including a misspelled prefix or spec kind; the warning for an
/// unrecognized value on a family's host lists the recognized ones.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Metamodel {
    Known(KnownMetamodel),
    Other(Iri<String>),
}

impl Metamodel {
    /// Nothing is trimmed: a trailing `/` makes the release invalid, so
    /// that a value is recognized under exactly one spelling and `Display`
    /// returns the value it was parsed from.
    pub fn parse(metamodel: &str) -> Result<Self, MetamodelParseError> {
        let Some((family, spec, release)) = Self::split_known(metamodel) else {
            return match Iri::parse(metamodel.to_owned()) {
                Ok(iri) => Ok(Self::Other(iri)),
                Err((error, value)) => Err(MetamodelParseError::NotUrl { value, error }),
            };
        };
        let Some(release) = MetamodelRelease::parse(release) else {
            return Err(MetamodelParseError::InvalidRelease {
                metamodel: metamodel.to_owned(),
                release: release.to_owned(),
            });
        };
        Ok(Self::Known(KnownMetamodel {
            family,
            spec,
            release,
        }))
    }

    fn split_known(metamodel: &str) -> Option<(MetamodelFamily, SpecKind, &str)> {
        [MetamodelFamily::Omg, MetamodelFamily::Syside]
            .into_iter()
            .find_map(|family| {
                let (spec, release) = metamodel.strip_prefix(family.prefix())?.split_once('/')?;
                Some((family, SpecKind::parse(spec)?, release))
            })
    }

    pub fn known(&self) -> Option<&KnownMetamodel> {
        match self {
            Self::Known(known) => Some(known),
            Self::Other(_) => None,
        }
    }

    /// The schema a project's manifest is validated against: the OMG one
    /// unless the project declares a recognized Syside metamodel.
    ///
    /// A project without a `metamodel` is treated as an OMG-metamodel
    /// project; an unrecognized value is validated against the OMG schema
    /// too.
    pub fn schema_family(metamodel: Option<&Self>) -> MetamodelFamily {
        metamodel
            .and_then(Self::known)
            .map_or(MetamodelFamily::Omg, |known| known.family)
    }

    /// How a message names a project's metamodel: "the OMG metamodel
    /// `<url>`", "no declared metamodel (OMG assumed)" or "the unrecognized
    /// metamodel `<url>`". Written to follow "uses" in a sentence.
    pub fn describe(metamodel: Option<&Self>) -> String {
        match metamodel {
            Some(Self::Known(known)) => known.describe(),
            Some(Self::Other(iri)) => format!("the unrecognized metamodel `{iri}`"),
            None => "no declared metamodel (OMG assumed)".to_owned(),
        }
    }
}

impl Display for Metamodel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Known(known) => known.fmt(f),
            Self::Other(iri) => f.write_str(iri.as_str()),
        }
    }
}

impl From<Metamodel> for String {
    fn from(value: Metamodel) -> Self {
        match value {
            Metamodel::Known(known) => known.to_string(),
            Metamodel::Other(iri) => iri.into_string(),
        }
    }
}

/// A recognized metamodel: `<family prefix><spec-kind>/<release>`. Every
/// field is valid on its own, so any combination is a valid metamodel.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct KnownMetamodel {
    pub family: MetamodelFamily,
    pub spec: SpecKind,
    pub release: MetamodelRelease,
}

impl KnownMetamodel {
    /// The values a `model.toml` recognizes, as a message lists them.
    pub const RECOGNIZED: &'static str = "`https://www.omg.org/spec/KerML/<date>`, \
         `https://www.omg.org/spec/SysML/<date>`, \
         `https://www.sysand.com/spec/KerML/<date>` or \
         `https://www.sysand.com/spec/SysML/<date>`";

    /// The OMG metamodel of `spec` at `release`.
    pub fn omg(spec: SpecKind, release: MetamodelRelease) -> Self {
        Self {
            family: MetamodelFamily::Omg,
            spec,
            release,
        }
    }

    /// How a message names this metamodel: "the OMG metamodel `<url>`".
    pub fn describe(&self) -> String {
        format!("the {} metamodel `{self}`", self.family)
    }

    /// The recognized metamodel a raw `metamodel` value names: `None` when
    /// the value is not an IRI, names some other metamodel, or has a
    /// malformed release.
    pub fn recognize(value: &str) -> Option<Self> {
        // ast-grep-ignore: dot-ok
        match Metamodel::parse(value).ok()? {
            Metamodel::Known(known) => Some(known),
            Metamodel::Other(_) => None,
        }
    }
}

impl Display for KnownMetamodel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}{}/{}",
            self.family.prefix(),
            self.spec.segment(),
            self.release
        )
    }
}

/// A metamodel release: `20yymmxx`, where `yy` and `xx` are pairs of
/// digits and `1 <= mm <= 12`. The last pair is unspecified: releases are
/// not necessarily on a given day.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum MetamodelRelease {
    /// The SysML v2 / KerML release of 2025-02-01.
    Release20250201,
    /// A well-formed release this version of Sysand does not know.
    Other(UnknownRelease),
}

/// The value of [`MetamodelRelease::Other`], well formed by construction.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct UnknownRelease(String);

impl MetamodelRelease {
    pub fn parse(release: &str) -> Option<Self> {
        if release == "20250201" {
            return Some(Self::Release20250201);
        }
        let rest = release.strip_prefix("20")?;
        let &[_, _, tens, ones, _, _] = rest.as_bytes() else {
            return None;
        };
        if !rest.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let month = (tens - b'0') * 10 + (ones - b'0');
        if !(1..=12).contains(&month) {
            return None;
        }
        Some(Self::Other(UnknownRelease(release.to_owned())))
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Release20250201 => "20250201",
            Self::Other(UnknownRelease(release)) => release,
        }
    }
}

impl Display for MetamodelRelease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The file a project's information is written to, in a KPAR and in a
/// json project directory alike.
pub const PROJECT_JSON_FILE: &str = ".project.json";
/// The file a project's metadata is written to.
pub const META_JSON_FILE: &str = ".meta.json";

/// Prefix shared between SysML v2 metamodel and standard libs
pub const SYSML_SPEC_PREFIX: &str = "https://www.omg.org/spec/SysML/";
/// Prefix shared between KerML metamodel and standard libs
pub const KERML_SPEC_PREFIX: &str = "https://www.omg.org/spec/KerML/";

pub const LICENSE_EXPRESSION_HELP: &str = "\
    see https://spdx.github.io/spdx-spec/v3.0.1/annexes/spdx-license-expressions/\n\
    for the syntax and https://spdx.org/licenses/ for the list of license identifiers;\n\
    for custom licenses, use `LicenseRef-My-custom-license`";

/// An OMG standard-library KPAR IRI, split into its segments.
///
/// The standard libraries are published at
/// `https://www.omg.org/spec/<KerML|SysML>/<date>/<stem>.kpar`.
/// A usage naming one of those IRIs may omit its `publisher`, and no
/// other usage may, so the shape is pinned:
/// exactly one eight-digit date segment, exactly one non-empty stem
/// ending in `.kpar`, and nothing after it. A query or a fragment lands
/// in the stem and so fails the suffix: the exemption is granted to the
/// IRI as written.
///
/// The `sysand.com` spec family is not matched: those IRIs name a
/// *metamodel*, never a library.
///
/// This is a shape rule: the date need not be a valid
/// [`MetamodelRelease`], and the stem need not name a library OMG
/// publishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OmgStdlibIri<'a> {
    pub spec: SpecKind,
    /// The eight-digit date segment.
    pub date: &'a str,
    /// The file name without `.kpar`. It is not always the library's
    /// declared name; for the name see [`crate::stdlib::std_lib_name`].
    pub stem: &'a str,
}

impl<'a> OmgStdlibIri<'a> {
    /// `iri` split into its segments, or `None` if it is not an OMG
    /// standard-library KPAR IRI.
    pub fn parse(iri: &'a str) -> Option<Self> {
        let (spec, rest) = if let Some(rest) = iri.strip_prefix(KERML_SPEC_PREFIX) {
            (SpecKind::KerMl, rest)
        } else {
            (SpecKind::SysMl, iri.strip_prefix(SYSML_SPEC_PREFIX)?)
        };
        let (date, file) = rest.split_once('/')?;
        (date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit())).then_some(())?;
        let stem = file.strip_suffix(".kpar")?;
        (!stem.is_empty() && !stem.contains('/')).then_some(Self { spec, date, stem })
    }
}

/// Whether an IRI is an OMG standard-library KPAR IRI, as
/// [`OmgStdlibIri::parse`] decides.
///
/// This is a shape rule: it does not tell whether this Sysand embeds a
/// release at the IRI.
pub fn is_omg_stdlib_iri(iri: &str) -> bool {
    OmgStdlibIri::parse(iri).is_some()
}

/// The `<stem>` of an OMG standard-library KPAR IRI, or `None` if the
/// IRI is not one. See [`OmgStdlibIri`] for the shape.
pub fn omg_stdlib_stem(iri: &str) -> Option<&str> {
    OmgStdlibIri::parse(iri).map(|parsed| parsed.stem)
}

/// A dependency on another interchange project. In the dependency solver,
/// usages are treated as referring to the same project iff they derive the
/// same `Identifier`. A project declares each dependency once: two of its
/// usages that derive the same `Identifier` are refused when it is
/// validated ([`InterchangeProjectValidationError::DuplicateUsage`]). A
/// solution contains one instance per identifier, which the usages of every
/// project depending on it accept (in particular, it satisfies all their
/// version constraints)
///
/// A typed usage (any kind but [`Self::Resource`]) names its project by
/// `publisher` and `name`, which must match the project's own exactly,
/// without any normalization; locking checks this.
///
/// `.project.json` stores every kind as a bare object with no kind key, so
/// the kind is decided by which keys are present (see [`Usage`] for how).
#[derive(Eq, Clone, PartialEq, Serialize, Deserialize, Hash, Debug)]
#[cfg_attr(
    feature = "python",
    derive(FromPyObject, IntoPyObject),
    pyo3(from_item_all)
)]
#[serde(
    untagged,
    from = "Usage<Iri, VersionReq, DirPath, ArchivePath, Publisher, Name, IdxPublisher, IdxName>"
)]
pub enum InterchangeProjectUsageG<
    Iri,
    VersionReq,
    DirPath,
    ArchivePath,
    Publisher,
    Name,
    IdxPublisher,
    IdxName,
> {
    /// Untyped usage, the only shape KerML 1.0 specifies. Kept for
    /// compatibility with the spec. `resource` serves two roles at once: it is
    /// the project's identity (i.e. directly used as its `Identifier`), and,
    /// depending on its scheme, possibly also a location to fetch from (e.g.
    /// `pkg:sysand` vs `https`).
    /// `model.toml` has no such kind.
    /// Resolution is not defined, so it's implementation-specific.
    /// We generally treat the same project referenced via different IRIs as
    /// different projects. Typed usages (all other shapes) separate the two roles:
    /// identity is always publisher+name, and the source is explicit.
    // `rename_all` does not apply to enum variant fields if applied on
    // the whole enum
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "python", pyo3(from_item_all))]
    Resource {
        resource: Iri, // TODO: We should have a fallback for invalid IRIs
        #[serde(skip_serializing_if = "Option::is_none")]
        version_constraint: Option<VersionReq>,
    },
    /// The project in the directory `dir`, relative to the root
    /// of the project declaring the usage. `publisher` and `name` are
    /// *written* as the values found at `dir` are written, without any
    /// normalization, as a KPAR carries them. Resolving the usage
    /// normalizes: the identity check at the target compares the
    /// normalized pair.
    /// No version constraint, as the directory contains a single version
    // TODO: should absolute paths also be supported (like Cargo)?
    #[cfg_attr(feature = "python", pyo3(from_item_all))]
    Directory {
        dir: DirPath,
        publisher: Publisher,
        name: Name,
    },
    /// The project KPAR at `kpar_path`, relative to the root of
    /// the project declaring the usage.
    /// Project must be at the archive root
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "python", pyo3(from_item_all))]
    KparPath {
        kpar_path: ArchivePath,
        publisher: Publisher,
        name: Name,
    },
    /// The project KPAR at the `http(s)` URL `kpar_url`. No version
    /// constraint, as the URL names a single KPAR. Its identifier is
    /// `kpar_url`.
    ///
    /// `publisher` is absent exactly for an OMG standard-library IRI (see
    /// [`is_omg_stdlib_iri`]), whose KPARs declare no publisher.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "python", pyo3(from_item_all))]
    RemoteKpar {
        kpar_url: Iri,
        #[serde(skip_serializing_if = "Option::is_none")]
        publisher: Option<Publisher>,
        name: Name,
    },
    /// The project `publisher`/`name` from the configured indexes, or from
    /// any other source that resolves by identity (the local environment,
    /// workspace members).
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "python", pyo3(from_item_all))]
    Index {
        publisher: IdxPublisher,
        name: IdxName,
        version_constraint: VersionReq,
    },
}

/// Whether `url` has the `http` or `https` scheme, the schemes a remote
/// KPAR usage accepts.
pub fn is_http_url(url: &Iri<String>) -> bool {
    let scheme = url.scheme().as_str();
    scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
}

/// Parse how a directory or KPAR usage spells its project, as
/// `publisher`/`name`
fn parse_project_usage_spelling(
    publisher: &str,
    name: &str,
) -> Result<(ProjectPublisher, ProjectName), InterchangeProjectValidationError> {
    let project_publisher =
        ProjectPublisher::parse(publisher.to_owned()).map_err(|(publisher, source)| {
            InterchangeProjectValidationError::InvalidUsagePublisher {
                publisher,
                name: name.to_owned(),
                source,
            }
        })?;
    let project_name = ProjectName::parse(name.to_owned()).map_err(|(name, source)| {
        InterchangeProjectValidationError::InvalidUsageName {
            publisher: publisher.to_owned(),
            name,
            source,
        }
    })?;
    Ok((project_publisher, project_name))
}

/// Parse how an index usage spells its project, as `publisher`/`name`.
/// Any other spelling would make the usage's identifier fall back to a
/// percent-encoded IRI that no index routes
pub fn parse_index_usage_spelling(
    publisher: &str,
    name: &str,
) -> Result<(IndexPublisher, IndexName), InterchangeProjectValidationError> {
    let index_publisher = IndexPublisher::parse(publisher).map_err(|e| {
        InterchangeProjectValidationError::InvalidIndexUsagePublisher {
            publisher: e.value,
            name: name.to_owned(),
        }
    })?;
    let index_name = IndexName::parse(name).map_err(|e| {
        InterchangeProjectValidationError::InvalidIndexUsageName {
            publisher: publisher.to_owned(),
            name: e.value,
        }
    })?;
    Ok((index_publisher, index_name))
}

/// How [`InterchangeProjectUsageG`] is read. The variants are tried in
/// declaration order, and the first one that accepts the keys present wins.
///
/// Every typed kind rejects a key it does not know (`deny_unknown_fields`,
/// which serde only offers per struct, hence the structs here). Without a
/// kind key, an unknown key could change what an entry means unnoticed
/// (a future `git` key on an index usage would be read as an index usage);
/// such an entry matches no kind and fails to parse.
///
/// A resource usage, the shape KerML specifies, ignores unknown keys.
#[derive(Deserialize)]
#[serde(untagged)]
enum Usage<Iri, VersionReq, DirPath, ArchivePath, Publisher, Name, IdxPublisher, IdxName> {
    Resource(ResourceUsage<Iri, VersionReq>),
    Directory(DirectoryUsage<DirPath, Publisher, Name>),
    KparPath(KparPathUsage<ArchivePath, Publisher, Name>),
    RemoteKpar(RemoteKparUsage<Iri, Publisher, Name>),
    Index(IndexUsage<VersionReq, IdxPublisher, IdxName>),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResourceUsage<Iri, VersionReq> {
    resource: Iri,
    version_constraint: Option<VersionReq>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectoryUsage<Path, Publisher, Name> {
    dir: Path,
    publisher: Publisher,
    name: Name,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct KparPathUsage<Path, Publisher, Name> {
    kpar_path: Path,
    publisher: Publisher,
    name: Name,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RemoteKparUsage<Iri, Publisher, Name> {
    kpar_url: Iri,
    publisher: Option<Publisher>,
    name: Name,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IndexUsage<VersionReq, IdxPublisher, IdxName> {
    publisher: IdxPublisher,
    name: IdxName,
    version_constraint: VersionReq,
}

impl<Iri, VersionReq, DirPath, ArchivePath, Publisher, Name, IdxPublisher, IdxName>
    From<Usage<Iri, VersionReq, DirPath, ArchivePath, Publisher, Name, IdxPublisher, IdxName>>
    for InterchangeProjectUsageG<
        Iri,
        VersionReq,
        DirPath,
        ArchivePath,
        Publisher,
        Name,
        IdxPublisher,
        IdxName,
    >
{
    fn from(
        usage: Usage<Iri, VersionReq, DirPath, ArchivePath, Publisher, Name, IdxPublisher, IdxName>,
    ) -> Self {
        match usage {
            Usage::Resource(ResourceUsage {
                resource,
                version_constraint,
            }) => Self::Resource {
                resource,
                version_constraint,
            },
            Usage::Directory(DirectoryUsage {
                dir,
                publisher,
                name,
            }) => Self::Directory {
                dir,
                publisher,
                name,
            },
            Usage::KparPath(KparPathUsage {
                kpar_path,
                publisher,
                name,
            }) => Self::KparPath {
                kpar_path,
                publisher,
                name,
            },
            Usage::RemoteKpar(RemoteKparUsage {
                kpar_url,
                publisher,
                name,
            }) => Self::RemoteKpar {
                kpar_url,
                publisher,
                name,
            },
            Usage::Index(IndexUsage {
                publisher,
                name,
                version_constraint,
            }) => Self::Index {
                publisher,
                name,
                version_constraint,
            },
        }
    }
}

pub type InterchangeProjectUsageRaw =
    InterchangeProjectUsageG<String, String, String, String, String, String, String, String>;
pub type InterchangeProjectUsage = InterchangeProjectUsageG<
    Iri<String>,
    semver::VersionReq,
    DirectoryPath,
    FilePath,
    ProjectPublisher,
    ProjectName,
    IndexPublisher,
    IndexName,
>;

impl InterchangeProjectUsageRaw {
    /// Caller is responsible for identifying the project when reporting the error
    pub fn validate(&self) -> Result<InterchangeProjectUsage, InterchangeProjectValidationError> {
        match self {
            Self::Resource {
                resource,
                version_constraint,
            } => {
                // Reject malformed or non-normalized `pkg:sysand` IRIs here, so
                // users get an actionable error with a suggested normalized form
                // before a downstream "not found".
                parse_sysand_purl(resource).map_err(|e| {
                    InterchangeProjectValidationError::MalformedUsageSysandPurl {
                        iri: resource.clone(),
                        source: e,
                    }
                })?;
                // `urn:sysand` identifiers are internal to Sysand; a project
                // is used by its publisher and name
                if utils::is_urn_sysand(resource) {
                    return Err(InterchangeProjectValidationError::UrnSysandUsage(
                        resource.clone(),
                    ));
                }

                Ok(InterchangeProjectUsage::Resource {
                    resource: Iri::parse(resource.clone()).map_err(|(e, val)| {
                        InterchangeProjectValidationError::InvalidUsageResource(val, e)
                    })?,

                    version_constraint: version_constraint
                        .as_ref()
                        .map(|c| {
                            semver::VersionReq::parse(c).map_err(|e| {
                                InterchangeProjectValidationError::InvalidUsageVersionConstraint {
                                    resource: resource.to_owned(),
                                    constraint: c.to_owned(),
                                    source: e,
                                }
                            })
                        })
                        .transpose()?,
                })
            }
            Self::Directory {
                dir: path,
                publisher,
                name,
            } => match DirectoryPath::parse(path.as_str()) {
                Ok(dir) => {
                    let (publisher, name) = parse_project_usage_spelling(publisher, name)?;
                    Ok(InterchangeProjectUsage::Directory {
                        dir,
                        publisher,
                        name,
                    })
                }
                Err(e) => Err(InterchangeProjectValidationError::InvalidUsagePath {
                    publisher: publisher.clone(),
                    name: name.clone(),
                    source: e,
                }),
            },
            Self::KparPath {
                kpar_path,
                publisher,
                name,
            } => match FilePath::parse(kpar_path.as_str()) {
                Ok(kpar_path) => {
                    let (publisher, name) = parse_project_usage_spelling(publisher, name)?;
                    Ok(InterchangeProjectUsage::KparPath {
                        kpar_path,
                        publisher,
                        name,
                    })
                }
                Err(e) => Err(InterchangeProjectValidationError::InvalidUsagePath {
                    publisher: publisher.clone(),
                    name: name.clone(),
                    source: e,
                }),
            },
            Self::RemoteKpar {
                kpar_url,
                publisher,
                name,
            } => {
                let url = Iri::parse(kpar_url.clone()).map_err(|(e, val)| {
                    InterchangeProjectValidationError::InvalidUsageResource(val, e)
                })?;
                if !is_http_url(&url) {
                    return Err(InterchangeProjectValidationError::RemoteKparUsageNotHttp(
                        kpar_url.clone(),
                    ));
                }
                let (publisher, name) = match publisher {
                    Some(publisher) => {
                        let (publisher, name) = parse_project_usage_spelling(publisher, name)?;
                        (Some(publisher), name)
                    }
                    None if is_omg_stdlib_iri(kpar_url) => (
                        None,
                        ProjectName::parse(name.clone()).map_err(|(name, source)| {
                            InterchangeProjectValidationError::InvalidRemoteKparUsageName {
                                kpar_url: kpar_url.clone(),
                                name,
                                source,
                            }
                        })?,
                    ),
                    None => {
                        return Err(
                            InterchangeProjectValidationError::RemoteKparUsageNoPublisher {
                                kpar_url: kpar_url.clone(),
                                name: name.clone(),
                            },
                        );
                    }
                };
                Ok(InterchangeProjectUsage::RemoteKpar {
                    kpar_url: url,
                    publisher,
                    name,
                })
            }
            Self::Index {
                publisher,
                name,
                version_constraint,
            } => {
                let (index_publisher, index_name) = parse_index_usage_spelling(publisher, name)?;
                let version_constraint =
                    semver::VersionReq::parse(version_constraint).map_err(|e| {
                        InterchangeProjectValidationError::InvalidIndexUsageVersionConstraint {
                            publisher: publisher.clone(),
                            name: name.clone(),
                            constraint: version_constraint.clone(),
                            source: e,
                        }
                    })?;
                Ok(InterchangeProjectUsage::Index {
                    publisher: index_publisher,
                    name: index_name,
                    version_constraint,
                })
            }
        }
    }
}

impl<Iri, VersionReq, DirPath, ArchivePath, Publisher, Name, IdxPublisher, IdxName>
    InterchangeProjectUsageG<
        Iri,
        VersionReq,
        DirPath,
        ArchivePath,
        Publisher,
        Name,
        IdxPublisher,
        IdxName,
    >
{
    /// Typed usages (all non-`Resource`) are treated specially in some places,
    /// as e.g. if they resolve to invalid projects, it can't be ignored
    pub fn is_typed(&self) -> bool {
        !matches!(
            self,
            Self::Resource {
                resource: _,
                version_constraint: _
            }
        )
    }

    /// The `publisher` and `name` of a typed usage; `None` for a resource
    /// usage and a standard-library `kpar_url` usage, which declares no
    /// publisher
    pub fn typed_publisher_name(&self) -> Option<(&str, &str)>
    where
        Publisher: AsRef<str>,
        Name: AsRef<str>,
        IdxPublisher: AsRef<str>,
        IdxName: AsRef<str>,
    {
        match self {
            Self::Resource {
                resource: _,
                version_constraint: _,
            } => None,
            Self::Directory {
                publisher,
                name,
                dir: _,
            }
            | Self::KparPath {
                publisher,
                name,
                kpar_path: _,
            } => Some((publisher.as_ref(), name.as_ref())),
            Self::RemoteKpar {
                publisher,
                name,
                kpar_url: _,
            } => publisher.as_ref().map(|p| (p.as_ref(), name.as_ref())),
            Self::Index {
                publisher,
                name,
                version_constraint: _,
            } => Some((publisher.as_ref(), name.as_ref())),
        }
    }

    /// A short noun naming this usage's kind, with its indefinite article
    /// (e.g. "an index"), for error messages.
    pub fn kind_with_article(&self) -> &'static str {
        match self {
            Self::Resource {
                resource: _,
                version_constraint: _,
            } => "a resource",
            Self::Directory {
                dir: _,
                publisher: _,
                name: _,
            } => "a directory",
            Self::KparPath {
                kpar_path: _,
                publisher: _,
                name: _,
            } => "a KPAR path",
            Self::RemoteKpar {
                kpar_url: _,
                publisher: _,
                name: _,
            } => "a remote KPAR",
            Self::Index {
                publisher: _,
                name: _,
                version_constraint: _,
            } => "an index",
        }
    }

    /// The version constraint, if this usage's kind carries one and it
    /// is given
    pub fn version_constraint(&self) -> Option<&VersionReq> {
        match self {
            Self::Resource {
                resource: _,
                version_constraint,
            } => version_constraint.as_ref(),
            Self::Index {
                publisher: _,
                name: _,
                version_constraint,
            } => Some(version_constraint),
            Self::Directory {
                dir: _,
                publisher: _,
                name: _,
            }
            | Self::KparPath {
                kpar_path: _,
                publisher: _,
                name: _,
            }
            | Self::RemoteKpar {
                kpar_url: _,
                publisher: _,
                name: _,
            } => None,
        }
    }
}

impl From<InterchangeProjectUsage> for InterchangeProjectUsageRaw {
    fn from(value: InterchangeProjectUsage) -> Self {
        match value {
            InterchangeProjectUsage::Resource {
                resource,
                version_constraint,
            } => Self::Resource {
                resource: resource.into_string(),
                version_constraint: version_constraint.map(|x| x.to_string()),
            },
            InterchangeProjectUsage::Directory {
                dir,
                publisher,
                name,
            } => Self::Directory {
                dir: dir.into_string(),
                publisher: publisher.into_string(),
                name: name.into_string(),
            },
            InterchangeProjectUsage::KparPath {
                kpar_path,
                publisher,
                name,
            } => Self::KparPath {
                kpar_path: kpar_path.into_string(),
                publisher: publisher.into_string(),
                name: name.into_string(),
            },
            InterchangeProjectUsage::RemoteKpar {
                kpar_url,
                publisher,
                name,
            } => Self::RemoteKpar {
                kpar_url: kpar_url.into_string(),
                publisher: publisher.map(ProjectPublisher::into_string),
                name: name.into_string(),
            },
            InterchangeProjectUsage::Index {
                publisher,
                name,
                version_constraint,
            } => Self::Index {
                publisher: publisher.into_string(),
                name: name.into_string(),
                version_constraint: version_constraint.to_string(),
            },
        }
    }
}

impl<
    Iri: Display,
    VersionReq: Display,
    DirPath: Display,
    ArchivePath: Display,
    Publisher: Display,
    Name: Display,
    IdxPublisher: Display,
    IdxName: Display,
> Display
    for InterchangeProjectUsageG<
        Iri,
        VersionReq,
        DirPath,
        ArchivePath,
        Publisher,
        Name,
        IdxPublisher,
        IdxName,
    >
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Resource {
                resource,
                version_constraint,
            } => {
                write!(f, "IRI `{resource}`")?;
                if let Some(vc) = version_constraint {
                    write!(f, " ({vc})")?;
                }
            }
            Self::Directory {
                dir,
                publisher,
                name,
            } => {
                write!(f, "`{publisher}/{name}` from `{dir}`")?;
            }
            Self::KparPath {
                kpar_path,
                publisher,
                name,
            } => {
                write!(f, "`{publisher}/{name}` in `{kpar_path}`")?;
            }
            Self::RemoteKpar {
                kpar_url,
                publisher,
                name,
            } => match publisher {
                Some(publisher) => write!(f, "`{publisher}/{name}` at `{kpar_url}`")?,
                None => write!(f, "`{name}` at `{kpar_url}`")?,
            },
            Self::Index {
                publisher,
                name,
                version_constraint,
            } => {
                write!(f, "`{publisher}/{name}` ({version_constraint})")?;
            }
        }
        Ok(())
    }
}

#[derive(Eq, Clone, PartialEq, Serialize, Deserialize, Debug)]
#[cfg_attr(
    feature = "python",
    derive(FromPyObject, IntoPyObject),
    pyo3(from_item_all)
)]
#[serde(rename_all = "camelCase")]
pub struct InterchangeProjectInfoG<
    Iri,
    Version,
    License,
    VersionReq,
    DirPath,
    ArchivePath,
    Name,
    Publisher,
    IdxPublisher,
    IdxName,
> {
    pub name: Name,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher: Option<Publisher>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    pub version: Version,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<License>,

    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[serde(default)]
    pub maintainer: Vec<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub website: Option<Iri>, // TODO We should have a fallback for invalid IRIs

    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[serde(default)]
    pub topic: Vec<String>,

    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[serde(default)]
    pub usage: Vec<
        InterchangeProjectUsageG<
            Iri,
            VersionReq,
            DirPath,
            ArchivePath,
            Publisher,
            Name,
            IdxPublisher,
            IdxName,
        >,
    >,
}

/// A `.project.json` as read, before Sysand validates it.
///
/// Every key is optional here, and unrecognized ones are kept: a document
/// missing several keys is reported in one message that names them all,
/// and one carrying an unknown key is a warning. A value of the *wrong
/// type* is serde's to report.
#[derive(Eq, Clone, PartialEq, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct InterchangeProjectInfoPartial {
    pub name: Option<String>,
    pub publisher: Option<String>,
    pub description: Option<String>,
    pub version: Option<String>,
    pub license: Option<String>,
    pub maintainer: Option<Vec<String>>,
    pub website: Option<String>,
    pub topic: Option<Vec<String>>,
    pub usage: Option<Vec<InterchangeProjectUsageRaw>>,
    #[serde(flatten)]
    pub unknown: UnknownKeys,
}

impl From<&InterchangeProjectInfoRaw> for InterchangeProjectInfoPartial {
    fn from(info: &InterchangeProjectInfoRaw) -> Self {
        Self {
            name: Some(info.name.clone()),
            publisher: info.publisher.clone(),
            description: info.description.clone(),
            version: Some(info.version.clone()),
            license: info.license.clone(),
            maintainer: Some(info.maintainer.clone()),
            website: info.website.clone(),
            topic: Some(info.topic.clone()),
            usage: Some(info.usage.clone()),
            unknown: UnknownKeys::default(),
        }
    }
}

impl InterchangeProjectInfoPartial {
    /// The document as a `.project.json`, or every reason it is not one.
    ///
    /// `file` is what a message names the document by, and `metamodel` is
    /// the value the sibling `.meta.json` declares, when the caller has
    /// it: a metamodel this version does not recognize may be why a key
    /// it requires is absent.
    pub fn validate(
        self,
        file: &str,
        metamodel: Option<&str>,
    ) -> Result<Validated<InterchangeProjectInfoRaw>, Diagnostics> {
        let location = KeyLocation::File(file.to_owned());
        let unsupported = unsupported_metamodel(metamodel);
        let mut report = Diagnostics::new();

        let name = require(&mut report, self.name, "name", &location, unsupported);
        let version = require(&mut report, self.version, "version", &location, unsupported);
        report.extend(
            self.unknown
                .warnings_with_metamodel(&location, unsupported)
                .into_iter()
                .map(Diagnostic::from),
        );

        let (Some(name), Some(version)) = (name, version) else {
            return Err(report);
        };
        report.into_result(InterchangeProjectInfoRaw {
            name,
            publisher: self.publisher,
            description: self.description,
            version,
            license: self.license,
            maintainer: self.maintainer.unwrap_or_default(),
            website: self.website,
            topic: self.topic.unwrap_or_default(),
            usage: self.usage.unwrap_or_default(),
        })
    }
}

pub type InterchangeProjectInfoRaw = InterchangeProjectInfoG<
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
>;
pub type InterchangeProjectInfo = InterchangeProjectInfoG<
    Iri<String>,
    semver::Version,
    spdx::Expression,
    semver::VersionReq,
    DirectoryPath,
    FilePath,
    ProjectName,
    ProjectPublisher,
    IndexPublisher,
    IndexName,
>;

impl From<InterchangeProjectInfo> for InterchangeProjectInfoRaw {
    fn from(value: InterchangeProjectInfo) -> Self {
        InterchangeProjectInfoRaw {
            name: value.name.into_string(),
            publisher: value.publisher.map(ProjectPublisher::into_string),
            description: value.description,
            version: value.version.to_string(),
            license: value.license.map(|l| l.to_string()),
            maintainer: value.maintainer,
            website: value.website.map(|uri| uri.to_string()),
            topic: value.topic,
            usage: value
                .usage
                .iter()
                .map(|u| From::from(u.to_owned()))
                .collect(),
        }
    }
}

/// Reference to a project, by IRI or by publisher and name
#[derive(Debug, Clone, Copy)]
pub enum UsageRef<'a> {
    /// The project identified by this IRI
    Resource(Iri<&'a str>),
    /// The project with this `publisher` and `name`
    Typed(&'a ProjectPublisher, &'a ProjectName),
}

impl UsageRef<'_> {
    /// Whether `usage` refers to this project. A `Resource` matches a
    /// resource or remote KPAR usage of exactly this IRI. `Typed` matches a typed usage
    /// whose publisher and name are each given either exactly as declared,
    /// or normalized (see [`normalize_typed`]); it also matches a `pkg:sysand` resource
    /// usage in any spelling that normalizes to it, as the PURL only holds
    /// the normalized form
    pub fn matches<
        Iri: AsRef<str>,
        VersionReq,
        DirPath,
        ArchivePath,
        Publisher: AsRef<str>,
        Name: AsRef<str>,
        IdxPublisher: AsRef<str>,
        IdxName: AsRef<str>,
    >(
        &self,
        usage: &InterchangeProjectUsageG<
            Iri,
            VersionReq,
            DirPath,
            ArchivePath,
            Publisher,
            Name,
            IdxPublisher,
            IdxName,
        >,
    ) -> bool {
        match self {
            Self::Resource(iri) => matches!(
                usage,
                InterchangeProjectUsageG::Resource { resource, version_constraint: _ }
                | InterchangeProjectUsageG::RemoteKpar { kpar_url: resource, publisher: _, name: _ }
                    if resource.as_ref() == iri.as_str()
            ),
            Self::Typed(publisher, name) => {
                if let InterchangeProjectUsageG::Resource {
                    resource,
                    version_constraint: _,
                } = usage
                {
                    // A `pkg:sysand` IRI only holds the normalized form
                    return parse_sysand_purl(resource.as_ref()).is_ok_and(|parsed| {
                        parsed.is_some_and(|(p, n)| {
                            p == publisher.normalized() && n == name.normalized()
                        })
                    });
                }
                // A standard-library remote KPAR usage declares no publisher
                let Some((p, n)) = usage.typed_publisher_name() else {
                    return false;
                };
                (publisher.as_str() == p
                    || publisher.as_str() == normalize_typed(p, IdentifierKind::Publisher))
                    && (name.as_str() == n
                        || name.as_str() == normalize_typed(n, IdentifierKind::Name))
            }
        }
    }
}

impl Display for UsageRef<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Resource(iri) => write!(f, "{iri}"),
            Self::Typed(publisher, name) => write!(f, "{publisher}/{name}"),
        }
    }
}

impl<
    Iri: PartialEq + Clone,
    Version,
    License,
    VersionReq: Clone,
    DirPath,
    ArchivePath,
    Name,
    Publisher,
    IdxPublisher,
    IdxName,
>
    InterchangeProjectInfoG<
        Iri,
        Version,
        License,
        VersionReq,
        DirPath,
        ArchivePath,
        Name,
        Publisher,
        IdxPublisher,
        IdxName,
    >
{
    pub fn minimal(name: Name, version: Version) -> Self {
        Self {
            name,
            publisher: None,
            description: None,
            version,
            license: None,
            maintainer: vec![],
            website: None,
            topic: vec![],
            usage: vec![],
        }
    }
}

impl InterchangeProjectInfoRaw {
    /// Caller is responsible for identifying the project when reporting the error
    pub fn validate(&self) -> Result<InterchangeProjectInfo, InterchangeProjectValidationError> {
        let mut usage = vec![];
        let mut identifiers = HashSet::new();
        for a_usage in &self.usage {
            let a_usage = a_usage.to_owned().validate()?;
            let identifier = Identifier::from(&a_usage).into_string();
            if identifiers.contains(&identifier) {
                return Err(InterchangeProjectValidationError::DuplicateUsage(
                    identifier,
                ));
            }
            identifiers.insert(identifier);
            usage.push(a_usage);
        }

        Ok(InterchangeProjectInfo {
            name: ProjectName::parse(self.name.clone()).map_err(|(name, e)| {
                InterchangeProjectValidationError::InvalidProjectName(name.into(), e)
            })?,
            publisher: self
                .publisher
                .clone()
                .map(ProjectPublisher::parse)
                .transpose()
                .map_err(|(publisher, e)| {
                    InterchangeProjectValidationError::InvalidProjectPublisher(publisher.into(), e)
                })?,
            description: self.description.clone(),
            version: semver::Version::parse(&self.version).map_err(|e| {
                InterchangeProjectValidationError::InvalidProjectVersion(
                    self.version.as_str().into(),
                    e,
                )
            })?,
            license: match self.license.as_deref() {
                Some(l) => {
                    let license = spdx::Expression::parse(l)
                        .map_err(InterchangeProjectValidationError::InvalidProjectLicense)?;
                    Some(license)
                }
                None => None,
            },
            maintainer: self.maintainer.clone(),
            website: self
                .website
                .clone()
                .map(Iri::parse)
                .transpose()
                .map_err(|(e, val)| InterchangeProjectValidationError::InvalidWebsite(val, e))?,

            topic: self.topic.clone(),
            usage,
        })
    }
}

/// KerML 1.0, 10.3 note 6, page 409:
/// Valid values for the checksum algorithm are:
/// - SHA1, SHA224, SHA256, SHA-384, SHA3-256, SHA3-384, SHA3-512
/// - BLAKE2b-256, BLAKE2b-384, BLAKE2b-512, BLAKE3
/// - MD2, MD4, MD5, MD6
/// - ADLER32
// TODO: why is SHA512 missing? Also SHA256 vs SHA-384
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(try_from = "String", into = "&str")]
#[cfg_attr(
    feature = "python",
    pyclass(eq, eq_int, from_py_object),
    expect(clippy::unsafe_derive_deserialize)
)]
pub enum KerMlChecksumAlg {
    /// No checksum. Non-standard, must not be used in published
    /// versions of a project.
    /// Intended to be used in development to note that a file is
    /// included in the project without needing to recalculate
    /// checksum on every change.
    None,
    Sha1,
    Sha224,
    Sha256,
    Sha384,
    Sha3_256,
    Sha3_384,
    Sha3_512,
    Blake2b256,
    Blake2b384,
    Blake2b512,
    Blake3,
    Md2,
    Md4,
    Md5,
    Md6,
    Adler32,
}

#[derive(Debug, Error, Clone, Copy)]
#[error("failed to parse checksum algorithm")]
pub struct AlgParseError;

impl TryFrom<String> for KerMlChecksumAlg {
    type Error = AlgParseError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::try_from(value.as_str())
    }
}

impl TryFrom<&str> for KerMlChecksumAlg {
    type Error = AlgParseError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        use KerMlChecksumAlg::*;
        let val = match value {
            "NONE" => None,

            "SHA1" => Sha1,
            "SHA224" => Sha224,
            "SHA256" => Sha256,
            "SHA-384" => Sha384,

            "SHA3-256" => Sha3_256,
            "SHA3-384" => Sha3_384,
            "SHA3-512" => Sha3_512,

            "BLAKE2b-256" => Blake2b256,
            "BLAKE2b-384" => Blake2b384,
            "BLAKE2b-512" => Blake2b512,
            "BLAKE3" => Blake3,

            "MD2" => Md2,
            "MD4" => Md4,
            "MD5" => Md5,
            "MD6" => Md6,

            "ADLER32" => Adler32,

            _ => return Err(AlgParseError),
        };
        Ok(val)
    }
}

impl From<KerMlChecksumAlg> for String {
    fn from(val: KerMlChecksumAlg) -> Self {
        let val: &str = val.into();
        val.to_owned()
    }
}

impl From<KerMlChecksumAlg> for &'static str {
    fn from(val: KerMlChecksumAlg) -> Self {
        use KerMlChecksumAlg::*;
        match val {
            None => "NONE",

            Sha1 => "SHA1",
            Sha224 => "SHA224",
            Sha256 => "SHA256",
            Sha384 => "SHA-384",

            Sha3_256 => "SHA3-256",
            Sha3_384 => "SHA3-384",
            Sha3_512 => "SHA3-512",

            Blake2b256 => "BLAKE2b-256",
            Blake2b384 => "BLAKE2b-384",
            Blake2b512 => "BLAKE2b-512",
            Blake3 => "BLAKE3",

            Md2 => "MD2",
            Md4 => "MD4",
            Md5 => "MD5",
            Md6 => "MD6",

            Adler32 => "ADLER32",
        }
    }
}

impl Display for KerMlChecksumAlg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s: &str = (*self).into();
        f.write_str(s)
    }
}

impl KerMlChecksumAlg {
    /// How long the hex-encoded checksum is for a given algorithm
    /// Formula: `checksum_len_bits / 4`, since each hex char is 4 bits
    pub fn expected_hex_len(self) -> Option<u8> {
        use KerMlChecksumAlg::*;
        let len = match self {
            None => return Option::None,
            Sha1 => 40,
            Sha224 => 56,
            Sha256 | Sha3_256 | Blake2b256 | Blake3 => 64,
            Sha384 | Sha3_384 | Blake2b384 => 96,
            Sha3_512 | Blake2b512 => 128,
            Md2 | Md4 | Md5 => 32,
            // MD6 is variable length. TODO(spec): the
            // digest length must be somehow specified
            // Maybe specify as default MD6-256
            Md6 => return Option::None,
            Adler32 => 8,
        };
        Some(len)
    }
}

#[derive(Eq, Clone, PartialEq, Serialize, Deserialize, Debug)]
#[cfg_attr(
    feature = "python",
    derive(FromPyObject, IntoPyObject),
    pyo3(from_item_all)
)]
#[serde(rename_all = "camelCase")]
pub struct InterchangeProjectChecksum {
    // TODO: use Vec<u8> or Box<[u8]> and store raw hash bytes
    pub value: String,
    pub algorithm: KerMlChecksumAlg,
}

#[derive(Eq, Clone, PartialEq, Serialize, Deserialize, Debug)]
#[cfg_attr(
    feature = "python",
    derive(FromPyObject, IntoPyObject),
    pyo3(from_item_all)
)]
#[serde(rename_all = "camelCase")]
pub struct InterchangeProjectChecksumRaw {
    pub value: String,
    pub algorithm: String,
}

#[derive(Eq, Clone, PartialEq, Serialize, Deserialize, Debug)]
#[cfg_attr(
    feature = "python",
    derive(FromPyObject, IntoPyObject),
    pyo3(from_item_all)
)]
#[serde(rename_all = "camelCase")]
pub struct InterchangeProjectMetadataG<MM, Path: Eq + Hash, DateTime, IPC> {
    /// The OMG shape's symbol map: every top-level symbol mapped to the
    /// file declaring it. `None` for the Syside shape, which carries
    /// [`root`](Self::root) and [`exports`](Self::exports) instead. Which shape a
    /// document may have is the family's rule, enforced where the
    /// document is read ([`InterchangeProjectMetadataPartial::validate`]),
    /// not by this type.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "python", pyo3(default))]
    pub index: Option<IndexMap<String, Path>>,

    /// The Syside shape's entry point: one of the `checksum` keys, as
    /// the manifest wrote it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "python", pyo3(default))]
    pub root: Option<Path>,

    /// The Syside shape's exported names, a flat array computed at build
    /// time from every model file, each name once, sorted.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "python", pyo3(default))]
    pub exports: Option<Vec<String>>,

    pub created: DateTime,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub metamodel: Option<MM>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub includes_derived: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub includes_implied: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub checksum: Option<IndexMap<Path, IPC>>,
}

/// The partial form of a json manifest document: what a reader parses
/// into before Sysand validates it.
pub trait PartialManifest: serde::de::DeserializeOwned {
    /// The document this one validates into.
    type Validated;

    /// The file a message names this document by.
    const FILE: &'static str;

    fn validate_manifest(
        self,
        metamodel: Option<&str>,
    ) -> Result<Validated<Self::Validated>, Diagnostics>;
}

impl PartialManifest for InterchangeProjectInfoPartial {
    type Validated = InterchangeProjectInfoRaw;

    const FILE: &'static str = PROJECT_JSON_FILE;

    fn validate_manifest(
        self,
        metamodel: Option<&str>,
    ) -> Result<Validated<Self::Validated>, Diagnostics> {
        self.validate(Self::FILE, metamodel)
    }
}

impl PartialManifest for InterchangeProjectMetadataPartial {
    type Validated = InterchangeProjectMetadataRaw;

    const FILE: &'static str = META_JSON_FILE;

    fn validate_manifest(
        self,
        metamodel: Option<&str>,
    ) -> Result<Validated<Self::Validated>, Diagnostics> {
        self.validate(Self::FILE, metamodel)
    }
}

/// A `.meta.json` as read, before Sysand validates it. See
/// [`InterchangeProjectInfoPartial`].
#[derive(Eq, Clone, PartialEq, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct InterchangeProjectMetadataPartial {
    pub index: Option<IndexMap<String, String>>,
    pub root: Option<String>,
    pub exports: Option<Vec<String>>,
    pub created: Option<String>,
    pub metamodel: Option<String>,
    pub includes_derived: Option<bool>,
    pub includes_implied: Option<bool>,
    pub checksum: Option<IndexMap<String, InterchangeProjectChecksumRaw>>,
    #[serde(flatten)]
    pub unknown: UnknownKeys,
}

impl From<&InterchangeProjectMetadataRaw> for InterchangeProjectMetadataPartial {
    fn from(meta: &InterchangeProjectMetadataRaw) -> Self {
        Self {
            index: meta.index.clone(),
            root: meta.root.clone(),
            exports: meta.exports.clone(),
            created: Some(meta.created.clone()),
            metamodel: meta.metamodel.clone(),
            includes_derived: meta.includes_derived,
            includes_implied: meta.includes_implied,
            checksum: meta.checksum.clone(),
            unknown: UnknownKeys::default(),
        }
    }
}

impl InterchangeProjectMetadataPartial {
    /// The document as a `.meta.json`, or every reason it is not one.
    ///
    /// The metamodel of the suffix is this document's own; `metamodel`
    /// overrides it where a caller knows better.
    ///
    /// The Syside shape is refused unless the `syside-kpar` feature is
    /// enabled: its format is not final.
    pub fn validate(
        self,
        file: &str,
        metamodel: Option<&str>,
    ) -> Result<Validated<InterchangeProjectMetadataRaw>, Diagnostics> {
        self.validate_with(file, metamodel, cfg!(feature = "syside-kpar"))
    }

    /// [`Self::validate`], with whether the Syside shape is accepted given.
    pub(crate) fn validate_with(
        self,
        file: &str,
        metamodel: Option<&str>,
        accept_syside: bool,
    ) -> Result<Validated<InterchangeProjectMetadataRaw>, Diagnostics> {
        let location = KeyLocation::File(file.to_owned());
        let declared = metamodel.or(self.metamodel.as_deref());
        let parsed = declared.map(Metamodel::parse);
        let parsed = match &parsed {
            Some(Ok(metamodel)) => Some(metamodel),
            Some(Err(_)) | None => None,
        };
        // Only a value this version does not recognize is worth naming
        let unsupported = declared.filter(|_| !matches!(parsed, Some(Metamodel::Known(_))));
        let mut report = Diagnostics::new();

        // The family decides the shape. An absent or unrecognized
        // metamodel is the OMG family.
        let family = Metamodel::schema_family(parsed);
        let foreign = |key: &str| {
            Diagnostic::from(ReadWarning::ForeignSchemaKey {
                location: location.clone(),
                key: key.to_owned(),
                supported_by: MetamodelFamily::Syside,
            })
        };
        let (index, root, exports, shape_ok) = match family {
            MetamodelFamily::Omg => {
                // A key of the other family's schema is warned about and
                // dropped, whatever its value.
                let index = require(&mut report, self.index, "index", &location, unsupported);
                if self.root.is_some() {
                    report.push(foreign("root"));
                }
                if self.exports.is_some() {
                    report.push(foreign("exports"));
                }
                let ok = index.is_some();
                (index, None, None, ok)
            }
            MetamodelFamily::Syside => {
                // The Syside `.meta.json` format is not final; unless it is
                // accepted, the document is refused, and the shape is still
                // judged and its problems reported beside the refusal.
                if !accept_syside {
                    report.push(Diagnostic::error(format!(
                        "{location} declares the Syside metamodel `{}`, whose `.meta.json` \
                         format is not final;\nSyside json projects and KPARs are not accepted \
                         yet",
                        declared.unwrap_or_default()
                    )));
                }
                // An `index` does not stand in for the two keys the shape
                // requires.
                if self.index.is_some() {
                    report.push(Diagnostic::warning(format!(
                        "`index` in {location} is not used by the Syside metamodel and is \
                         ignored; a Syside KPAR carries `root` and `exports`"
                    )));
                }
                // `root` is required, and held to the checks a `sources`
                // entry is held to.
                let root = match self.root {
                    None => {
                        report.push(Diagnostic::error(format!(
                            "missing key `root` in {location}; the Syside metamodel requires it"
                        )));
                        None
                    }
                    Some(raw) => match common::root_path(&raw) {
                        Ok(path) => Some(path.into_string()),
                        Err(problem) => {
                            report.push(Diagnostic::error(problem.to_string()));
                            None
                        }
                    },
                };
                // `exports` is required.
                if self.exports.is_none() {
                    report.push(Diagnostic::error(format!(
                        "missing key `exports` in {location}; the Syside metamodel requires it"
                    )));
                }
                let ok = accept_syside && root.is_some() && self.exports.is_some();
                (None, root, self.exports, ok)
            }
        };
        let created = require(&mut report, self.created, "created", &location, unsupported);
        report.extend(
            self.unknown
                .warnings_with_metamodel(&location, unsupported)
                .into_iter()
                .map(Diagnostic::from),
        );

        let (true, Some(created)) = (shape_ok, created) else {
            return Err(report);
        };
        report.into_result(InterchangeProjectMetadataRaw {
            index,
            root,
            exports,
            created,
            metamodel: self.metamodel,
            includes_derived: self.includes_derived,
            includes_implied: self.includes_implied,
            checksum: self.checksum,
        })
    }
}

pub type InterchangeProjectMetadataRaw =
    InterchangeProjectMetadataG<String, String, String, InterchangeProjectChecksumRaw>;
pub type InterchangeProjectMetadata = InterchangeProjectMetadataG<
    Metamodel,
    Utf8UnixPathBuf,
    jiff::Timestamp,
    InterchangeProjectChecksum,
>;

/// Canonical RFC 3339 serialization of the `created` timestamp. All writers
/// of `created` go through this so two documents with the same instant
/// serialize byte-for-byte the same.
pub fn format_created(value: &jiff::Timestamp) -> String {
    format!("{value:.0}")
}

/// Shorthand for `format_created(&jiff::Timestamp::now())`.
pub fn format_created_now() -> String {
    format_created(&jiff::Timestamp::now())
}

impl From<InterchangeProjectMetadata> for InterchangeProjectMetadataRaw {
    fn from(value: InterchangeProjectMetadata) -> Self {
        InterchangeProjectMetadataRaw {
            index: value.index.map(|index| {
                index
                    .into_iter()
                    .map(|(k, v)| (k, v.into_string()))
                    .collect()
            }),
            root: value.root.map(Utf8UnixPathBuf::into_string),
            exports: value.exports,
            created: format_created(&value.created),
            metamodel: value.metamodel.map(String::from),
            includes_derived: value.includes_derived,
            includes_implied: value.includes_implied,
            checksum: value.checksum.map(|m| {
                m.into_iter()
                    .map(|(k, v)| {
                        (
                            k.into_string(),
                            InterchangeProjectChecksumRaw {
                                value: v.value,
                                algorithm: v.algorithm.to_string(),
                            },
                        )
                    })
                    .collect()
            }),
        }
    }
}

#[derive(Error, Debug)]
pub enum InterchangeProjectValidationError {
    #[error("invalid website (`website` field in `.project.json`) `{0}`")]
    InvalidWebsite(String, #[source] fluent_uri::ParseError),
    #[error("invalid usage resource `{0}`")]
    InvalidUsageResource(String, #[source] fluent_uri::ParseError),
    /// Two usages that derive the same identifier: a project declares each
    /// dependency once, with one version constraint.
    #[error("usage `{0}` is listed more than once")]
    DuplicateUsage(String),
    #[error("invalid metamodel (`metamodel` field in `.meta.json`)")]
    InvalidMetamodel(#[source] MetamodelParseError),
    /// The typed form's only check on `root`: a binding that constructs
    /// the raw document directly bypasses the reader's texts.
    #[error("invalid path in `root` (field in `.meta.json`)")]
    InvalidPathInRoot(#[source] UnixPathError),
    #[error("project has an invalid Semantic Version `{0}`")]
    InvalidProjectVersion(Box<str>, #[source] semver::Error),
    #[error("project has an invalid name `{0}`")]
    InvalidProjectName(Box<str>, #[source] ProjectFieldError),
    #[error("project has an invalid publisher `{0}`")]
    InvalidProjectPublisher(Box<str>, #[source] ProjectFieldError),
    // spdx::ParseError formatting requires placing the error (which already
    // contains the original expression) as a first thing on a new line, so
    // do the whole formatting here
    #[error(
        "project has an invalid license (must be a valid SPDX license expression;\n\
        {LICENSE_EXPRESSION_HELP}):\n\
        {0}"
    )]
    InvalidProjectLicense(spdx::ParseError),
    #[error(
        "failed to parse version constraint `{constraint}` of usage\n\
        `{resource}` as a Semantic Version constraint"
    )]
    InvalidUsageVersionConstraint {
        resource: String,
        constraint: String,
        source: semver::Error,
    },
    #[error("exported symbol index (`index` field in `.meta.json`) references an invalid path")]
    InvalidPathInIndex(#[source] UnixPathError),
    #[error("source file checksum (`checksum` field in `.meta.json`) references an invalid path")]
    InvalidPathInChecksum(#[source] UnixPathError),
    #[error("path usage for `{publisher}`/`{name}` references an invalid path")]
    InvalidUsagePath {
        publisher: String,
        name: String,
        source: UnixPathError,
    },
    #[error("path usage for `{publisher}`/`{name}` has an invalid publisher")]
    InvalidUsagePublisher {
        publisher: String,
        name: String,
        source: ProjectFieldError,
    },
    #[error("path usage for `{publisher}`/`{name}` has an invalid name")]
    InvalidUsageName {
        publisher: String,
        name: String,
        source: ProjectFieldError,
    },
    #[error(
        "remote KPAR usage `{name}` at `{kpar_url}` has no `publisher`; only a usage of an \
         OMG standard-library IRI may omit it"
    )]
    RemoteKparUsageNoPublisher { kpar_url: String, name: String },
    #[error("remote KPAR usage `{0}` is not an `http` or `https` URL")]
    RemoteKparUsageNotHttp(String),
    #[error("remote KPAR usage `{name}` at `{kpar_url}` has an invalid name")]
    InvalidRemoteKparUsageName {
        kpar_url: String,
        name: String,
        source: ProjectFieldError,
    },
    #[error(
        "index usage `{publisher}/{name}` has an invalid publisher `{publisher}` \
         (3-50 ASCII alphanumeric chars, with single ` ` or `-` separators between words)"
    )]
    InvalidIndexUsagePublisher { publisher: String, name: String },
    #[error(
        "index usage `{publisher}/{name}` has an invalid name `{name}` \
         (3-50 ASCII alphanumeric chars, with single ` `, `-`, or `.` separators between words)"
    )]
    InvalidIndexUsageName { publisher: String, name: String },
    #[error(
        "failed to parse version constraint `{constraint}` of index usage\n\
        `{publisher}/{name}` as a Semantic Version constraint"
    )]
    InvalidIndexUsageVersionConstraint {
        publisher: String,
        name: String,
        constraint: String,
        source: semver::Error,
    },
    #[error("failed to parse `{0}` as RFC3339 datetime")]
    InvalidCreatedTime(Box<str>, #[source] jiff::Error),
    #[error(
        "invalid file checksum algorithm `{0}`, expected one of:\n\
        SHA1, SHA224, SHA256, SHA-384, SHA3-256, SHA3-384, SHA3-512\n\
        BLAKE2b-256, BLAKE2b-384, BLAKE2b-512, BLAKE3\n\
        MD2, MD4, MD5, MD6, ADLER32"
    )]
    InvalidChecksumAlg(Box<str>),
    #[error(
        "invalid hex checksum length for {algorithm}: expected {expected} char(s), got {got} char(s)"
    )]
    IncorrectChecksumLen {
        algorithm: KerMlChecksumAlg,
        expected: u8,
        got: usize,
    },
    #[error("checksum `{cksum}`\ncontains invalid symbols (only `A-Fa-f0-9` are allowed)")]
    NonHexChecksumChars { cksum: Box<str> },
    #[error("malformed `pkg:sysand` IRI `{iri}`")]
    MalformedUsageSysandPurl {
        iri: String,
        #[source]
        source: crate::purl::SysandPurlError,
    },
    #[error(
        "usage `{0}` is an identifier internal to Sysand; \
        use the project by its publisher and name instead"
    )]
    UrnSysandUsage(String),
}

impl Default for InterchangeProjectMetadataRaw {
    fn default() -> Self {
        InterchangeProjectMetadataRaw {
            index: Some(IndexMap::default()),
            root: None,
            exports: None,
            created: format_created_now(),
            metamodel: None,
            includes_derived: None,
            includes_implied: None,
            checksum: None,
        }
    }
}

impl InterchangeProjectMetadataRaw {
    /// Caller is responsible for identifying the project when reporting the error.
    /// Check that `self` is valid according to KerML 1.0 spec. No additional checks
    /// are performed.
    pub fn validate(
        &self,
    ) -> Result<InterchangeProjectMetadata, InterchangeProjectValidationError> {
        // Spec does not require any specific relationship between `index`
        // and `checksum` files
        let index = match &self.index {
            Some(raw) => {
                let mut index = IndexMap::with_capacity(raw.len());
                for (symbol, path) in raw {
                    let path = parse_unix_path(path, PathKind::SubFile)
                        .map_err(InterchangeProjectValidationError::InvalidPathInIndex)?;
                    index.insert(symbol.to_owned(), path.to_owned());
                }
                Some(index)
            }
            None => None,
        };
        let root = match &self.root {
            Some(raw) => Some(
                parse_unix_path(raw, PathKind::SubFile)
                    .map_err(InterchangeProjectValidationError::InvalidPathInRoot)?
                    .to_path_buf(),
            ),
            None => None,
        };
        let checksum = if let Some(checksum) = &self.checksum {
            let mut res = IndexMap::with_capacity(checksum.len());
            for (k, v) in checksum {
                let k = parse_unix_path(k, PathKind::SubFile)
                    .map_err(InterchangeProjectValidationError::InvalidPathInChecksum)?
                    .to_path_buf();
                let algorithm: KerMlChecksumAlg =
                    v.algorithm.as_str().try_into().map_err(|_empty_err| {
                        InterchangeProjectValidationError::InvalidChecksumAlg(
                            v.algorithm.as_str().into(),
                        )
                    })?;
                let value = {
                    if let Some(expected_len) = algorithm.expected_hex_len() {
                        if v.value.len() != expected_len as usize {
                            return Err(InterchangeProjectValidationError::IncorrectChecksumLen {
                                algorithm,
                                expected: expected_len,
                                got: v.value.len(),
                            });
                        }
                        if !v.value.bytes().all(|c| c.is_ascii_hexdigit()) {
                            return Err(InterchangeProjectValidationError::NonHexChecksumChars {
                                cksum: v.value.as_str().into(),
                            });
                        }
                    }
                    v.value.clone()
                };
                res.insert(k, InterchangeProjectChecksum { value, algorithm });
            }

            Some(res)
        } else {
            None
        };

        let metamodel = if let Some(m) = &self.metamodel {
            let metamodel =
                Metamodel::parse(m).map_err(InterchangeProjectValidationError::InvalidMetamodel)?;
            if let Metamodel::Other(iri) = &metamodel {
                log::warn!(
                    "{}",
                    ReadWarning::UnknownMetamodel {
                        location: KeyLocation::File(META_JSON_FILE.to_owned()),
                        value: iri.clone(),
                    }
                );
            }
            Some(metamodel)
        } else {
            None
        };

        Ok(InterchangeProjectMetadata {
            index,
            root,
            exports: self.exports.clone(),
            // TODO: this is not strictly correct, as RFC3339 only partially overlaps with ISO8601
            created: self.created.parse::<jiff::Timestamp>().map_err(|e| {
                InterchangeProjectValidationError::InvalidCreatedTime(
                    self.created.as_str().into(),
                    e,
                )
            })?,
            metamodel,
            includes_derived: self.includes_derived,
            includes_implied: self.includes_implied,
            checksum,
        })
    }

    /// Get symbols recorded in `index` for file at `path`. Empty for the
    /// Syside shape, which has no per-file map.
    pub fn file_index_symbols<P: AsRef<str>>(&self, path: P) -> HashSet<String> {
        self.index
            .iter()
            .flatten()
            .filter_map(|(k, v)| {
                if v == path.as_ref() {
                    Some(k.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    // TODO: Get rid of overwrite
    /// Adds a checksum to the metadata.
    ///
    /// Overwrites any present value if `overwrite`.
    ///
    /// Returns the old checksum value, if present
    pub fn add_checksum<P: AsRef<Utf8UnixPath>, T: AsRef<str>>(
        &mut self,
        path: P,
        algorithm: KerMlChecksumAlg,
        value: T,
        overwrite: bool,
    ) -> Option<InterchangeProjectChecksumRaw> {
        let checksum = self.checksum.get_or_insert_with(IndexMap::default);

        match checksum.entry(path.as_ref().to_string()) {
            indexmap::map::Entry::Occupied(mut occupied_entry) => Some(if overwrite {
                occupied_entry.insert(InterchangeProjectChecksumRaw {
                    value: value.as_ref().to_owned(),
                    algorithm: algorithm.to_string(),
                })
            } else {
                occupied_entry.get().clone()
            }),
            indexmap::map::Entry::Vacant(vacant_entry) => {
                vacant_entry.insert(InterchangeProjectChecksumRaw {
                    value: value.as_ref().to_owned(),
                    algorithm: algorithm.to_string(),
                });

                None
            }
        }
    }

    pub fn remove_checksum<P: AsRef<Utf8UnixPath>>(
        &mut self,
        path: &P,
    ) -> Option<InterchangeProjectChecksumRaw> {
        if let Some(checksum) = self.checksum.as_mut() {
            checksum.shift_remove(path.as_ref().as_str())
        } else {
            None
        }
    }

    pub fn remove_index<P: AsRef<Utf8UnixPath>>(&mut self, path: &P) -> Vec<String> {
        let remove_path = path.as_ref().as_str();

        match self.index.as_mut() {
            Some(index) => index
                .extract_if(.., |_, v| v == remove_path)
                .map(|x| x.0)
                .collect(),
            None => Vec::new(),
        }
    }
}

impl<Iri, Path: Eq + Hash + Clone, DateTime, IPC>
    InterchangeProjectMetadataG<Iri, Path, DateTime, IPC>
{
    pub fn minimal(created: DateTime) -> Self {
        Self {
            index: Some(IndexMap::default()),
            root: None,
            exports: None,
            created,
            metamodel: None,
            includes_derived: None,
            includes_implied: None,
            checksum: None,
        }
    }

    /// The project's model files: what a build packages as sources, what
    /// `sysand sources` lists, what an environment copies.
    ///
    /// For the OMG shape every `checksum` key is a source (plus the
    /// `index` values when asked). For the Syside shape `checksum`
    /// covers the whole archive (the readme, the changelog, the license
    /// files), so the sources are the `checksum` keys that are
    /// model files, which equals the manifest's `sources` by construction.
    pub fn source_paths(&self, include_index: bool) -> HashSet<Path>
    where
        Path: AsRef<str>,
    {
        let mut result: HashSet<Path> = HashSet::new();

        // TODO: Should these be normalised?
        if let Some(checksum) = &self.checksum {
            let root_shape = self.root.is_some();
            result.extend(
                checksum
                    .keys()
                    .filter(|key| {
                        !root_shape
                            || Language::guess_from_path(Utf8UnixPath::new(key.as_ref())).is_some()
                    })
                    .cloned(), //.map(|s| Utf8UnixPath::new(&s).to_path_buf()),
            );
        }

        if include_index {
            result.extend(
                self.index.iter().flat_map(IndexMap::values).cloned(), //.map(|s| Utf8UnixPath::new(&s).to_path_buf()),
            );
            // A Syside document's entry point is one of its `checksum`
            // keys by the specification's rule; listed here so that a
            // document that breaks the rule still packages its root.
            result.extend(self.root.iter().cloned());
        }

        result
    }

    /// What the project exports, whichever shape the document has: the
    /// `exports` array of the Syside shape, else the keys of the OMG
    /// shape's `index`.
    ///
    /// A document with both (only constructible programmatically, since
    /// the reader drops the `index` of a Syside document) answers with
    /// `exports`.
    pub fn exported_symbols(&self) -> impl Iterator<Item = &String> {
        let from_exports = self.exports.iter().flatten();
        let from_index = match &self.exports {
            Some(_) => None,
            None => self.index.as_ref(),
        };
        from_exports.chain(from_index.into_iter().flat_map(IndexMap::keys))
    }
}

pub type ProjectHash = Array<u8, typenum::U32>;

fn project_hash_str<S: AsRef<str>, T: AsRef<str>>(info: S, meta: T) -> ProjectHash {
    use digest::Digest as _;
    use sha2::Sha256;
    let mut hasher = Sha256::new();

    hasher.update(info.as_ref().as_bytes());
    hasher.update(meta.as_ref().as_bytes());

    hasher.finalize()
}

/// Use `project_hash_hex` where possible
pub fn project_hash_raw(
    info: &InterchangeProjectInfoRaw,
    meta: &InterchangeProjectMetadataRaw,
) -> ProjectHash {
    project_hash_str(
        serde_json::to_string(&info).expect("unexpected failure to serialise JSON"),
        serde_json::to_string(&meta).expect("unexpected failure to serialise JSON"),
    )
}

pub fn project_hash_hex(
    info: &InterchangeProjectInfoRaw,
    meta: &InterchangeProjectMetadataRaw,
) -> Sha256HexDigest {
    Sha256HexDigest::from_hash(project_hash_raw(info, meta))
}

// Impose basic requirements on publisher/name

/// Reason a project publisher or name is invalid
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{} {reason}", kind.field())]
pub struct ProjectFieldError {
    kind: IdentifierKind,
    reason: ProjectFieldErrorReason,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProjectFieldErrorReason {
    #[error("cannot be empty")]
    Empty,
    #[error("cannot be longer than {PROJECT_FIELD_MAX_LEN} bytes, but is {0} bytes long")]
    TooLong(usize),
    #[error("cannot contain `{0}`")]
    Reserved(char),
    #[error(
        "cannot contain {}; only letters, digits, space, non-ASCII punctuation and `_-.&',+()` are allowed",
        describe_char(*.0)
    )]
    Disallowed(char),
    #[error("cannot start with {}", describe_char(*.0))]
    Start(char),
    #[error("cannot end with {}", describe_char(*.0))]
    End(char),
    #[error("must contain at least one letter or digit")]
    NoAlphanumeric,
    /// Valid as given, but not once normalized. As separators (including
    /// e.g. a fullwidth `／`) are folded into `-`, this only happens when
    /// compatibility decomposition makes it too long, e.g. U+0F77 expands
    /// into three characters
    #[error("normalizes to `{}`, which {}", .0.normalized, .0.reason)]
    Normalized(Box<NormalizedFieldError>),
}

/// Why a publisher or name is not valid once normalized, see
/// [`ProjectFieldErrorReason::Normalized`]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedFieldError {
    pub normalized: String,
    pub reason: ProjectFieldErrorReason,
}

/// Describe `c` for an error message, also when it is invisible
fn describe_char(c: char) -> String {
    let escaped = c.escape_debug().to_string();
    if c == '`' {
        // Would be confusing inside backticks
        "U+0060 (backtick)".to_owned()
    } else if c.is_ascii_graphic() || c == ' ' {
        format!("`{c}`")
    } else if c.is_ascii() {
        // Invisible/control
        format!("`{escaped}`")
    } else if escaped.len() == c.len_utf8() {
        // Visible non-ASCII
        format!("`{c}` (U+{:04X})", u32::from(c))
    } else {
        // Invisible non-ASCII
        format!("U+{:04X}", u32::from(c))
    }
}

/// Maximum length of publisher/name in bytes. No specific reason,
/// but using longer names is probably a user error
const PROJECT_FIELD_MAX_LEN: usize = 300;

/// Whether `c` is allowed anywhere in publisher/name, ignoring positional
/// restrictions
fn is_project_field_char(c: char) -> bool {
    if c.is_ascii() {
        // Identifier chars are `a-zA-Z0-9_`
        XID_CONTINUE.contains(c) || PROJECT_FIELD_ASCII_PUNCTUATION.contains(&c)
    } else {
        // Allow all non-ASCII punctuation. Ignorable chars are excluded
        // as they are invisible
        (XID_CONTINUE.contains(c)
            || GeneralCategoryGroup::Punctuation.contains(GENERAL_CATEGORY.get(c)))
            && !IGNORABLE.contains(c)
    }
}

/// Validate a publisher or name (`kind`). Allowed characters are those of
/// Unicode identifiers (UAX #31 `XID_Continue`), except default ignorable
/// ones (invisible), plus punctuation (see [`is_project_field_char`])
fn validate_project_field(s: &str, kind: IdentifierKind) -> Result<(), ProjectFieldError> {
    use ProjectFieldErrorReason as R;
    let err = |reason| Err(ProjectFieldError { kind, reason });
    let Some(first) = s.chars().next() else {
        return err(R::Empty);
    };
    let last = s.chars().next_back().unwrap();
    if s.len() > PROJECT_FIELD_MAX_LEN {
        return err(R::TooLong(s.len()));
    }
    let mut has_alphanumeric = false;
    for c in s.chars() {
        has_alphanumeric |= c.is_alphanumeric();
        // clippy::equatable_if_let requires `matches!` for literal patterns
        // ast-grep-ignore: if-matches
        if matches!(c, '/' | ':' | '<' | '>') {
            // Never allowed, regardless of the rules below:
            // `/`: allows unambiguously using `publisher/name` notation
            // `:`: not strictly necessary, but prevents using an IRI, which
            // could be confusing
            // `<`, `>`: useful for possible missing-publisher replacements
            // (e.g. "<none>")
            return err(R::Reserved(c));
        }
        if !is_project_field_char(c) {
            // Invisible or otherwise problematic chars
            return err(R::Disallowed(c));
        }
    }
    if first.is_whitespace() {
        return err(R::Start(first));
    }
    if last.is_whitespace() {
        return err(R::End(last));
    }
    if !has_alphanumeric {
        return err(R::NoAlphanumeric);
    }
    Ok(())
}

/// Validate a publisher or name (`kind`), and its normalized form, which
/// must be valid too. Returns the normalized form
fn parse_project_field(s: &str, kind: IdentifierKind) -> Result<String, ProjectFieldError> {
    validate_project_field(s, kind)?;
    // TODO: add a fast path for index-compliant spellings (the common case):
    // normalize them with `normalize_index_field`, which is equivalent for
    // them, and skip re-validating the result, which is then always valid.
    let normalized = normalize(s);
    validate_project_field(&normalized, kind).map_err(|e| ProjectFieldError {
        kind,
        reason: ProjectFieldErrorReason::Normalized(Box::new(NormalizedFieldError {
            normalized: normalized.clone(),
            reason: e.reason,
        })),
    })?;
    Ok(normalized)
}

/// A project field as spelled and normalized: `$kind` names it in errors.
macro_rules! project_field {
    ($(#[$doc:meta])* $ty:ident, $kind:expr) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $ty {
            spelling: String,
            normalized: String,
        }

        impl $ty {
            pub fn parse(value: String) -> Result<Self, (String, ProjectFieldError)> {
                match parse_project_field(&value, $kind) {
                    Ok(normalized) => Ok(Self {
                        spelling: value,
                        normalized,
                    }),
                    Err(e) => Err((value, e)),
                }
            }

            /// The normalized spelling
            pub fn normalized(&self) -> &str {
                &self.normalized
            }

            /// The normalized spelling
            pub fn into_normalized(self) -> String {
                self.normalized
            }

            pub fn as_str(&self) -> &str {
                &self.spelling
            }

            pub fn into_string(self) -> String {
                self.spelling
            }
        }

        impl TryFrom<String> for $ty {
            type Error = ProjectFieldError;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::parse(value).map_err(|(_, e)| e)
            }
        }

        impl From<$ty> for String {
            fn from(value: $ty) -> Self {
                value.spelling
            }
        }

        impl AsRef<str> for $ty {
            fn as_ref(&self) -> &str {
                &self.spelling
            }
        }

        impl Display for $ty {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.spelling)
            }
        }

        #[cfg(feature = "python")]
        impl<'py> pyo3::IntoPyObject<'py> for &$ty {
            type Target = pyo3::types::PyString;
            type Output = pyo3::Bound<'py, Self::Target>;
            type Error = !;

            fn into_pyobject(self, py: pyo3::Python<'py>) -> Result<Self::Output, Self::Error> {
                Ok(pyo3::types::PyString::new(py, &self.spelling))
            }
        }

        #[cfg(feature = "python")]
        impl<'py> pyo3::IntoPyObject<'py> for $ty {
            type Target = pyo3::types::PyString;
            type Output = pyo3::Bound<'py, Self::Target>;
            type Error = !;

            fn into_pyobject(self, py: pyo3::Python<'py>) -> Result<Self::Output, Self::Error> {
                (&self).into_pyobject(py)
            }
        }
    };
}

project_field!(
    /// The publisher of a project, as spelled and normalized
    ProjectPublisher,
    IdentifierKind::Publisher
);
project_field!(
    /// The name of a project, as spelled and normalized
    ProjectName,
    IdentifierKind::Name
);

/// A publisher or a name: which identifier rule applies, and which
/// identifier an [`IdentifierError`] is about
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentifierKind {
    Publisher,
    Name,
}

/// Why a publisher or name cannot spell a project in a `model.toml`, an
/// index usage or an index, see [`IndexPublisher`] and [`IndexName`]
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{}", .kind.rule())]
pub struct IdentifierError {
    pub kind: IdentifierKind,
    /// The value as given
    pub value: String,
}

impl IdentifierKind {
    /// Publishers disallow dots, but names permit them (e.g. `foo.bar`).
    pub(crate) fn allows_dot_separator(self) -> bool {
        self == Self::Name
    }

    /// Whether `value` is valid as this field of an index usage, before
    /// normalizing.
    fn is_valid_unnormalized(self, value: &str) -> bool {
        match self {
            Self::Publisher => crate::purl::is_valid_unnormalized_publisher(value),
            Self::Name => crate::purl::is_valid_unnormalized_name(value),
        }
    }

    /// The field's name in project-field errors.
    const fn field(self) -> &'static str {
        match self {
            Self::Publisher => "publisher",
            Self::Name => "name",
        }
    }

    fn rule(self) -> &'static str {
        match self {
            Self::Publisher => {
                "publisher must be 3-50 ASCII alphanumeric chars, with single ` ` or `-` \
                 separators between words"
            }
            Self::Name => {
                "name must be 3-50 ASCII alphanumeric chars, with single ` `, `-`, or `.` \
                 separators between words"
            }
        }
    }
}

/// A project field as a `model.toml`, an index usage and an index spell
/// it: valid, once normalized (see `normalized`), as that field of a
/// `pkg:sysand` PURL.
macro_rules! index_field {
    ($(#[$doc:meta])* $ty:ident, $kind:expr) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $ty(String);

        impl $ty {
            pub fn parse(value: impl Into<String>) -> Result<Self, IdentifierError> {
                let value = value.into();
                if $kind.is_valid_unnormalized(&value) {
                    Ok(Self(value))
                } else {
                    Err(IdentifierError { kind: $kind, value })
                }
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }

            pub fn into_string(self) -> String {
                self.0
            }

            /// The value as the `pkg:sysand` PURL holds it
            pub fn normalized(&self) -> String {
                normalize_index_field(&self.0)
            }

            /// Whether the value is spelled as [`Self::normalized`] makes it
            pub fn is_normalized(&self) -> bool {
                is_normalized_index_field(&self.0)
            }
        }

        impl TryFrom<String> for $ty {
            type Error = IdentifierError;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::parse(value)
            }
        }

        impl From<$ty> for String {
            fn from(value: $ty) -> Self {
                value.0
            }
        }

        impl AsRef<str> for $ty {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl Display for $ty {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

index_field!(
    /// The publisher of a project as a `model.toml`, an index usage and an
    /// index spell it. Every such publisher is also a valid
    /// [`ProjectPublisher`], but not the other way around
    IndexPublisher,
    IdentifierKind::Publisher
);
index_field!(
    /// The name of a project as a `model.toml`, an index usage and an index
    /// spell it. Every such name is also a valid [`ProjectName`], but not
    /// the other way around
    IndexName,
    IdentifierKind::Name
);

/// `^<version>`: the versions compatible with `version`.
pub fn caret_requirement(version: &semver::Version) -> semver::VersionReq {
    semver::VersionReq {
        comparators: vec![semver::Comparator {
            op: semver::Op::Caret,
            major: version.major,
            minor: Some(version.minor),
            patch: Some(version.patch),
            pre: version.pre.clone(),
        }],
    }
}

/// A project's publisher as an index spells it, when it is an index
/// spelling.
impl TryFrom<&ProjectPublisher> for IndexPublisher {
    type Error = IdentifierError;

    fn try_from(value: &ProjectPublisher) -> Result<Self, Self::Error> {
        Self::parse(value.as_str())
    }
}

/// A project's name as an index spells it, when it is an index spelling.
impl TryFrom<&ProjectName> for IndexName {
    type Error = IdentifierError;

    fn try_from(value: &ProjectName) -> Result<Self, Self::Error> {
        Self::parse(value.as_str())
    }
}

impl From<IndexPublisher> for ProjectPublisher {
    fn from(value: IndexPublisher) -> Self {
        Self {
            normalized: value.normalized(),
            spelling: value.into_string(),
        }
    }
}

impl From<IndexName> for ProjectName {
    fn from(value: IndexName) -> Self {
        Self {
            normalized: value.normalized(),
            spelling: value.into_string(),
        }
    }
}

/// How the publisher or name of a typed usage of any kind normalizes: as
/// an index usage's if it is spelled as an index usage can spell it,
/// otherwise as a project's. A value that is not even a valid project
/// field is kept as it is
pub(crate) fn normalize_typed(value: &str, kind: IdentifierKind) -> String {
    if kind.is_valid_unnormalized(value) {
        normalize_index_field(value)
    } else {
        parse_project_field(value, kind).unwrap_or_else(|_| value.to_owned())
    }
}

/// Normalize a non-index field. For index-compliant strings this
/// is equivalent to [`normalize_index_field`] (and must remain so),
/// but it's very expensive and so the simplified version remains
///
/// After NFKC_Casefold, each run of separators (see [`is_word_char`])
/// becomes a single [`PURL_SEPARATOR`], except a run of a single
/// [`PURL_NAME_SEPARATOR`], which is kept, and runs at either end are
/// dropped. The result only contains word characters, [`PURL_SEPARATOR`]
/// and [`PURL_NAME_SEPARATOR`]. An index-compliant string only has single
/// separators between words, which stay as [`normalize_index_field`] makes
/// them
fn normalize(input: &str) -> String {
    // Implements Unicode D147 (Identifier normalization for comparison),
    // aka NFKC_Casefold(NFD(X)), which icu4x does not provide.
    // Since IGNORABLE codepoints are not present, this simplifies to
    // NFKC(CaseFold(NFKD(X)))
    let decomp = NFKD_NORMALIZER.normalize(input);
    let folded = CASE_MAPPER.fold_string(&decomp);
    let composed = NFKC_NORMALIZER.normalize(&folded);

    let mut normalized = String::with_capacity(composed.len());
    // Length of the current run of separators, and whether it starts with
    // `PURL_NAME_SEPARATOR`
    let mut run = 0usize;
    let mut run_starts_with_dot = false;
    for c in composed.chars() {
        if is_word_char(c) {
            // A run at the start is dropped
            if run > 0 && !normalized.is_empty() {
                normalized.push(char::from(if run == 1 && run_starts_with_dot {
                    PURL_NAME_SEPARATOR
                } else {
                    PURL_SEPARATOR
                }));
            }
            run = 0;
            normalized.push(c);
        } else {
            if run == 0 {
                run_starts_with_dot = c == char::from(PURL_NAME_SEPARATOR);
            }
            run += 1;
        }
    }
    // A run at the end is dropped by never being pushed
    normalized
}

/// Whether `c` is part of a word of a normalized publisher or name: an
/// identifier character (`XID_Continue`) other than punctuation, such as
/// `_`. Everything else separates words
fn is_word_char(c: char) -> bool {
    XID_CONTINUE.contains(c) && !GeneralCategoryGroup::Punctuation.contains(GENERAL_CATEGORY.get(c))
}

/// Lowercases ASCII and replaces spaces with hyphens. Only for the
/// normalization of [`IndexPublisher`] and [`IndexName`]
fn normalize_index_field(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c == char::from(UNNORMALIZED_PURL_SEPARATOR) {
                char::from(PURL_SEPARATOR)
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect()
}

/// Whether `s` is already what [`normalize_index_field`] makes of it: it has
/// no ASCII uppercase letter and no space
fn is_normalized_index_field(s: &str) -> bool {
    !s.bytes()
        .any(|b| b.is_ascii_uppercase() || b == UNNORMALIZED_PURL_SEPARATOR)
}

/// The metamodel to name in the "this may be because" suffix: only a
/// value this version does not recognize is worth naming, since a
/// recognized one cannot be the reason a key is missing.
fn unsupported_metamodel(metamodel: Option<&str>) -> Option<&str> {
    metamodel.filter(|value| KnownMetamodel::recognize(value).is_none())
}

/// Takes a required key, or records that it is missing.
fn require<T>(
    report: &mut Diagnostics,
    value: Option<T>,
    key: &str,
    location: &KeyLocation,
    metamodel: Option<&str>,
) -> Option<T> {
    if value.is_none() {
        report.push(missing_key(key, location, metamodel));
    }
    value
}

#[cfg(test)]
#[path = "./model_tests.rs"]
mod tests;
