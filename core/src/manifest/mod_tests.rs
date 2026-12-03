// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

use crate::manifest::diagnostics::{Diagnostic, Diagnostics, Severity, Validated};
use crate::manifest::workspace_config::ResolveAsMember as _;
use crate::manifest::{ModelToml, ModelTomlKind};

const FILE: &str = "model.toml";

fn parse(text: &str) -> Result<Validated<ModelToml>, Diagnostics> {
    ModelToml::parse(FILE, text)
}

fn accepted(text: &str) -> Validated<ModelToml> {
    parse(text).expect("the manifest parses")
}

fn rejected(text: &str) -> Diagnostics {
    parse(text).expect_err("the manifest is rejected")
}

fn messages(diagnostics: &[Diagnostic]) -> Vec<&str> {
    diagnostics
        .iter()
        .map(|diagnostic| diagnostic.message.as_str())
        .collect()
}

fn texts(report: &Diagnostics) -> Vec<&str> {
    messages(report.diagnostics())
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

/// The smallest file that defines a project.
const PROJECT: &str = r#"manifest-version = "1.0"

[project]
publisher = "acme"
name = "widgets"
version = "1.2.3"
sources = []
"#;

/// The smallest file that defines a workspace.
const WORKSPACE: &str = r#"manifest-version = "1.0"

[workspace]
members = ["projects/a"]
"#;

/// `PROJECT` without its `manifest-version` line, for the tests that
/// supply their own.
fn project_body() -> &'static str {
    PROJECT.split_once('\n').expect("a first line").1
}

// ----------------------------------------------------------------------
// Manifest version

/// The key is mandatory.
#[test]
fn a_manifest_version_is_required() {
    let report = rejected(
        r#"[project]
publisher = "acme"
name = "widgets"
version = "1.0.0"
sources = []
"#,
    );
    assert_eq!(
        texts(&report)[0],
        "`model.toml` has no usable `manifest-version`; every `model.toml` starts with \
         `manifest-version = \"1.0\"`"
    );
    // A problem with the file as a whole has no key to point at, so it
    // points at the start of the file and therefore sorts first.
    assert_eq!(places(&report)[0], (1, 1));
}

/// An absent version means no other schema is in play, so the rest of
/// the file is judged as usual and one read names every problem.
#[test]
fn a_missing_version_does_not_stop_the_read() {
    let report = rejected("[project]\nsources = []\n");
    assert_eq!(texts(&report).len(), 4, "unexpected report: {report:?}");
    assert!(texts(&report)[0].contains("has no usable `manifest-version`"));
    assert!(
        texts(&report)[1..]
            .iter()
            .all(|text| text.starts_with("missing key")),
        "unexpected report: {report:?}"
    );
}

/// The message text is fixed.
#[test]
fn a_newer_manifest_version_is_refused() {
    let report = rejected(&format!("manifest-version = \"2.0\"\n{}", project_body()));
    assert_eq!(
        texts(&report),
        [
            "`model.toml` is written for manifest-version 2.0; this Sysand supports up to \
             1.0; update Sysand"
        ]
    );
}

/// Additions to the common schema bump the minor version, and are refused
/// by an older reader like any other version it does not know.
#[test]
fn an_unknown_minor_is_refused() {
    let report = rejected(&format!("manifest-version = \"1.1\"\n{}", project_body()));
    assert_eq!(
        texts(&report),
        [
            "`model.toml` is written for manifest-version 1.1; this Sysand supports up to \
             1.0; update Sysand"
        ]
    );
}

/// `manifest-version` is read before anything else: a file written for a
/// newer version may use keys that mean something else here, and is refused
/// with the right message rather than with a schema error.
#[test]
fn a_newer_version_stops_the_read() {
    let report = rejected("manifest-version = \"2.0\"\n\n[project]\nsources = []\n");
    assert_eq!(texts(&report).len(), 1, "unexpected report: {report:?}");
}

#[test]
fn the_supported_version_is_accepted() {
    accepted(PROJECT)
        .value
        .into_project("model.toml")
        .expect("a project");
}

