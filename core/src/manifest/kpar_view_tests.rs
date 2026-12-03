// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

use std::assert_matches;

use fluent_uri::Iri;

use super::*;
use crate::manifest::view::TableView;

use crate::manifest::MODEL_TOML_FILE;
use crate::manifest::workspace_config::{GroupProperties, MemberPath, WorkspaceConfig};

fn checked_dir(path: &str) -> crate::paths::DirectoryPath {
    crate::paths::DirectoryPath::parse(path).unwrap()
}

fn checked_file(path: &str) -> crate::paths::FilePath {
    crate::paths::FilePath::parse(path).unwrap()
}
/// The manifest form of `raw`, a usage the json reader accepts.
fn of_json(raw: &InterchangeProjectUsageRaw, file: &str) -> Result<Usage, NoManifestForm> {
    usage_of_validated(&raw.validate().expect("a valid json usage"), file)
}

fn publisher(raw: &str) -> IndexPublisher {
    IndexPublisher::parse(raw).expect("a valid publisher")
}

fn name(raw: &str) -> IndexName {
    IndexName::parse(raw).expect("a valid name")
}

fn index(raw_publisher: &str, raw_name: &str, constraint: &str) -> Usage {
    Usage::Index {
        publisher: publisher(raw_publisher),
        name: name(raw_name),
        version_constraint: semver::VersionReq::parse(constraint).expect("a constraint"),
    }
}

fn dir(raw_publisher: &str, raw_name: &str, path: &str) -> Usage {
    Usage::SourcePath {
        publisher: publisher(raw_publisher),
        name: name(raw_name),
        dir: checked_dir(path),
    }
}

fn kpar_path(raw_publisher: &str, raw_name: &str, path: &str) -> Usage {
    Usage::KparPath {
        publisher: publisher(raw_publisher),
        name: name(raw_name),
        kpar_path: checked_file(path),
    }
}

fn url(raw_publisher: &str, raw_name: &str, iri: &str) -> Usage {
    Usage::RemoteKpar {
        publisher: Some(publisher(raw_publisher)),
        name: name(raw_name),
        url: Iri::parse(iri.to_owned()).expect("a valid IRI"),
    }
}

/// An index usage becomes a typed index usage with the version
/// constraint as declared.
#[test]
fn an_index_usage_becomes_a_typed_index_usage() {
    assert_eq!(
        usage(&index("acme", "widgets", "^1.2.3")),
        InterchangeProjectUsageRaw::Index {
            publisher: "acme".to_owned(),
            name: "widgets".to_owned(),
            version_constraint: "^1.2.3".to_owned(),
        }
    );
}

/// A typed usage carries `publisher` and `name` as the manifest spells
/// them: a normalized value is used only where a non-normalized one does
/// not exist.
#[test]
fn a_typed_index_usage_keeps_the_manifest_spelling() {
    assert_eq!(
        usage(&index("Acme Corp", "Wid Get", "^1")),
        InterchangeProjectUsageRaw::Index {
            publisher: "Acme Corp".to_owned(),
            name: "Wid Get".to_owned(),
            version_constraint: "^1".to_owned(),
        }
    );
}

/// A remote-kpar usage becomes a typed remote KPAR usage with the URL as-is.
#[test]
fn a_kpar_url_usage_becomes_a_typed_kpar_url_usage() {
    let target = "https://example.com/a/b.kpar?v=2#frag";
    assert_eq!(
        usage(&url("acme", "widgets", target)),
        InterchangeProjectUsageRaw::RemoteKpar {
            kpar_url: target.to_owned(),
            publisher: Some("acme".to_owned()),
            name: "widgets".to_owned(),
        }
    );
}

/// A standard-library usage declares no publisher, and the typed usage
/// carries none.
#[test]
fn a_stdlib_kpar_url_usage_has_no_publisher() {
    let target = "https://www.omg.org/spec/KerML/20250201/Semantic-Library.kpar";
    let stdlib = Usage::RemoteKpar {
        publisher: None,
        name: name("Kernel Semantic Library"),
        url: Iri::parse(target.to_owned()).expect("a valid IRI"),
    };
    let raw = usage(&stdlib);
    assert_eq!(
        raw,
        InterchangeProjectUsageRaw::RemoteKpar {
            kpar_url: target.to_owned(),
            publisher: None,
            name: "Kernel Semantic Library".to_owned(),
        }
    );
    assert_eq!(
        of_json(&raw, ".project.json").expect("a manifest usage"),
        stdlib
    );
}

