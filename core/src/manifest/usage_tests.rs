// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

use std::assert_matches;

use toml_edit::Document;

use crate::manifest::common::{InheritFrom, InheritMarker};
use crate::manifest::diagnostics::{Diagnostic, Diagnostics, KeyLocation, Severity};
use crate::manifest::reader::TableReader;
use crate::manifest::spans::Source;
use crate::manifest::usage::{MemberUsage, Usage, UsageRaw, UsageSite, check_duplicates};
use crate::manifest::view::TableView;
use crate::model::{IndexName, IndexPublisher};

/// The reading flow of a `model.toml`, minus the `[project]` and
/// `[workspace]` tables: parse once, read the entries out of the values.
fn read(text: &str) -> Vec<UsageRaw> {
    let source = Source::new("model.toml", text);
    let table = source.read().expect("the test document parses");
    entries(&top(&table, &source), "inline-usages")
        .iter()
        .map(|entry| UsageRaw::from_table(entry.raw()))
        .collect()
}

fn top<'a>(table: &'a Document<String>, source: &'a Source<'a>) -> TableReader<'a> {
    TableReader::new(TableView::root(table), None, KeyLocation::TopLevel, source)
}

/// The `[[inline-usages]]` of a parsed table, wherever it sits.
fn entries<'a>(table: &TableReader<'a>, key: &str) -> Vec<TableReader<'a>> {
    let mut report = Diagnostics::new();
    let entries = table.tables(key, &mut report);
    assert!(report.is_empty(), "the test entries are tables");
    entries
}

fn site<'a>(index: usize, entry: &'a TableReader<'a>) -> UsageSite<'a> {
    UsageSite {
        array: "inline-usages",
        index,
        entry,
    }
}

fn members(text: &str) -> Vec<Result<MemberUsage, Diagnostics>> {
    let source = Source::new("model.toml", text);
    let table = source.read().expect("the test document parses");
    let entries = entries(&top(&table, &source), "inline-usages");
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            UsageRaw::from_table(entry.raw()).validate_member(&site(index, entry))
        })
        .collect()
}

/// One `[[inline-usages]]` entry, whose keys therefore start on line 2.
fn one(body: &str) -> String {
    format!("[[inline-usages]]\n{body}")
}

fn member(body: &str) -> MemberUsage {
    members(&one(body))
        .pop()
        .expect("one entry")
        .expect("the entry validates")
}

/// One entry that validates, as the declared usage it is.
fn accepted(body: &str) -> Usage {
    match member(body) {
        MemberUsage::Declared(usage) => usage,
        other @ MemberUsage::Inherited {
            publisher: _,
            name: _,
            from: _,
            at: _,
        } => {
            panic!("expected a declared usage, got `{other:?}`")
        }
    }
}

fn rejected(body: &str) -> Diagnostics {
    members(&one(body))
        .pop()
        .expect("one entry")
        .expect_err("the entry is rejected")
}

fn texts(report: &Diagnostics) -> Vec<String> {
    report
        .diagnostics()
        .iter()
        .map(|diagnostic| diagnostic.message.clone())
        .collect()
}

fn places(report: &Diagnostics) -> Vec<(usize, usize)> {
    report
        .diagnostics()
        .iter()
        .map(|diagnostic| {
            let position = diagnostic.position.as_ref().expect("positioned");
            (position.line, position.column)
        })
        .collect()
}

fn publisher(raw: &str) -> IndexPublisher {
    IndexPublisher::parse(raw).expect("a valid publisher")
}

fn name(raw: &str) -> IndexName {
    IndexName::parse(raw).expect("a valid name")
}

// ----------------------------------------------------------------------
// The raw shape.

/// `git`/`rev`/`tag`/`branch` are recognized so that declaring one can be
/// refused as the postponement it is.
#[test]
fn a_usage_entry_deserializes_every_recognized_key() {
    let raws = read(&one(concat!(
        "publisher = \"acme\"\n",
        "name = \"lib\"\n",
        "version = \"^1.2\"\n",
        "dir = \"../lib\"\n",
        "kpar-path = \"../lib.kpar\"\n",
        "kpar-url = \"https://example.com/lib.kpar\"\n",
        "git = \"https://example.com/lib.git\"\n",
        "rev = \"abc123\"\n",
        "tag = \"v1\"\n",
        "branch = \"main\"\n",
        "workspace = true\n",
    )));
    let raw = &raws[0];
    assert_eq!(raw.publisher.as_deref(), Some("acme"));
    assert_eq!(raw.name.as_deref(), Some("lib"));
    assert_eq!(raw.version.as_deref(), Some("^1.2"));
    assert_eq!(raw.dir.as_deref(), Some("../lib"));
    assert_eq!(raw.kpar_path.as_deref(), Some("../lib.kpar"));
    assert_eq!(raw.url.as_deref(), Some("https://example.com/lib.kpar"));
    assert_eq!(raw.git.as_deref(), Some("https://example.com/lib.git"));
    assert_eq!(raw.rev.as_deref(), Some("abc123"));
    assert_eq!(raw.tag.as_deref(), Some("v1"));
    assert_eq!(raw.branch.as_deref(), Some("main"));
    assert!(raw.workspace.is_some());
    assert!(raw.unknown.is_empty());
}