/// Only absent and too new are failures, so a version below this one is
/// read as this one. Pinned so that changing it is deliberate.
#[test]
fn a_version_below_the_supported_one_is_accepted() {
    for version in ["1.0", "0.9", "0.0"] {
        let text = format!("manifest-version = \"{version}\"\n{}", project_body());
        assert!(parse(&text).is_ok(), "{version}");
    }
}

/// One text for absent, not a string and not a `major.minor` version, with
/// the value as the file spells it.
#[test]
fn a_manifest_version_that_is_not_a_string_is_refused() {
    // The comment moves the key off the first line: an absent version
    // is reported at the start of the file, a written one at its key,
    // and a fixture starting with the key cannot tell the two apart.
    let report = rejected(&format!(
        "# a file\nmanifest-version = 1\n{}",
        project_body()
    ));
    assert_eq!(
        texts(&report),
        [
            "`model.toml` has no usable `manifest-version` (`1`); every `model.toml` starts \
             with `manifest-version = \"1.0\"`"
        ]
    );
    assert_eq!(places(&report), [(2, 1)]);
}

#[test]
fn a_manifest_version_that_is_not_major_dot_minor_is_refused() {
    for version in ["1", "1.0.0", "1.x", "01.0", "+1.0", "one"] {
        let report = rejected(&format!(
            "manifest-version = \"{version}\"\n{}",
            project_body()
        ));
        assert_eq!(
            texts(&report),
            [format!(
                r#"`model.toml` has no usable `manifest-version` (`"{version}"`); every `model.toml` starts with `manifest-version = "1.0"`"#
            )],
            "{version}"
        );
    }
}

/// `manifest-version` is not a `[project]` key at all: every file carries
/// its own.
#[test]
fn a_manifest_version_cannot_be_inherited() {
    let report = rejected(&format!(
        "manifest-version.workspace = true\n{}",
        project_body()
    ));
    assert_eq!(
        texts(&report),
        [
            "`manifest-version` in the top level cannot be inherited from the workspace;\n\
             every file carries its own"
        ]
    );
}

/// Like every `model.toml`, a workspace config starts with
/// `manifest-version`.
#[test]
fn a_workspace_config_carries_a_version_too() {
    let report = rejected("[workspace]\nmembers = []\n");
    assert!(
        texts(&report)[0].contains("has no usable `manifest-version`"),
        "unexpected report: {report:?}"
    );
}

// ----------------------------------------------------------------------
// Which table the file defines

#[test]
fn a_project_file_reads_as_a_project() {
    let read = accepted(PROJECT).into_parts().0;
    assert_eq!(
        read.into_project("model.toml")
            .expect("a project")
            .project
            .name
            .as_str(),
        "widgets"
    );
}

#[test]
fn a_workspace_file_reads_as_a_workspace() {
    let read = accepted(WORKSPACE).into_parts().0;
    assert_eq!(
        read.into_workspace("model.toml")
            .expect("a workspace")
            .members
            .len(),
        1
    );
}

/// A file that defines both tables is an error.
#[test]
fn both_tables_in_one_file_are_refused() {
    let report = rejected(&format!("{PROJECT}\n[workspace]\nmembers = []\n"));
    assert_eq!(
        texts(&report),
        ["`model.toml` defines both `[project]` and `[workspace]`;\n\
             a workspace root must not contain a project"]
    );
}

/// A `model.toml` with neither table is an error.
#[test]
fn neither_table_is_refused() {
    let report = rejected(
        r#"manifest-version = "1.0"
[projct]
name = "typo"
"#,
    );
    assert_eq!(
        texts(&report)[0],
        "`model.toml` defines neither `[project]` nor `[workspace]`;\n\
         a `model.toml` defines one or the other"
    );
    assert_eq!(places(&report)[0], (1, 1));
}

/// Which table a file defines is decided on whether the key is written,
/// not on whether it reads as a table: `project = 3` writes `project`.
#[test]
fn a_scalar_project_key_still_defines_a_project() {
    let report = rejected("manifest-version = \"1.0\"\nproject = 3\n");
    assert_eq!(
        texts(&report),
        ["`project` in the top level must be a table, but it is an integer"]
    );
}

