// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

use crate::project::snapshot_testing::{PutManifest as _, toml_snapshot};
use std::assert_matches;

use typed_path::Utf8UnixPathBuf;

use super::{IncludeError, IncludeFiles, include_json, include_toml};
use crate::commands::edit_testing::edit_in_memory;
use crate::commands::exclude::{ExcludeError, exclude_in_memory as do_exclude};
use crate::manifest::edit::EditError;
use crate::project::memory::InMemoryError;
use crate::project::memory::InMemoryProject;
use crate::symbols::Language;

fn do_include(
    project: &mut InMemoryProject,
    paths: impl Iterator<Item = Utf8UnixPathBuf>,
    compute_checksum: bool,
    index_symbols: bool,
    force_format: Option<Language>,
) -> Result<(), IncludeError<InMemoryError>> {
    let include = IncludeFiles {
        paths: paths.collect(),
        compute_checksum,
        index_symbols,
        force_format,
    };
    if project.model_toml.is_some() {
        return edit_in_memory(
            project,
            |edit| {
                let project = edit.project();
                include_toml(edit.document_mut(), project, include)
            },
            |_| unreachable!("a `model.toml` project"),
        );
    }
    let reader = project.clone();
    edit_in_memory(
        project,
        |_| unreachable!("a json project"),
        |definition| include_json(&reader, definition, include),
    )
}

const MANIFEST: &str = r#"manifest-version = "1.0"

[project]
publisher = "acme"
name = "widgets"
version = "1.0.0"
# the files this project is made of
sources = [
    "Base.kerml",
]
metamodel = "https://www.omg.org/spec/SysML/20250201"
"#;

/// A `model.toml` project holding `Base.kerml` and one more file, so a
/// `sources` entry can name something that is really there.
fn toml_project() -> InMemoryProject {
    let mut project = InMemoryProject::default();
    project
        .put_manifest_document(&MANIFEST.parse().expect("a manifest"), false)
        .expect("stores a manifest");
    project
        .files
        .insert("Base.kerml".into(), "package Base;\n".to_owned());
    project
        .files
        .insert("Parts.sysml".into(), "package Parts;\n".to_owned());
    project
}

fn sources_of(project: &InMemoryProject) -> String {
    let text = project.model_toml_text().expect("a manifest");
    let start = text.find("sources = ").expect("a sources array");
    let end = start + text[start..].find(']').expect("a closing bracket") + 1;
    text[start..end].to_owned()
}

fn include(project: &mut InMemoryProject, path: &str) -> Result<(), IncludeError<InMemoryError>> {
    do_include(
        project,
        [Utf8UnixPathBuf::from(path)].into_iter(),
        false,
        true,
        None,
    )
}

#[test]
fn including_a_source_appends_it_to_the_manifest() {
    let mut project = toml_project();
    include(&mut project, "Parts.sysml").expect("a new source");

    assert_eq!(
        sources_of(&project),
        r#"sources = [
    "Base.kerml",
    "Parts.sysml",
]"#
    );
}

#[test]
fn including_keeps_the_comments_in_the_manifest() {
    let mut project = toml_project();
    include(&mut project, "Parts.sysml").expect("a new source");

    assert!(
        project
            .model_toml_text()
            .expect("a manifest")
            .contains("# the files this project is made of")
    );
}

#[test]
fn including_writes_no_metadata() {
    // Neither symbols nor checksums are recorded: both are computed at
    // build.
    let mut project = toml_project();
    include(&mut project, "Parts.sysml").expect("a new source");

    assert!(project.info.is_none());
    assert!(project.meta.is_none());
}

#[test]
fn including_a_duplicate_is_refused() {
    let mut project = toml_project();

    // Normalized, so `./Base.kerml` is the entry that is already there.
    let error = include(&mut project, "./Base.kerml").expect_err("a duplicate");
    assert_matches!(error, IncludeError::Edit(_));
}