/// The view keeps a local usage typed as a path usage, where the archive
/// rewrites it into a typed index usage constrained to the target's
/// version.
#[test]
fn a_dir_usage_becomes_a_typed_directory_usage() {
    assert_eq!(
        usage(&dir("acme", "widgets", "../lib")),
        InterchangeProjectUsageRaw::Directory {
            dir: "../lib".to_owned(),
            publisher: "acme".to_owned(),
            name: "widgets".to_owned(),
        }
    );
}

#[test]
fn a_kpar_path_usage_becomes_a_typed_kpar_usage() {
    assert_eq!(
        usage(&kpar_path("acme", "widgets", "vendor/lib.kpar")),
        InterchangeProjectUsageRaw::KparPath {
            kpar_path: "vendor/lib.kpar".to_owned(),
            publisher: "acme".to_owned(),
            name: "widgets".to_owned(),
        }
    );
}

/// A typed usage carries `publisher` and `name` exactly as the manifest
/// spells them, without normalization.
#[test]
fn a_typed_usage_keeps_the_pair_unnormalized() {
    assert_eq!(
        usage(&dir("Acme Corp", "Wid Get", "../lib")),
        InterchangeProjectUsageRaw::Directory {
            dir: "../lib".to_owned(),
            publisher: "Acme Corp".to_owned(),
            name: "Wid Get".to_owned(),
        }
    );
}

/// A view is consumed by the same code that reads a real KPAR, so every
/// usage it writes has to be one that code accepts, and validating it
/// gives the usage's typed form.
#[test]
fn a_view_usage_is_one_sysand_accepts() {
    for declared in [
        index("Acme Corp", "Wid Get", "^1.2.3"),
        url("acme", "widgets", "https://example.com/a/b.kpar"),
        dir("acme", "widgets", "../lib"),
        dir("Acme Corp", "Wid Get", "lib"),
        kpar_path("acme", "widgets", "vendor/lib.kpar"),
    ] {
        let validated = usage(&declared)
            .validate()
            .unwrap_or_else(|e| panic!("{declared:?} does not validate: {e}"));
        assert_eq!(
            InterchangeProjectUsage::from(&declared),
            validated,
            "{declared:?}"
        );
    }
}

// ----- the pair -----

use std::collections::{BTreeMap, HashSet};

use crate::manifest::diagnostics::KeyLocation;
use crate::manifest::reader::TableReader;
use crate::manifest::spans::Source;

/// A `[project]` whose body is `body`, read and resolved outside any
/// workspace, as a standalone `model.toml` project is.
fn resolved(body: &str) -> ResolvedProject {
    let text = format!("[project]\n{body}");
    let source = Source::new("model.toml", text.as_str());
    let table = source.read().expect("the test document parses");
    ProjectManifest::validate(&TableReader::new(
        TableView::root(&table),
        None,
        KeyLocation::TopLevel,
        &source,
    ))
    .expect("the manifest validates")
    .into_parts()
    .0
    .resolve()
    .expect("the manifest resolves")
    .into_parts()
    .0
}

/// The keys `[project]` requires: the three every metamodel needs, the
/// `metamodel` itself, and the `sources` an OMG-metamodel project needs.
const REQUIRED: &str = r#"publisher = "acme"
name = "widgets"
version = "1.2.3"
sources = []
metamodel = "https://www.omg.org/spec/SysML/20250201"
"#;

/// A reader over a fixed set of files, standing in for a directory.
fn files(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    entries
        .iter()
        .map(|(path, contents)| ((*path).to_owned(), (*contents).to_owned()))
        .collect()
}

fn reader(files: &BTreeMap<String, String>) -> impl FnMut(&Utf8UnixPath) -> Result<String, String> {
    move |path| {
        files
            .get(path.as_str())
            .cloned()
            .ok_or_else(|| format!("no such file `{path}`"))
    }
}

/// The `sources` of a project the test knows is an OMG one.
fn omg_sources(project: &ResolvedProject) -> &Sources {
    project.sources().expect("an OMG-metamodel project")
}

fn maps(body: &str, entries: &[(&str, &str)]) -> (SymbolIndex, ChecksumMap) {
    let project = resolved(body);
    let files = files(entries);
    source_maps(omg_sources(&project), reader(&files)).expect("the sources are readable")
}