/// What that costs: a stray scalar `project` beside a real `[workspace]`
/// is refused as the exclusivity error, and its type is never mentioned.
#[test]
fn a_scalar_project_key_beside_a_workspace_is_the_exclusivity_error() {
    let report = rejected("manifest-version = \"1.0\"\nproject = 3\n\n[workspace]\nmembers = []\n");
    assert_eq!(texts(&report).len(), 1, "unexpected report: {report:?}");
    assert!(texts(&report)[0].contains("defines both"));
}

#[test]
fn a_workspace_that_is_not_a_table_is_one_diagnostic() {
    let report = rejected("manifest-version = \"1.0\"\nworkspace = 3\n");
    assert_eq!(
        texts(&report),
        ["`workspace` in the top level must be a table, but it is an integer"]
    );
}

#[test]
fn a_workspace_config_has_no_top_level_inline_usages() {
    let report = rejected(&format!(
        r#"{WORKSPACE}
[[inline-usages]]
publisher = "acme"
name = "lib"
version = "^1"
"#
    ));
    assert_eq!(
        texts(&report),
        [
            "a workspace config has no top-level `inline-usages`; declare common usages \
             under `[workspace]`"
        ]
    );
    // Unlike the file-level diagnostics, this one has a key to point at.
    assert_eq!(places(&report), [(6, 3)]);
}

/// An explicit empty `inline-usages = []` at the top level of a workspace
/// config is refused too: the key being there is the error.
#[test]
fn an_empty_inline_usages_array_is_refused_too() {
    let report =
        rejected("manifest-version = \"1.0\"\ninline-usages = []\n\n[workspace]\nmembers = []\n");
    assert_eq!(texts(&report).len(), 1, "unexpected report: {report:?}");
    assert!(texts(&report)[0].contains("no top-level `inline-usages`"));
}

/// An unknown key is a warning, in both kinds of file. The unsupported
/// metamodel suffix does not apply here: the metamodel is a `[project]`
/// key, and the top level of a file has none.
#[test]
fn an_unknown_top_level_key_is_a_warning() {
    let validated = accepted(&format!(
        r#"manifest-version = "1.0"
colour = "red"
{}metamodel = "https://www.omg.org/spec/SysML/20250201"
"#,
        project_body()
    ));
    assert_eq!(
        messages(&validated.warnings)[0],
        "unknown top-level key `colour`"
    );
    assert!(
        validated
            .warnings
            .iter()
            .all(|warning| warning.severity == Severity::Warning)
    );

    let validated = accepted(
        r#"manifest-version = "1.0"
colour = "red"

[workspace]
members = []
"#,
    );
    assert_eq!(
        messages(&validated.warnings),
        ["unknown top-level key `colour`"]
    );
}

/// The exclusivity check runs before either table is read, so a file
/// with both is refused once.
#[test]
fn both_tables_are_refused_before_either_is_read() {
    let report = rejected(
        "manifest-version = \"1.0\"\n\n[project]\nversion = 3\n\n[workspace]\nmembers = 3\n",
    );
    assert_eq!(texts(&report).len(), 1, "unexpected report: {report:?}");
}

// ----------------------------------------------------------------------
// Composition

/// The golden report: errors and warnings in one list, in the order the
/// file reads, each positioned. It pins the composition.
#[test]
fn a_report_covers_both_levels_of_the_file() {
    const TEXT: &str = r#"manifest-version = "1.0"
colour = "red"

[project]
publisher = "acme"
name = "widgets"
version = 3
shape = "round"
sources = []

[[inline-usages]]
publisher = "acme"
name = "lib"
"#;
    let report = rejected(TEXT);
    assert_eq!(
        report.in_file(FILE).to_string(),
        "model.toml:2:1: unknown top-level key `colour`\n\
         model.toml:7:1: `version` in `[project]` must be a string, but it is an integer\n\
         model.toml:8:1: unknown key `shape` in `[project]`\n\
         model.toml:11:1: usage `acme/lib` names no `dir`, `kpar-path` or `kpar-url`, so it is an \
         index usage; an index usage requires a `version` constraint"
    );
}