/// Parsing never fails on content, so an unknown key is collected and a value of the wrong
/// shape is carried to validation.
#[test]
fn unaccepted_keys_are_collected_not_dropped() {
    let raws = read(&one(concat!(
        "publisher = \"a !b\"\n",
        "name = \"lib\"\n",
        "colour = \"red\"\n",
        "shape = \"round\"\n",
    )));
    let raw = &raws[0];
    assert_eq!(raw.unknown.iter().collect::<Vec<_>>(), ["colour", "shape"]);
    assert_eq!(raw.publisher.as_deref(), Some("a !b"));
}

/// A value of the wrong TOML *type* is a diagnostic like any other, so
/// it accumulates with what else the entry gets wrong.
#[test]
fn a_toml_type_error_accumulates_like_every_other() {
    let report = rejected("name = 3\npublisher = \"a !b\"\n");
    assert_eq!(
        texts(&report),
        [
            "`name` in usage `a !b/<none>` must be a string, but it is an integer",
            "publisher must be 3-50 ASCII alphanumeric chars, with single ` ` or `-` separators between words",
        ]
    );
    assert_eq!(places(&report), [(2, 1), (3, 1)]);
}

#[test]
fn a_usage_raw_round_trips_through_toml() {
    for body in [
        r#"publisher = "acme"
name = "lib"
version = "^1.2"
"#,
        r#"publisher = "acme"
name = "lib"
dir = "../lib"
"#,
        r#"publisher = "acme"
name = "lib"
kpar-path = "../lib.kpar"
"#,
        r#"publisher = "acme"
name = "lib"
kpar-url = "https://example.com/l.kpar"
"#,
        r#"publisher = "acme"
name = "lib"
workspace = "legacy"
"#,
    ] {
        let raws = read(&one(body));
        let written = toml_edit::ser::to_string(&raws[0]).expect("serializes");
        let again = read(&one(&written));
        assert_eq!(raws[0], again[0], "round trip of {body:?}");
    }
}

// ----------------------------------------------------------------------
// Values and kind detection.

/// An index usage is the entry that carries none of the kind keys.
#[test]
fn a_usage_without_a_kind_key_is_an_index_usage() {
    assert_eq!(
        member(
            r#"publisher = "acme"
name = "lib"
version = "^1.2"
"#
        ),
        MemberUsage::Declared(Usage::Index {
            publisher: publisher("acme"),
            name: name("lib"),
            version_constraint: semver::VersionReq::parse("^1.2").expect("a requirement"),
        })
    );
}

/// A value of the right type but the wrong shape is Sysand's to report,
/// with a position, and it must not stop the entries after it from being
/// read.
#[test]
fn an_invalid_publisher_is_a_positioned_diagnostic() {
    let text = concat!(
        "[[inline-usages]]\n",
        "publisher = \"a !b\"\n",
        "name = \"lib\"\n",
        "version = \"^1\"\n",
        "\n",
        "[[inline-usages]]\n",
        "publisher = \"acme\"\n",
        "name = \"other\"\n",
        "version = \"^1\"\n",
    );
    let results = members(text);
    let report = results[0].as_ref().expect_err("rejected");
    assert_eq!(
        texts(report),
        [
            "publisher must be 3-50 ASCII alphanumeric chars, with single ` ` or `-` separators between words"
        ]
    );
    assert_eq!(places(report), [(2, 1)]);
    assert!(results[1].is_ok(), "the entry after it still validates");
}

#[test]
fn an_invalid_version_requirement_is_reported() {
    let report = rejected(
        r#"publisher = "acme"
name = "lib"
version = "wat"
"#,
    );
    assert_eq!(
        texts(&report),
        [
            "usage `acme/lib` sets `version = \"wat\"`, which is not a version requirement: unexpected character 'w' while parsing major version number"
        ]
    );
    assert_eq!(places(&report), [(4, 1)]);
}

#[test]
fn an_invalid_kpar_url_is_reported() {
    let report = rejected(
        r#"publisher = "acme"
name = "lib"
kpar-url = "not an iri"
"#,
    );
    assert_eq!(
        texts(&report),
        [
            "usage `acme/lib` sets `kpar-url = \"not an iri\"`, which is not a valid IRI: unexpected character at index 3"
        ]
    );
    assert_eq!(places(&report), [(4, 1)]);
}