#[test]
fn including_a_path_that_is_not_a_model_file_is_refused() {
    let mut project = toml_project();

    let error = include(&mut project, "README.md").expect_err("not a model file");
    assert!(error.to_string().contains("README.md"));
}

#[test]
fn compute_checksum_is_refused_on_a_toml_project() {
    let mut project = toml_project();

    let error = do_include(
        &mut project,
        [Utf8UnixPathBuf::from("Parts.sysml")].into_iter(),
        true,
        true,
        None,
    )
    .expect_err("a computed field");

    assert_matches!(error, IncludeError::ComputedField("checksum"));
    assert!(
        error
            .to_string()
            .contains("is computed when the KPAR is built")
    );
}

#[test]
fn no_index_symbols_is_refused_on_a_toml_project() {
    let mut project = toml_project();

    let error = do_include(
        &mut project,
        [Utf8UnixPathBuf::from("Parts.sysml")].into_iter(),
        false,
        false,
        None,
    )
    .expect_err("a computed field");

    assert_matches!(error, IncludeError::ComputedField("index"));
}

#[test]
fn force_format_is_refused_on_a_toml_project() {
    let mut project = toml_project();

    let error = do_include(
        &mut project,
        [Utf8UnixPathBuf::from("Parts.sysml")].into_iter(),
        false,
        true,
        Some(Language::SysML),
    )
    .expect_err("nothing to extract");

    assert_matches!(error, IncludeError::ForceFormat);
}

#[test]
fn excluding_a_source_removes_it_from_the_manifest() {
    let mut project = toml_project();
    include(&mut project, "Parts.sysml").expect("a new source");

    do_exclude(&mut project, ["Base.kerml"].into_iter()).expect("a listed source");

    assert_eq!(sources_of(&project), "sources = [\n    \"Parts.sysml\",\n]");
}

#[test]
fn excluding_keeps_the_comment_on_a_neighbouring_entry() {
    let commented = r#"manifest-version = "1.0"

[project]
publisher = "acme"
name = "widgets"
version = "1.0.0"
sources = [
    "Base.kerml",  # the base
    "Parts.sysml",
]
metamodel = "https://www.omg.org/spec/SysML/20250201"
"#;
    let mut project = InMemoryProject::default();
    project
        .put_manifest_document(&commented.parse().expect("a manifest"), false)
        .expect("stores a manifest");
    project
        .files
        .insert("Base.kerml".into(), "package Base;\n".to_owned());

    do_exclude(&mut project, ["Parts.sysml"].into_iter()).expect("a listed source");

    // A TOML comment binds forward, so `# the base` is stored at the
    // front of `Parts.sysml`'s prefix even though it is written on
    // Base's line. Removing Parts must not take it.
    assert_eq!(
        sources_of(&project),
        "sources = [\n    \"Base.kerml\",  # the base\n]"
    );
}

#[test]
fn excluding_a_path_that_is_not_listed_is_refused() {
    let mut project = toml_project();

    let error = do_exclude(&mut project, ["Parts.sysml"].into_iter()).expect_err("not listed");
    assert_matches!(error, ExcludeError::Edit(EditError::SourceNotListed(_)));
}

#[test]
fn a_json_project_hashes_and_indexes() {
    let mut project = InMemoryProject::default();
    project
        .put_info(
            &crate::model::InterchangeProjectInfoRaw {
                name: "widgets".to_owned(),
                publisher: Some("acme".to_owned()),
                description: None,
                version: "1.0.0".to_owned(),
                license: None,
                maintainer: vec![],
                topic: vec![],
                usage: vec![],
                website: None,
            },
            false,
        )
        .expect("a json project");
    project
        .put_meta(
            &crate::model::InterchangeProjectMetadataRaw::minimal(
                "1970-01-01T00:00:00Z".to_owned(),
            ),
            false,
        )
        .expect("a json project");
    project
        .files
        .insert("Parts.sysml".into(), "package Parts;\n".to_owned());

    do_include(
        &mut project,
        [Utf8UnixPathBuf::from("Parts.sysml")].into_iter(),
        true,
        true,
        None,
    )
    .expect("a json project hashes and indexes");

    let meta = project.meta.as_ref().expect("metadata");
    assert!(
        meta.index
            .as_ref()
            .is_some_and(|index| index.contains_key("Parts"))
    );
    assert!(
        meta.checksum
            .as_ref()
            .expect("checksums")
            .contains_key("Parts.sysml")
    );
}