const FULL: &str = r#"publisher = "Acme Corp"
name = "widgets"
version = "1.2.3"
sources = ["a.sysml"]
description = "A description."
license = "MIT OR Apache-2.0"
topics = ["systems", "demo"]
metamodel = "https://www.omg.org/spec/SysML/20250201"
maintainers = ["Fine Person <fine@example.com>"]

[project.urls]
website = "https://example.com/"
documentation = "https://example.com/docs"
repository = "https://example.com/git"
"#;

#[test]
fn the_project_table_maps_onto_project_json() {
    let info = info(&resolved(FULL));
    assert_eq!(info.name, "widgets");
    assert_eq!(info.publisher.as_deref(), Some("Acme Corp"));
    assert_eq!(info.version, "1.2.3");
    assert_eq!(info.description.as_deref(), Some("A description."));
    // `spdx::Expression` prints the string it was parsed from, so the
    // manifest's spelling survives.
    assert_eq!(info.license.as_deref(), Some("MIT OR Apache-2.0"));
    assert_eq!(info.maintainer, ["Fine Person <fine@example.com>"]);
    assert_eq!(info.website.as_deref(), Some("https://example.com/"));
    assert_eq!(info.topic, ["systems", "demo"]);
    assert_eq!(info.usage, Vec::new());
}

#[test]
fn a_minimal_project_writes_only_what_it_has() {
    let info = info(&resolved(REQUIRED));
    assert_eq!(info.publisher.as_deref(), Some("acme"));
    assert_eq!(info.description, None);
    assert_eq!(info.license, None);
    assert_eq!(info.website, None);
    assert_eq!(info.maintainer, Vec::<String>::new());
    assert_eq!(info.topic, Vec::<String>::new());
    assert_eq!(info.usage, Vec::new());
}

/// The archive omits `publisher` from the `.project.json` of a project
/// carrying `stdlib`. The view keeps it: the standard library's own `dir`
/// usages require the target to declare the publisher they name.
#[test]
fn a_stdlib_project_keeps_its_publisher_in_the_view() {
    let info = info(&resolved(
        r#"publisher = "OMG"
name = "Kernel Semantic Library"
version = "1.0.0"
sources = []
stdlib = "Semantic-Library"
metamodel = "https://www.omg.org/spec/KerML/20250201"
"#,
    ));
    assert_eq!(info.publisher.as_deref(), Some("OMG"));
}

/// `urls.repository` and `urls.documentation` have no counterpart in
/// `.project.json` and are dropped.
#[test]
fn documentation_and_repository_urls_are_dropped() {
    let info = info(&resolved(FULL));
    assert_eq!(info.website.as_deref(), Some("https://example.com/"));
    let rendered = serde_json::to_string(&info).expect("serializes");
    assert!(!rendered.contains("example.com/docs"), "{rendered}");
    assert!(!rendered.contains("example.com/git"), "{rendered}");
}

#[test]
fn usages_are_mapped_in_manifest_order() {
    let info = info(&resolved(&format!(
        r#"{REQUIRED}
[[inline-usages]]
publisher = "acme"
name = "first"
version = "^1"

[[inline-usages]]
publisher = "acme"
name = "second"
dir = "../second"

[[inline-usages]]
publisher = "acme"
name = "third"
kpar-url = "https://example.com/third.kpar"
"#
    )));
    assert_eq!(
        info.usage,
        [
            InterchangeProjectUsageRaw::Index {
                publisher: "acme".to_owned(),
                name: "first".to_owned(),
                version_constraint: "^1".to_owned(),
            },
            InterchangeProjectUsageRaw::Directory {
                dir: "../second".to_owned(),
                publisher: "acme".to_owned(),
                name: "second".to_owned(),
            },
            InterchangeProjectUsageRaw::RemoteKpar {
                kpar_url: "https://example.com/third.kpar".to_owned(),
                publisher: Some("acme".to_owned()),
                name: "third".to_owned(),
            },
        ]
    );
}

#[test]
fn project_json_from_the_view_validates() {
    let project = resolved(FULL);
    info(&project).validate().expect("a valid `.project.json`");
}

#[test]
fn the_metamodel_is_copied_into_meta_json() {
    let project = resolved(FULL);
    let meta = meta(
        &project,
        &jiff::Timestamp::UNIX_EPOCH,
        SymbolIndex::new(),
        ChecksumMap::new(),
    );
    assert_eq!(
        meta.metamodel.as_deref(),
        Some("https://www.omg.org/spec/SysML/20250201")
    );
}