/// A `kpar-url` takes an `http` or `https` URL; a local archive is a
/// `kpar-path`.
#[test]
fn a_non_http_kpar_url_is_rejected() {
    for url in ["file:///tmp/lib.kpar", "ftp://example.com/lib.kpar"] {
        let report = rejected(&format!(
            r#"publisher = "acme"
name = "lib"
kpar-url = "{url}"
"#
        ));
        assert_eq!(
            texts(&report),
            [format!(
                "usage `acme/lib` sets `kpar-url = \"{url}\"`, which is not an `http` or \
                 `https` URL"
            )]
        );
        assert_eq!(places(&report), [(4, 1)]);
    }
    for url in [
        "http://example.com/lib.kpar",
        "HTTPS://example.com/lib.kpar",
    ] {
        accepted(&format!(
            r#"publisher = "acme"
name = "lib"
kpar-url = "{url}"
"#
        ));
    }
}

/// A local path is taken exactly as written, so only the normal form is
/// admitted: relative, with `..` only leading.
#[test]
fn a_local_path_in_normal_form_is_accepted() {
    for path in ["lib", "libs/lib", "..", "../lib", "../../libs/lib"] {
        let usage = accepted(&format!(
            r#"publisher = "acme"
name = "lib"
dir = "{path}"
"#
        ));
        assert_eq!(
            usage.local_path().map(typed_path::Utf8Path::as_str),
            Some(path),
            "`{path}` is taken as written"
        );
    }
}

#[test]
fn a_local_path_not_in_normal_form_is_refused() {
    const DOUBLE: &str = "contains two consecutive\ndirectory separators `/`, which is forbidden";
    const CURRENT: &str = "contains a forbidden relative component `.`";
    const PARENT: &str = "contains a `..` component that is not one of the leading components";
    for (key, path, reason) in [
        ("dir", "", DOUBLE),
        ("dir", ".", CURRENT),
        ("dir", "./lib", CURRENT),
        ("dir", "libs//lib", DOUBLE),
        ("dir", "libs/./lib", CURRENT),
        ("dir", "libs/../lib", PARENT),
        ("dir", "../libs/../lib", PARENT),
        ("dir", "/opt/libs/lib", "is absolute"),
        ("dir", "C:/libs/lib", "is absolute"),
        ("kpar-path", "/opt/lib.kpar", "is absolute"),
        ("dir", "libs\\\\lib", "contains a backslash"),
        ("kpar-path", "./lib.kpar", CURRENT),
    ] {
        let report = rejected(&format!(
            r#"publisher = "acme"
name = "lib"
{key} = "{path}"
"#
        ));
        let written = path.replace("\\\\", "\\");
        let [text] = texts(&report).try_into().expect("one diagnostic");
        let prefix = format!(
            "usage `acme/lib` sets `{key} = \"{written}\"`, which is not a valid local \
             path:\npath `{written}` "
        );
        assert!(
            text.strip_prefix(&prefix)
                .is_some_and(|rest| rest.starts_with(reason)),
            "`{path}`: {text}"
        );
        assert_eq!(places(&report), [(4, 1)], "`{path}`");
    }
}

/// Only the index kind takes a version requirement. The `kpar-url` text
/// differs from the other kinds': it says an IRI names one release.
#[test]
fn only_index_usages_take_a_version_constraint() {
    for (kind, rendered) in [
        ("dir = \"../lib\"", "a `dir` usage does not take"),
        (
            "kpar-path = \"../lib.kpar\"",
            "a `kpar-path` usage does not take",
        ),
        (
            "kpar-url = \"https://example.com/lib.kpar\"",
            "a `kpar-url` usage does not take; the IRI names one release",
        ),
    ] {
        let report = rejected(&format!(
            r#"publisher = "acme"
name = "lib"
version = "^1"
{kind}
"#
        ));
        assert_eq!(
            texts(&report),
            [format!(
                "usage `acme/lib` carries `version`, which {rendered}"
            )],
            "for {kind}"
        );
        assert_eq!(places(&report), [(4, 1)], "for {kind}");
    }
}

/// An index usage takes a publisher, a name and a version constraint. An
/// entry with no kind key is an index usage, so a missing `version` is a
/// missing constraint.
#[test]
fn an_index_usage_requires_a_version() {
    let report = rejected(
        r#"publisher = "acme"
name = "lib"
"#,
    );
    assert_eq!(
        texts(&report),
        [
            "usage `acme/lib` names no `dir`, `kpar-path` or `kpar-url`, so it is an index usage; \
             an index usage requires a `version` constraint"
        ]
    );
    assert_eq!(places(&report), [(1, 1)]);
}

/// At most one of the kind keys may be present.
#[test]
fn a_usage_carrying_two_kind_keys_is_rejected() {
    for kinds in [
        r#"dir = "../lib"
kpar-url = "https://example.com/l.kpar""#,
        r#"dir = "../lib"
kpar-path = "../lib.kpar""#,
        r#"dir = "../lib"
kpar-path = "../lib.kpar"
kpar-url = "https://example.com/l.kpar""#,
    ] {
        let report = rejected(&format!(
            r#"publisher = "acme"
name = "lib"
{kinds}
"#
        ));
        assert_eq!(
            texts(&report),
            ["usage `acme/lib` carries more than one of `dir`, `kpar-path`, `kpar-url`"],
            "for {kinds}"
        );
        assert_eq!(places(&report), [(1, 1)], "for {kinds}");
    }
}