/// A file that is not TOML at all is the one failure that precedes every
/// rule of the manifest.
#[test]
fn a_syntax_error_is_still_one_diagnostic() {
    let report = rejected("manifest-version =\n");
    assert_eq!(texts(&report).len(), 1);
    assert!(
        texts(&report)[0].starts_with("`model.toml` is not valid TOML"),
        "unexpected report: {report:?}"
    );
}

/// A caller that opened a file expecting one of the two says so once,
/// here.
#[test]
fn the_wrong_variant_says_so() {
    let workspace = accepted(WORKSPACE).into_parts().0;
    assert_eq!(
        workspace
            .into_project(FILE)
            .expect_err("a workspace")
            .message,
        "`model.toml` defines a workspace, not a project"
    );
    let project = accepted(PROJECT).into_parts().0;
    assert_eq!(
        project.into_workspace(FILE).expect_err("a project").message,
        "`model.toml` defines a project, not a workspace"
    );
}

/// The upward walk to a workspace classifies every ancestor by the
/// table it names, and must not be stopped by an unrelated file's
/// problems.
#[test]
fn the_kind_is_answered_without_validating() {
    let parsed = ModelToml::parse_with_kind(FILE, "[workspace]\nmembers = 3\n");
    assert_eq!(parsed.kind, ModelTomlKind::Workspace);
    parsed.manifest.expect_err("invalid");
    assert_eq!(
        ModelToml::parse_with_kind(FILE, "[project]\n").kind,
        ModelTomlKind::Project
    );
    assert_eq!(
        ModelToml::parse_with_kind(FILE, "x =\n").kind,
        ModelTomlKind::NotToml
    );
    assert_eq!(
        ModelToml::parse_with_kind(FILE, "[project]\n[workspace]\n").kind,
        ModelTomlKind::Workspace
    );
}

#[test]
fn a_file_with_neither_table_is_neither() {
    assert_eq!(
        ModelToml::parse_with_kind(FILE, "manifest-version = \"1.0\"\n").kind,
        ModelTomlKind::Neither
    );
}

// ----------------------------------------------------------------------
// Example manifests
//
// Most are fragments, completed with the smallest frame that makes one:
// a project fragment gets `manifest-version` and the three required
// `[project]` keys, a workspace fragment gets `manifest-version` alone
// (a `[project]` would make a file with both tables).

/// The frame a project fragment is completed with.
fn as_project_file(fragment: &str) -> String {
    format!(
        r#"manifest-version = "1.0"

[project]
publisher = "acme"
name = "widgets"
version = "1.0.0"
sources = []

{fragment}"#
    )
}

/// The frame a workspace fragment is completed with.
fn as_workspace_file(fragment: &str) -> String {
    format!("manifest-version = \"1.0\"\n\n{fragment}")
}

/// Examples about the manifest version and the standard library.
#[test]
fn every_example_in_model_toml_parses() {
    // design: model-toml.md #1
    // The manifest version.
    accepted(
        r#"manifest-version = "1.0"

[project]
publisher = "acme"
name = "widgets"
version = "1.0.0"
"#,
    );

    // design: model-toml.md #2
    // A publisher-less `kpar-url` naming an OMG IRI, the only form a
    // standard-library usage takes.
    accepted(&as_project_file(
        r#"[[inline-usages]]
name = "Kernel Semantic Library"
kpar-url = "https://www.omg.org/spec/KerML/20250201/Semantic-Library.kpar"
"#,
    ));

    // design: model-toml.md #3
    // The `[project]` of one of the standard library's projects, which
    // inherits its metamodel from a group.
    accepted(
        r#"manifest-version = "1.0"

[project]
publisher = "OMG"
name = "Kernel Semantic Library"
version = "1.0.0"
stdlib = "Semantic-Library"
metamodel.workspace = "kerml"
sources = ["Base.kerml", "Links.kerml", "Occurrences.kerml", "Objects.kerml"]
"#,
    );
}