/// `created` is written the one way `InterchangeProjectMetadataRaw` is
/// documented to be written.
#[test]
fn created_is_formatted_as_the_metadata_helper_formats_it() {
    let instant: jiff::Timestamp = "2026-09-14T12:34:56Z".parse().expect("an instant");
    let project = resolved(REQUIRED);
    let meta = meta(&project, &instant, SymbolIndex::new(), ChecksumMap::new());
    assert_eq!(meta.created, format_created(&instant));
}

#[test]
fn the_derived_and_implied_flags_are_omitted() {
    let project = resolved(REQUIRED);
    let meta = meta(
        &project,
        &jiff::Timestamp::UNIX_EPOCH,
        SymbolIndex::new(),
        ChecksumMap::new(),
    );
    assert_eq!(meta.includes_derived, None);
    assert_eq!(meta.includes_implied, None);
}

#[test]
fn every_source_gets_a_checksum_entry() {
    let (_, checksum) = maps(
        &REQUIRED.replace(
            "sources = []",
            r#"sources = ["b.sysml", "a.kerml", "c.sysml"]"#,
        ),
        &[
            ("b.sysml", "part def B;"),
            ("a.kerml", "package A;"),
            ("c.sysml", "part def C;"),
        ],
    );
    assert_eq!(
        checksum.keys().collect::<Vec<_>>(),
        ["b.sysml", "a.kerml", "c.sysml"]
    );
}

#[test]
fn a_checksum_is_the_sha256_of_the_contents() {
    let (_, checksum) = maps(
        &REQUIRED.replace("sources = []", "sources = [\"a.sysml\"]"),
        &[("a.sysml", "part def A;")],
    );
    let entry = &checksum["a.sysml"];
    assert_eq!(entry.value, sha256_lowercase_hex("part def A;"));
    assert_eq!(entry.algorithm, "SHA256");
}