/// Every usage carries a publisher except a standard-library usage,
/// which is the one entry that may omit `publisher`.
#[test]
fn every_usage_names_its_publisher() {
    let report = rejected(
        r#"name = "lib"
version = "^1"
"#,
    );
    assert_eq!(
        texts(&report),
        [
            "usage `lib` has no `publisher`; only a standard-library usage, whose \
             `kpar-url` is an OMG standard-library IRI, may omit it"
        ]
    );
    assert_eq!(places(&report), [(1, 1)]);
}

/// The exemption is the IRI's, not the kind's: a `kpar-url` anywhere
/// else still names its publisher.
#[test]
fn a_publisher_less_kpar_url_elsewhere_is_refused() {
    let report = rejected(
        r#"name = "lib"
kpar-url = "https://example.com/lib.kpar"
"#,
    );
    assert_eq!(
        texts(&report),
        [
            "usage `lib` has no `publisher`; only a standard-library usage, whose \
             `kpar-url` is an OMG standard-library IRI, may omit it"
        ]
    );
}

/// And it is the `kpar-url` kind's alone: a `dir` usage at no IRI at all
/// cannot claim it.
#[test]
fn a_publisher_less_dir_usage_is_refused() {
    let report = rejected(
        r#"name = "lib"
dir = "../lib"
"#,
    );
    assert_eq!(
        texts(&report),
        [
            "usage `lib` has no `publisher`; only a standard-library usage, whose \
             `kpar-url` is an OMG standard-library IRI, may omit it"
        ]
    );
}

/// Such a usage declares no `publisher`, and for the dependency graph
/// and the lockfile has the identity `(omg, <name>)`.
#[test]
fn a_publisher_less_kpar_url_at_an_omg_iri_is_accepted() {
    let usage = accepted(
        r#"name = "Semantic-Library"
kpar-url = "https://www.omg.org/spec/KerML/20250201/Semantic-Library.kpar"
"#,
    );
    assert!(usage.publisher().is_none(), "{usage:?}");
    assert_eq!(usage.identity().publisher, "omg");
    assert_eq!(usage.identity().name, "semantic-library");
    // Such a usage is spelled by its name alone.
    assert_eq!(usage.to_string(), "Semantic-Library");
}

/// The IRI *permits* an absent publisher; it does not override a present
/// one. An author who writes `OMG` gets `OMG`.
#[test]
fn a_declared_publisher_is_kept_at_an_omg_iri() {
    let usage = accepted(
        r#"publisher = "OMG"
name = "Semantic-Library"
kpar-url = "https://www.omg.org/spec/KerML/20250201/Semantic-Library.kpar"
"#,
    );
    assert_eq!(usage.publisher().expect("a publisher").as_str(), "OMG");
    assert_eq!(usage.to_string(), "OMG/Semantic-Library");
}

/// The version-constraint rule, on the entry that runs into it: a
/// standard-library usage is a `kpar-url`, and a `kpar-url` takes no
/// version constraint. The usage is labelled by its name alone.
#[test]
fn an_omg_iri_with_a_version_is_refused() {
    let report = rejected(
        r#"name = "Semantic-Library"
version = "^1"
kpar-url = "https://www.omg.org/spec/KerML/20250201/Semantic-Library.kpar"
"#,
    );
    assert_eq!(
        texts(&report),
        [
            "usage `Semantic-Library` carries `version`, which a `kpar-url` usage does not take; \
             the IRI names one release"
        ]
    );
}

/// The shape decides whether an entry may omit its publisher.
#[test]
fn the_omg_stdlib_iri_shape() {
    use crate::model::is_omg_stdlib_iri;
    for accepted in [
        "https://www.omg.org/spec/KerML/20250201/Semantic-Library.kpar",
        "https://www.omg.org/spec/SysML/20250201/Quantities-and-Units-Domain-Library.kpar",
        "https://www.omg.org/spec/KerML/19700101/a.kpar",
    ] {
        assert!(is_omg_stdlib_iri(accepted), "{accepted}");
    }
    for refused in [
        // Not `https`, not that host, and not the metamodel family: a
        // `sysand.com` IRI names a metamodel, never a library.
        "http://www.omg.org/spec/KerML/20250201/Semantic-Library.kpar",
        "https://example.com/spec/KerML/20250201/Semantic-Library.kpar",
        "https://sysand.com/spec/KerML/20250201/Semantic-Library.kpar",
        // Not a standard library at all: the metamodel IRI itself.
        "https://www.omg.org/spec/KerML/20250201",
        // The date is eight digits, no more and no less.
        "https://www.omg.org/spec/KerML/2025/Semantic-Library.kpar",
        "https://www.omg.org/spec/KerML/202502011/Semantic-Library.kpar",
        // One non-empty stem, ending in `.kpar`, and nothing after it.
        "https://www.omg.org/spec/KerML/20250201/.kpar",
        "https://www.omg.org/spec/KerML/20250201/Semantic-Library.zip",
        "https://www.omg.org/spec/KerML/20250201/nested/Semantic-Library.kpar",
        "https://www.omg.org/spec/KerML/20250201/Semantic-Library.kpar?v=1",
        "https://www.omg.org/spec/KerML/20250201/Semantic-Library.kpar#frag",
    ] {
        assert!(!is_omg_stdlib_iri(refused), "{refused}");
    }
}