/// Before the manifest is touched, `include`
/// refuses a file the project's metamodel does not admit.
#[test]
fn including_a_language_the_metamodel_does_not_admit_is_refused() {
    let mut project = InMemoryProject {
        model_toml: Some(toml_snapshot(
            &MANIFEST
                .replace(
                    "https://www.omg.org/spec/SysML/20250201",
                    "https://www.omg.org/spec/KerML/20250201",
                )
                .parse()
                .expect("a manifest"),
        )),
        ..Default::default()
    };
    let error = do_include(
        &mut project,
        [Utf8UnixPathBuf::from("Parts.sysml")].into_iter(),
        false,
        true,
        None,
    )
    .expect_err("a SysML file in a KerML project");
    assert_matches!(&error, IncludeError::NotAdmitted(message) if message.contains("does not admit"), "unexpected error: {error}");
    assert!(
        !project
            .model_toml_text()
            .expect("a manifest")
            .contains("Parts.sysml"),
        "nothing was written"
    );
}

/// A Syside `model.toml` names `root` and lists no `sources`, so there is
/// nothing to include into, whatever the flags.
#[test]
fn include_is_refused_on_a_syside_toml_project() {
    let mut toml = InMemoryProject::default();
    toml.put_manifest_document(
        &MANIFEST
            .replace(
                "https://www.omg.org/spec/SysML/20250201",
                "https://www.sysand.com/spec/SysML/20250201",
            )
            .replace(
                "sources = [\n    \"Base.kerml\",\n]\n",
                "root = \"Base.kerml\"\n",
            )
            .parse()
            .expect("a manifest"),
        false,
    )
    .expect("stores a manifest");
    toml.files
        .insert("Parts.sysml".into(), "package Parts;\n".to_owned());
    let before = toml.model_toml_text();
    for index_symbols in [true, false] {
        let error = do_include(
            &mut toml,
            [Utf8UnixPathBuf::from("Parts.sysml")].into_iter(),
            false,
            index_symbols,
            None,
        )
        .expect_err("refused on the toml form");
        assert_matches!(error, IncludeError::RootOnly);
        assert_eq!(
            error.to_string(),
            "a Syside-metamodel project lists no `sources`; its files are reached from its `root`"
        );
    }
    assert_eq!(toml.model_toml_text(), before, "nothing was written");
}

/// `--no-index-symbols` applies to a project whose KPAR has an `index`;
/// the extracted form of a Syside KPAR has none.
#[test]
fn include_no_index_symbols_is_refused_on_an_extracted_syside_project() {
    const NO_INDEX_SYMBOLS_ON_SYSIDE: &str = "`--no-index-symbols` applies to projects with a computed index; a Syside \
                         project's KPAR carries `root` and `exports` instead";

    let mut json = InMemoryProject::from_info_meta(
        serde_json::from_str(r#"{"name": "widgets", "publisher": "acme", "version": "1.0.0"}"#)
            .expect("info"),
        serde_json::from_str(
            r#"{"root": "main.sysml", "exports": ["Main"], "created": "2026-01-01T00:00:00Z",
                "metamodel": "https://www.sysand.com/spec/SysML/20250201"}"#,
        )
        .expect("meta"),
    );
    json.files
        .insert("Parts.sysml".into(), "package Parts;\n".to_owned());
    let error = do_include(
        &mut json,
        [Utf8UnixPathBuf::from("Parts.sysml")].into_iter(),
        false,
        false,
        None,
    )
    .expect_err("refused on the extracted form");
    assert_eq!(error.to_string(), NO_INDEX_SYMBOLS_ON_SYSIDE);
}