#[test]
fn every_top_level_symbol_points_at_its_file() {
    let (index, _) = maps(
        &REQUIRED.replace("sources = []", r#"sources = ["a.sysml", "b.kerml"]"#),
        &[
            ("a.sysml", "part def A;\npart def B;"),
            ("b.kerml", "package C;"),
        ],
    );
    assert_eq!(
        index.iter().collect::<Vec<_>>(),
        [
            (&"A".to_owned(), &"a.sysml".to_owned()),
            (&"B".to_owned(), &"a.sysml".to_owned()),
            (&"C".to_owned(), &"b.kerml".to_owned()),
        ]
    );
}

/// `index` maps a symbol onto one path, so a symbol declared twice keeps
/// the later file.
#[test]
fn a_symbol_in_two_files_points_at_the_last() {
    let (index, _) = maps(
        &REQUIRED.replace("sources = []", r#"sources = ["a.sysml", "b.sysml"]"#),
        &[("a.sysml", "part def A;"), ("b.sysml", "part def A;")],
    );
    assert_eq!(index["A"], "b.sysml");
}

#[test]
fn a_source_with_no_symbols_still_gets_a_checksum() {
    let (index, checksum) = maps(
        &REQUIRED.replace("sources = []", "sources = [\"empty.sysml\"]"),
        &[("empty.sysml", "")],
    );
    assert!(index.is_empty());
    assert!(checksum.contains_key("empty.sysml"));
}

/// `sources` is not written into a KPAR because the paths it lists are
/// recoverable from these two maps.
#[test]
fn the_two_maps_recover_the_source_list() {
    let body = REQUIRED.replace("sources = []", r#"sources = ["a.sysml", "empty.sysml"]"#);
    let project = resolved(&body);
    let files = files(&[("a.sysml", "part def A;"), ("empty.sysml", "")]);
    let (index, checksum) = source_maps(omg_sources(&project), reader(&files)).expect("readable");
    let meta = meta(
        &project,
        &jiff::Timestamp::UNIX_EPOCH,
        index.clone(),
        checksum,
    );

    let sources: HashSet<String> = omg_sources(&project)
        .iter()
        .map(|path| path.as_str().to_owned())
        .collect();
    assert_eq!(meta.source_paths(true), sources);
    // The index never points outside the list, so the union does not
    // depend on which half it is taken from.
    assert_eq!(meta.source_paths(false), meta.source_paths(true));
    assert!(index.values().all(|path| sources.contains(path)));
}

#[test]
fn a_project_with_no_sources_gets_two_empty_maps() {
    let (index, checksum) = maps(REQUIRED, &[]);
    assert!(index.is_empty());
    assert!(checksum.is_empty());
}

#[test]
fn meta_json_from_the_view_validates() {
    let project = resolved(FULL);
    let files = files(&[("a.sysml", "part def A;")]);
    let (_, meta) = view(&project, &jiff::Timestamp::now(), reader(&files)).expect("readable");
    // The strict validator, not the partial one, which accepts a
    // `metamodel` that is no URL and a `created` that is no timestamp.
    meta.validate().expect("a valid `.meta.json`");
}

/// The guard on the test above: a `metamodel` outside the four cannot
/// reach a view, because the manifest carrying one does not read.
#[test]
fn an_unrecognized_metamodel_never_reaches_the_view() {
    let text = format!(
        "[project]\n{}metamodel = \"not a url at all\"\n",
        REQUIRED.replace(
            "metamodel = \"https://www.omg.org/spec/SysML/20250201\"\n",
            ""
        )
    );
    let source = Source::new("model.toml", text.as_str());
    let table = source.read().expect("the document parses");
    ProjectManifest::validate(&TableReader::new(
        TableView::root(&table),
        None,
        KeyLocation::TopLevel,
        &source,
    ))
    .expect_err("the manifest is rejected");
}

#[test]
fn a_source_that_cannot_be_read_reports_the_readers_error() {
    let project = resolved(&REQUIRED.replace("sources = []", "sources = [\"a.sysml\"]"));
    let files = files(&[]);
    let error = source_maps(omg_sources(&project), reader(&files)).expect_err("nothing to read");
    assert_eq!(error.to_string(), "no such file `a.sysml`");
}

#[test]
fn a_source_that_does_not_parse_stops_the_view() {
    let project = resolved(&REQUIRED.replace("sources = []", "sources = [\"a.sysml\"]"));
    let files = files(&[("a.sysml", "package Foo { /*")]);
    let error =
        source_maps(omg_sources(&project), reader(&files)).expect_err("an unterminated comment");
    assert_eq!(
        error.to_string(),
        "failed to extract symbol names from `a.sysml`"
    );
    let ViewError::Symbols(symbols) = &error else {
        panic!("a symbols error: {error:?}");
    };
    assert!(
        std::error::Error::source(symbols).is_some(),
        "the parse error is the source: {symbols:?}"
    );
}

/// Unlike a manifest report, a view does not accumulate: the caller's
/// error is one value.
#[test]
fn reading_stops_at_the_first_failure() {
    let project =
        resolved(&REQUIRED.replace("sources = []", r#"sources = ["a.sysml", "b.sysml"]"#));
    let files = files(&[]);
    let error = source_maps(omg_sources(&project), reader(&files)).expect_err("nothing to read");
    assert_eq!(error.to_string(), "no such file `a.sysml`");
}

/// The entry point is the two halves and cannot drift from them.
#[test]
fn the_view_is_the_two_halves() {
    let project = resolved(FULL);
    let files = files(&[("a.sysml", "part def A;")]);
    let created = jiff::Timestamp::UNIX_EPOCH;

    let (whole_info, whole_meta) = view(&project, &created, reader(&files)).expect("readable");
    let (index, checksum) = source_maps(omg_sources(&project), reader(&files)).expect("readable");
    assert_eq!(whole_info, info(&project));
    assert_eq!(whole_meta, meta(&project, &created, index, checksum));
}

// --- reading a json usage as a manifest usage -------------------------

fn raw_resource(resource: &str, constraint: Option<&str>) -> InterchangeProjectUsageRaw {
    InterchangeProjectUsageRaw::Resource {
        resource: resource.to_owned(),
        version_constraint: constraint.map(str::to_owned),
    }
}

#[test]
fn a_resource_usage_has_no_manifest_form() {
    for resource in [
        "pkg:sysand/acme/lib",
        "urn:kpar:something",
        "https://www.omg.org/spec/KerML/20250201/Semantic-Library.kpar",
    ] {
        let error = of_json(&raw_resource(resource, Some("^1")), ".project.json")
            .expect_err("a resource usage");

        assert_matches!(&error, NoManifestForm::Resource(r) if r == resource);
        assert!(
            error
                .to_string()
                .contains("cannot declare a resource usage")
        );
    }
}

#[test]
fn a_directory_usage_becomes_a_dir_entry() {
    let usage = of_json(
        &InterchangeProjectUsageRaw::Directory {
            dir: "../lib".to_owned(),
            publisher: "acme".to_owned(),
            name: "lib".to_owned(),
        },
        ".project.json",
    )
    .expect("a dir usage");

    assert_matches!(
        usage,
        Usage::SourcePath {
            publisher: _,
            name: _,
            dir: _
        }
    );
}

#[test]
fn a_kpar_path_usage_becomes_a_kpar_path_entry() {
    let usage = of_json(
        &InterchangeProjectUsageRaw::KparPath {
            kpar_path: "vendor/lib.kpar".to_owned(),
            publisher: "acme".to_owned(),
            name: "lib".to_owned(),
        },
        ".project.json",
    )
    .expect("a kpar-path usage");

    assert_matches!(
        usage,
        Usage::KparPath {
            publisher: _,
            name: _,
            kpar_path: _
        }
    );
}

#[test]
fn a_target_whose_identifiers_the_rule_refuses_names_its_file() {
    // A raw typed usage's publisher and name are unvalidated strings
    // copied from the target's `.project.json`. The fix is in that
    // file, so the message says which.
    let error = of_json(
        &InterchangeProjectUsageRaw::Directory {
            dir: "../lib".to_owned(),
            publisher: "x_y".to_owned(),
            name: "lib".to_owned(),
        },
        "../lib/.project.json",
    )
    .expect_err("an identifier a manifest cannot hold");

    assert_matches!(
        error,
        NoManifestForm::Identifier {
            file: _,
            problem: _
        }
    );
    assert!(error.to_string().contains("../lib/.project.json"));
}

#[test]
fn the_forward_map_keeps_the_manifest_spelling() {
    // A publisher written `ACME` comes back `ACME`.
    let shouted = Usage::Index {
        publisher: IndexPublisher::parse("ACME").expect("a publisher"),
        name: IndexName::parse("Lib").expect("a name"),
        version_constraint: semver::VersionReq::parse("^1").expect("a constraint"),
    };

    let back = of_json(&usage(&shouted), ".project.json").expect("an index usage");
    assert_eq!(back.publisher().expect("a publisher").as_str(), "ACME");
    assert_eq!(back.name().as_str(), "Lib");
}

// ------------------- resolving against a workspace table

const INHERITS_VERSION: &str = r#"manifest-version = "1.0"

[project]
publisher = "acme"
name = "widgets"
version.workspace = true
sources = []
metamodel = "https://www.omg.org/spec/SysML/20250201"
"#;

#[test]
fn resolve_member_text_follows_the_config() {
    let config = WorkspaceConfig {
        members: vec![MemberPath {
            raw: "apps/member".to_owned(),
            path: checked_dir("apps/member"),
            at: None,
        }],
        default_group: GroupProperties {
            version: Some("9.9.9".parse().expect("a version")),
            ..Default::default()
        },
        ..Default::default()
    };
    let project = config
        .resolve_member_text(0, MODEL_TOML_FILE, INHERITS_VERSION)
        .expect("the marker follows the config");
    assert_eq!(project.version.to_string(), "9.9.9");
}

/// The wrapper without a table refuses, and the *message* says why: a
/// default table would not refuse, it would say the group does not give
/// the key, so `is_err` alone would not tell the two apart.
#[test]
fn resolved_of_text_still_refuses_without_a_table() {
    let error =
        resolved_of_text(MODEL_TOML_FILE, INHERITS_VERSION).expect_err("no table, no inheritance");
    assert!(
        error.to_string().contains("not a member of any workspace"),
        "{error}"
    );
}

/// The view's `checksum` is `Some(map)`, never `None`: a project with no
/// sources gets an empty map.
///
/// A `model.toml` project always knows which files it lists, so "no
/// checksums recorded" and "no sources" are the same statement, where a
/// json project's absent `checksum` means neither.
///
/// Pinned because the distinction is visible from the bindings, where
/// `Some(empty)` becomes an empty map and `None` becomes null.
#[test]
fn a_source_project_view_carries_an_empty_checksum_map() {
    let text = r#"manifest-version = "1.0"

[project]
publisher = "acme"
name = "widgets"
version = "1.0.0"
sources = []
metamodel = "https://www.omg.org/spec/SysML/20250201"
"#;
    let project = resolved_of_text(MODEL_TOML_FILE, text).expect("a project");
    let (_info, meta) = view(&project, &jiff::Timestamp::UNIX_EPOCH, |_path| {
        Err::<String, _>("no source is read: the project lists none")
    })
    .expect("the view is built");

    let checksum = meta.checksum.expect("a view always records a checksum map");
    assert!(checksum.is_empty(), "{checksum:?}");
    assert_eq!(meta.index, Some(IndexMap::new()));
}