/// With no name there is nothing to call the entry, so
/// the publisher is reported as a plain missing key too.
#[test]
fn a_usage_without_a_name_reports_a_missing_key() {
    let report = rejected(
        r#"publisher = "acme"
version = "^1"
"#,
    );
    assert_eq!(
        texts(&report),
        ["missing key `name` in `[[inline-usages]]`"]
    );

    let both = rejected("version = \"^1\"\n");
    assert_eq!(
        texts(&both),
        [
            "missing key `name` in `[[inline-usages]]`",
            "missing key `publisher` in `[[inline-usages]]`",
        ]
    );
}

/// `git` is a reserved kind key that is not declarable, which is what the
/// reader says.
#[test]
fn git_usage_is_not_declarable() {
    let report = rejected(concat!(
        "publisher = \"acme\"\n",
        "name = \"lib\"\n",
        "git = \"https://example.com/lib.git\"\n",
    ));
    assert_eq!(
        texts(&report),
        [
            "usage `acme/lib` declares `git`; git usages are postponed to after v1 and cannot \
             be declared in `model.toml`"
        ]
    );
    assert_eq!(places(&report), [(4, 1)]);

    // The ref keys belong to the same postponed kind, not to the unknown
    // ones.
    let refs = rejected(concat!(
        "publisher = \"acme\"\n",
        "name = \"lib\"\n",
        "version = \"^1\"\n",
        "rev = \"abc123\"\n",
        "tag = \"v1\"\n",
    ));
    assert_eq!(
        texts(&refs),
        [
            "usage `acme/lib` declares `rev`, `tag`; git usages are postponed to after v1 and \
             cannot be declared in `model.toml`"
        ]
    );
}

/// An unknown key inside an `[[inline-usages]]` entry is an error.
#[test]
fn unknown_keys_in_a_usage_are_errors_not_warnings() {
    let report = rejected(concat!(
        "publisher = \"acme\"\n",
        "name = \"lib\"\n",
        "version = \"^1\"\n",
        "colour = \"red\"\n",
        "shape = \"round\"\n",
    ));
    assert_eq!(
        texts(&report),
        [
            "unknown key `colour` in usage `acme/lib`; a usage entry accepts only `publisher`, \
             `name`, `version`, `dir`, `kpar-path`, `kpar-url`, `workspace`",
            "unknown key `shape` in usage `acme/lib`; a usage entry accepts only `publisher`, \
             `name`, `version`, `dir`, `kpar-path`, `kpar-url`, `workspace`",
        ]
    );
    assert_eq!(places(&report), [(5, 1), (6, 1)]);
    assert!(
        report
            .diagnostics()
            .iter()
            .all(|diagnostic| diagnostic.severity == Severity::Error)
    );
}

/// Validation reports every problem it finds in one report.
#[test]
fn a_usage_reports_every_problem_at_once() {
    let report = rejected(
        r#"name = "lib"
version = "^1"
colour = "red"
"#,
    );
    assert_eq!(
        texts(&report),
        [
            "usage `lib` has no `publisher`; only a standard-library usage, whose \
             `kpar-url` is an OMG standard-library IRI, may omit it",
            "unknown key `colour` in usage `lib`; a usage entry accepts only \
             `publisher`, `name`, `version`, `dir`, `kpar-path`, `kpar-url`, `workspace`",
        ]
    );
}

/// The checks run in field order and unknown keys are found
/// alphabetically; the report is put back into the order the file reads.
#[test]
fn diagnostics_come_back_in_document_order() {
    let report = rejected(concat!(
        "zebra = \"last alphabetically, first in the file\"\n",
        "publisher = \"acme\"\n",
        "name = \"lib\"\n",
        "version = \"^1\"\n",
        "apple = \"first alphabetically, last in the file\"\n",
    ));
    assert_eq!(places(&report), [(2, 1), (6, 1)]);
}

// ----------------------------------------------------------------------
// Member entries and opt-in markers.

#[test]
fn a_member_entry_without_a_marker_is_declared() {
    assert_matches!(
        member(
            r#"publisher = "acme"
name = "lib"
dir = "../lib"
"#
        ),
        MemberUsage::Declared(Usage::SourcePath {
            publisher: _,
            name: _,
            dir: _
        })
    );
}