/// Syside examples. Unlike the other example tests this one resolves what
/// it parses: the first must resolve with no warning, the second against
/// a group, the third with exactly the foreign-key warning.
#[test]
fn every_example_in_syside_metamodel_md_parses_and_resolves() {
    // design: syside-metamodel.md #1
    // A Syside project naming one of its sources as its root.
    let project = accepted(
        r#"manifest-version = "1.0"

[project]
publisher = "acme"
name = "widgets"
version = "1.0.0"
metamodel = "https://www.sysand.com/spec/SysML/20250201"
root = "Widgets.sysml"
"#,
    );
    assert!(
        project.warnings.is_empty(),
        "{:?}",
        messages(&project.warnings)
    );
    let resolved = project
        .value
        .into_project("model.toml")
        .expect("a project")
        .resolve()
        .expect("a well-formed Syside project resolves");
    assert!(
        resolved.warnings.is_empty(),
        "{:?}",
        messages(&resolved.warnings)
    );
    assert_eq!(
        resolved.value.root().map(|root| root.as_str()),
        Some("Widgets.sysml")
    );

    // design: syside-metamodel.md #2
    // A member inheriting a Syside metamodel from a group, with its own
    // `root`. The group supplies the three inherited keys.
    let group = accepted(&as_workspace_file(
        r#"[workspace]
members = ["ports"]

[workspace.group.syside]
publisher = "acme"
version = "1.0.0"
metamodel = "https://www.sysand.com/spec/SysML/20250201"
"#,
    ))
    .value
    .into_workspace("model.toml")
    .expect("a workspace");
    let member = accepted(
        r#"manifest-version = "1.0"

[project]
name = "ports"
publisher.workspace = "syside"
version.workspace = "syside"
metamodel.workspace = "syside"
root = "Ports.sysml"
"#,
    )
    .value
    .into_project("model.toml")
    .expect("a project")
    .resolve_as_member(&group)
    .expect("the member resolves against its group");
    assert!(
        member.warnings.is_empty(),
        "{:?}",
        messages(&member.warnings)
    );
    assert_eq!(
        member.value.root().map(|root| root.as_str()),
        Some("Ports.sysml")
    );

    // design: syside-metamodel.md #3
    // An OMG project carrying `root` is valid with one warning, and no
    // `root`.
    let legacy = accepted(
        r#"manifest-version = "1.0"

[project]
publisher = "acme"
name = "legacy"
version = "1.0.0"
sources = ["Legacy.sysml"]
metamodel = "https://www.omg.org/spec/SysML/20250201"
root = "Legacy.sysml"
"#,
    )
    .value
    .into_project("model.toml")
    .expect("a project")
    .resolve()
    .expect("an OMG project with `root` resolves");
    assert_eq!(
        messages(&legacy.warnings),
        ["`root` in `[project]` is only supported by the Syside metamodel and is ignored here"]
    );
    assert!(legacy.value.root().is_none());
}

/// An index usage published by `OMG` is an *ordinary* usage, not a
/// standard-library one. It parses, and nothing about it is special.
#[test]
fn an_index_usage_published_by_omg_is_an_ordinary_usage() {
    accepted(&as_project_file(
        r#"[[inline-usages]]
publisher = "OMG"
name = "Kernel Semantic Library"
version = "^1.0.0"
"#,
    ));
    accepted(&as_workspace_file(
        r#"[workspace.group.kerml]
metamodel = "https://www.omg.org/spec/KerML/20250201"

[[workspace.group.kerml.inline-usages]]
publisher = "OMG"
name = "Kernel Semantic Library"
version = "^1.0.0"
"#,
    ));
}