/// An entry that gives only the identity plus a `workspace` marker takes
/// the matching group entry whole. `workspace = true` selects the default
/// group, `workspace = "group-name"` a named one.
#[test]
fn a_workspace_marker_makes_an_entry_an_opt_in() {
    // `at` is asserted on its own elsewhere; the identity and the group
    // are what these two compare.
    assert_matches!(
        member(r#"publisher = "acme"
name = "lib"
workspace = true
"#),
        MemberUsage::Inherited {
            publisher: p,
            name: n,
            from: InheritFrom::DefaultGroup,
            at: _
        } if p == Some(publisher("acme")) && n == name("lib")
    );
    assert_matches!(
        member(r#"publisher = "acme"
name = "lib"
workspace = "legacy"
"#),
        MemberUsage::Inherited {
            publisher: p,
            name: n,
            from: InheritFrom::Group(group),
            at: _
        } if p == Some(publisher("acme")) && n == name("lib") && group == "legacy"
    );
}

/// The opt-in's marker carries its own position, so that "the group has
/// no entry with that publisher and name" can point at the `workspace`
/// key.
#[test]
fn an_opt_in_records_where_its_marker_is() {
    let MemberUsage::Inherited {
        at,
        publisher: _,
        name: _,
        from: _,
    } = member(
        r#"publisher = "acme"
name = "lib"
workspace = true
"#,
    )
    else {
        panic!("an opt-in");
    };
    let position = at.expect("positioned");
    // Line 1 is `[[inline-usages]]`, so the marker is the fourth line.
    assert_eq!((position.line, position.column), (4, 1));
}

/// The group entry is used as-is; the member cannot change any of its
/// fields.
#[test]
fn an_opt_in_may_set_only_its_identity() {
    let report = rejected(concat!(
        "publisher = \"acme\"\n",
        "name = \"lib\"\n",
        "workspace = true\n",
        "version = \"^1\"\n",
    ));
    assert_eq!(
        texts(&report),
        [
            "usage `acme/lib` inherits from the default group, so it may set only `publisher`, \
             `name` and `workspace`"
        ]
    );
    assert_eq!(places(&report), [(5, 1)]);
}

/// There is no "inherit nothing" marker: a key that is not inherited
/// carries its own value.
#[test]
fn workspace_false_is_not_a_marker() {
    let report = rejected(
        r#"publisher = "acme"
name = "lib"
workspace = false
"#,
    );
    assert_eq!(
        texts(&report),
        [
            "`workspace = false` is not allowed; a key that is not inherited carries its own \
             value"
        ]
    );
    assert_eq!(places(&report), [(4, 1)]);
}

#[test]
fn a_marker_naming_an_impossible_group_is_rejected() {
    let report = rejected(
        r#"publisher = "acme"
name = "lib"
workspace = "bad name!"
"#,
    );
    assert_eq!(
        texts(&report),
        [
            "`bad name!` is not a valid workspace group name (a bare TOML key: letters, digits, \
             `-` and `_`)"
        ]
    );
}

/// A workspace group's own entries have nothing above them to inherit
/// from.
#[test]
fn a_group_entry_cannot_carry_a_marker() {
    let text = r#"[[workspace.inline-usages]]
publisher = "acme"
name = "lib"
workspace = true
"#;
    let source = Source::new("model.toml", text);
    let table = source.read().expect("parses");
    let mut report = Diagnostics::new();
    let group = top(&table, &source)
        .table("workspace", &mut report)
        .expect("a table");
    let entries = entries(&group, "inline-usages");
    let report = UsageRaw::from_table(entries[0].raw())
        .validate_declared(&UsageSite {
            array: "workspace.inline-usages",
            index: 0,
            entry: &entries[0],
        })
        .expect_err("rejected");
    assert_eq!(
        texts(&report),
        [
            "usage `acme/lib` sets a `workspace` marker, which only a project's `inline-usages` \
             may do"
        ]
    );
}

// ----------------------------------------------------------------------
// Duplicates.

fn duplicates(text: &str) -> Vec<Diagnostic> {
    let source = Source::new("model.toml", text);
    let table = source.read().expect("the test document parses");
    let tables = entries(&top(&table, &source), "inline-usages");
    let entries: Vec<(UsageSite<'_>, MemberUsage)> = tables
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let site = site(index, entry);
            UsageRaw::from_table(entry.raw())
                .validate_member(&site)
                .ok()
                .map(|usage| (site, usage))
        })
        .collect();
    check_duplicates(&entries)
}

/// Two entries whose identities normalize to the same value are the same
/// project declared twice and are rejected, whether or not the two
/// entries agree on kind or constraint.
#[test]
fn usages_that_normalize_to_the_same_identity_are_duplicates() {
    let found = duplicates(concat!(
        "[[inline-usages]]\n",
        "publisher = \"acme\"\n",
        "name = \"lib\"\n",
        "version = \"^1\"\n",
        "\n",
        "[[inline-usages]]\n",
        "publisher = \"ACME\"\n",
        "name = \"Lib\"\n",
        "dir = \"../lib\"\n",
    ));
    assert_eq!(
        found
            .iter()
            .map(|diagnostic| diagnostic.message.clone())
            .collect::<Vec<_>>(),
        [
            "usages `acme/lib` and `ACME/Lib` name the same project; two entries whose \
             publisher and name normalize to the same value are a duplicate"
        ]
    );
    // The second entry is the one the reader would delete.
    let position = found[0].position.as_ref().expect("positioned");
    assert_eq!((position.line, position.column), (6, 1));
}

/// An entry that failed validation is not in the list, so a duplicate
/// found after it must not be located by its place in that list.
#[test]
fn duplicate_positions_survive_a_rejected_entry() {
    let found = duplicates(concat!(
        "[[inline-usages]]\n",
        "publisher = \"acme\"\n",
        "name = \"lib\"\n",
        "version = \"^1\"\n",
        "\n",
        "[[inline-usages]]\n",
        "name = \"broken\"\n",
        "\n",
        "[[inline-usages]]\n",
        "publisher = \"acme\"\n",
        "name = \"lib\"\n",
        "dir = \"../lib\"\n",
    ));
    let position = found[0].position.as_ref().expect("positioned");
    assert_eq!((position.line, position.column), (9, 1));
}

#[test]
fn distinct_identities_are_not_duplicates() {
    assert_eq!(
        duplicates(concat!(
            "[[inline-usages]]\n",
            "publisher = \"acme\"\n",
            "name = \"lib\"\n",
            "version = \"^1\"\n",
            "\n",
            "[[inline-usages]]\n",
            "publisher = \"acme\"\n",
            "name = \"other\"\n",
            "dir = \"../other\"\n",
        )),
        Vec::new()
    );
    // Every colliding pair is reported, so one edit round fixes the file.
    assert_eq!(
        duplicates(concat!(
            r#"[[inline-usages]]
publisher = "acme"
name = "lib"
version = "^1"
"#,
            r#"[[inline-usages]]
publisher = "acme"
name = "lib"
version = "^2"
"#,
            r#"[[inline-usages]]
publisher = "acme"
name = "lib"
version = "^3"
"#,
        ))
        .len(),
        2
    );
}

// ----------------------------------------------------------------------
// Writing a usage back out.

#[test]
fn every_usage_kind_round_trips_through_its_raw_form() {
    for body in [
        r#"publisher = "acme"
name = "lib"
version = "^1.2"
"#,
        r#"publisher = "acme"
name = "lib"
dir = "../lib"
"#,
        r#"publisher = "acme"
name = "lib"
kpar-path = "../lib.kpar"
"#,
        r#"publisher = "acme"
name = "lib"
kpar-url = "https://example.com/l.kpar"
"#,
    ] {
        let MemberUsage::Declared(usage) = member(body) else {
            panic!("{body:?} declares a usage");
        };
        let raw = UsageRaw::from(usage.clone());
        let text = one(&toml_edit::ser::to_string(&raw).expect("serializes"));
        let again = members(&text)
            .pop()
            .expect("one entry")
            .expect("the written entry validates");
        assert_eq!(
            again,
            MemberUsage::Declared(usage),
            "round trip of {body:?}"
        );
    }
}

#[test]
fn an_opt_in_round_trips_as_a_marker() {
    let usage = member(
        r#"publisher = "acme"
name = "lib"
workspace = "legacy"
"#,
    );
    let raw = UsageRaw::from(usage.clone());
    let written = toml_edit::ser::to_string(&raw).expect("serializes");
    assert_eq!(
        written,
        r#"publisher = "acme"
name = "lib"
workspace = "legacy"
"#
    );
    let again = members(&one(&written))
        .pop()
        .expect("one entry")
        .expect("validates");
    assert_eq!(again, usage);
}

// ----------------------------------------------------------------------
// An entry is read from a plain table, so that no value
// can stop the read of the file it is in.

#[test]
fn a_usage_entry_reads_from_a_table() {
    let raws = read(&one(concat!(
        "publisher = \"acme\"\n",
        "name = \"lib\"\n",
        "version = \"^1\"\n",
        "dir = \"../lib\"\n",
        "kpar-path = \"../lib.kpar\"\n",
        "kpar-url = \"https://example.com/l.kpar\"\n",
        "git = \"https://example.com/l.git\"\n",
        "rev = \"abc\"\n",
        "tag = \"v1\"\n",
        "branch = \"main\"\n",
        "workspace = \"legacy\"\n",
    )));
    let raw = &raws[0];
    assert_eq!(raw.publisher.as_deref(), Some("acme"));
    assert_eq!(raw.name.as_deref(), Some("lib"));
    assert_eq!(raw.version.as_deref(), Some("^1"));
    assert_eq!(raw.dir.as_deref(), Some("../lib"));
    assert_eq!(raw.kpar_path.as_deref(), Some("../lib.kpar"));
    assert_eq!(raw.url.as_deref(), Some("https://example.com/l.kpar"));
    assert_eq!(raw.git.as_deref(), Some("https://example.com/l.git"));
    assert_eq!(raw.rev.as_deref(), Some("abc"));
    assert_eq!(raw.tag.as_deref(), Some("v1"));
    assert_eq!(raw.branch.as_deref(), Some("main"));
    assert_eq!(
        raw.workspace,
        Some(InheritMarker::Group("legacy".to_owned()))
    );
    assert!(raw.wrong_typed.is_empty());
}

/// A key whose value has the wrong type leaves nothing behind to read,
/// so the entry has no shape. Here `dir` is gone, and the entry must not
/// *also* be reported as an index usage that is missing its `version`.
#[test]
fn a_wrong_typed_usage_key_does_not_make_up_a_kind() {
    let report = rejected(
        r#"publisher = "acme"
name = "lib"
dir = 3
"#,
    );
    assert_eq!(
        texts(&report),
        ["`dir` in usage `acme/lib` must be a string, but it is an integer"]
    );
    assert_eq!(places(&report), [(4, 1)]);
}

/// The marker is the one key of an entry that is neither a string nor a
/// table: `workspace = true` and `workspace = "group"` are both it.
#[test]
fn a_wrong_typed_marker_says_what_it_should_be() {
    let report = rejected(
        r#"publisher = "acme"
name = "lib"
workspace = 3
"#,
    );
    assert_eq!(
        texts(&report),
        ["`workspace` in usage `acme/lib` must be a boolean or a string, but it is an integer"]
    );
}

/// A wrong-typed identity key is one problem, not two: it must not also
/// be reported as a key that is missing.
#[test]
fn a_wrong_typed_name_is_not_also_a_missing_name() {
    let report = rejected("publisher = \"acme\"\nname = 3\n");
    assert_eq!(
        texts(&report),
        ["`name` in usage `acme/<none>` must be a string, but it is an integer"]
    );
}

/// `url` is not an alias of `kpar-url`: a usage that writes it gets an
/// unknown-key error listing the keys that do exist.
#[test]
fn a_url_key_is_unknown() {
    let report = rejected(
        r#"publisher = "acme"
name = "lib"
url = "https://example.com/lib.kpar"
"#,
    );
    assert!(
        texts(&report).iter().any(|text| {
            text.starts_with("unknown key `url` in usage `acme/lib`")
                && text.contains("`kpar-path`, `kpar-url`, `workspace`")
        }),
        "unexpected report: {report:?}"
    );
}

// ------------------- the standard-library opt-in

/// A standard-library group entry carries no publisher; an opt-in to such
/// an entry likewise gives only `name` and the marker.
#[test]
fn a_publisher_less_opt_in_is_accepted() {
    let member = member("name = \"Kernel Semantic Library\"\nworkspace = true\n");
    let MemberUsage::Inherited {
        publisher,
        name,
        from: _,
        at: _,
    } = &member
    else {
        panic!("expected an opt-in, got `{member:?}`")
    };
    assert!(publisher.is_none(), "{member:?}");
    assert_eq!(name.as_str(), "Kernel Semantic Library");
    // The same `(omg, <name>)` a declared standard-library usage has, so
    // the two collide in one array.
    assert_eq!(member.identity().publisher, "omg");
    assert_eq!(member.identity().name, "kernel-semantic-library");
}

/// "gives only `name` and the marker" is *fewer* keys, not more: an
/// opt-in still takes no kind key of its own.
#[test]
fn a_publisher_less_opt_in_is_still_bare() {
    let report = rejected(
        r#"name = "Kernel Semantic Library"
workspace = true
kpar-url = "https://www.omg.org/spec/KerML/20250201/Semantic-Library.kpar"
"#,
    );
    assert_eq!(
        texts(&report),
        [
            "usage `Kernel Semantic Library` inherits from the default group, so it \
          may set only `publisher`, `name` and `workspace`"
        ]
    );
}

/// An inherited path, relative to the workspace root, rewritten relative
/// to the member, still in the form a `dir` takes.
#[test]
fn an_inherited_path_is_rebased_onto_the_member() {
    use crate::paths::DirectoryPath;
    use typed_path::Utf8UnixPath;

    for (path, member, rebased) in [
        ("dep", "app", "../dep"),
        ("dep", "apps/core", "../../dep"),
        ("libs/dep", "libs/core", "../dep"),
        ("libs/a/dep", "libs/b", "../a/dep"),
        ("apps", "apps/core", ".."),
        ("apps/core/vendor/dep", "apps/core", "vendor/dep"),
        ("../outside", "apps/core", "../../../outside"),
        ("vendor/dep.kpar", "app", "../vendor/dep.kpar"),
    ] {
        assert_eq!(
            super::rebase(
                &DirectoryPath::parse(path).unwrap(),
                Utf8UnixPath::new(member)
            )
            .as_ref()
            .map(crate::paths::CheckedUnixPath::as_str),
            Some(rebased),
            "`{path}` from `{member}`"
        );
    }
    assert_eq!(
        super::rebase(
            &DirectoryPath::parse("apps/core").unwrap(),
            Utf8UnixPath::new("apps/core")
        ),
        None,
        "the member itself"
    );
}