/// Examples about members and common usages.
#[test]
fn every_example_in_workspaces_md_parses() {
    // design: workspaces.md #1
    // A whole workspace file.
    let read = accepted(
        r#"manifest-version = "1.0"

[workspace]
members = ["folder1", "folder2/subfolder1"]
exclude = ["vendor"]
"#,
    )
    .into_parts()
    .0;
    let workspace = read.into_workspace("model.toml").expect("a workspace");
    assert_eq!(workspace.members.len(), 2);
    assert_eq!(workspace.exclude.len(), 1);

    // design: workspaces.md #2
    // A member opting in to two group entries and declaring one of its own.
    accepted(&as_project_file(
        r#"[[inline-usages]]
publisher = "acme"
name = "foo"
workspace = true

[[inline-usages]]
publisher = "acme"
name = "bar"
workspace = "legacy"

[[inline-usages]]
publisher = "acme"
name = "own"
dir = "../own"
"#,
    ));

    // design: workspaces.md #3
    // One group per language, each carrying the `metamodel` of that
    // language's release and its standard-library usage as a
    // publisher-less `kpar-url`.
    let read = accepted(&as_workspace_file(
        r#"[workspace.group.kerml]
metamodel = "https://www.omg.org/spec/KerML/20250201"

[[workspace.group.kerml.inline-usages]]
name = "Kernel Semantic Library"
kpar-url = "https://www.omg.org/spec/KerML/20250201/Semantic-Library.kpar"

[workspace.group.sysml]
metamodel = "https://www.omg.org/spec/SysML/20250201"

[[workspace.group.sysml.inline-usages]]
name = "SysML Systems Library"
kpar-url = "https://www.omg.org/spec/SysML/20250201/Systems-Library.kpar"
"#,
    ))
    .into_parts()
    .0;
    let workspace = read.into_workspace("model.toml").expect("a workspace");
    assert_eq!(workspace.groups.len(), 2);
    assert_eq!(workspace.groups["kerml"].inline_usages.len(), 1);
    assert!(
        workspace.groups["kerml"].inline_usages[0]
            .publisher()
            .is_none(),
        "{:?}",
        workspace.groups["kerml"].inline_usages[0]
    );

    accepted(&as_project_file(
        r#"[[inline-usages]]
name = "Kernel Semantic Library"
workspace = "kerml"
"#,
    ));
}

/// A block illustrating that inheritance cannot overlap, which is not a
/// manifest: every line but the first is marked `# invalid`.
///
/// The first two lines are valid TOML and exactly the overlap Sysand
/// refuses. The block as a whole is not valid TOML
/// (`urls.website.workspace` is assigned twice).
#[test]
fn the_overlap_counter_example_is_refused() {
    // design: workspaces.md #4
    // The block's first two lines.
    let report = rejected(&as_project_file(
        "urls.workspace = true\nurls.website.workspace = true # invalid\n",
    ));
    assert_eq!(
        texts(&report),
        [
            "inheritance cannot overlap: `urls` in `[project]` carries a `workspace` marker \
             and also sets `website`;\n\
             a key is either inherited or written out in full"
        ]
    );

    // design: workspaces.md #4
    // The whole block.
    let report = rejected(&as_project_file(
        r#"urls.workspace = true
urls.website.workspace = true # invalid
urls.website.workspace = "some-group" # invalid
urls.website = "https://example.com" # invalid
"#,
    ));
    assert!(
        texts(&report)[0].starts_with("`model.toml` is not valid TOML"),
        "unexpected report: {report:?}"
    );
}

/// A document in memory reads as its text does; without text, its
/// diagnostics carry no position.
#[test]
fn a_document_in_memory_reads_as_its_text_does() {
    let document: toml_edit::DocumentMut = PROJECT.parse().expect("valid TOML");
    ModelToml::parse_document(FILE, document.as_table()).expect("the document reads");

    let broken = PROJECT.replace("name = \"widgets\"", "name = 3");
    let from_text = rejected(&broken);
    let document: toml_edit::DocumentMut = broken.parse().expect("valid TOML");
    let from_document =
        ModelToml::parse_document(FILE, document.as_table()).expect_err("the document is rejected");

    assert_eq!(texts(&from_document), texts(&from_text));
    assert!(
        from_text
            .diagnostics()
            .iter()
            .all(|diagnostic| diagnostic.position.is_some())
    );
    assert!(
        from_document
            .diagnostics()
            .iter()
            .all(|diagnostic| diagnostic.position.is_none())
    );
}
