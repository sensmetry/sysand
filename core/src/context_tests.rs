// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

use std::assert_matches;

#[cfg(feature = "filesystem")]
use super::ProjectContext;
#[cfg(feature = "filesystem")]
use crate::{
    manifest::edit,
    project::{local_src, utils::wrapfs},
    workspace::model_toml::Workspace,
};

// ------------------- the sources root

/// One lockfile for the whole workspace, at its root. Every `src_path` in it
/// is relative to that root, not to the member that ran `lock`.
#[cfg(feature = "filesystem")]
#[test]
fn the_model_workspace_root_wins_as_the_sources_root() {
    let dir = camino_tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("model.toml"),
        "manifest-version = \"1.0\"\n\n[workspace]\nmembers = []\n",
    )
    .unwrap();
    let workspace = Workspace::load(dir.path()).unwrap();
    let root = workspace.root().to_owned();
    let ctx = ProjectContext {
        workspace: Some(workspace),
        current_project: Some(local_src::LocalSrcProject::new_access(
            root.join("app"),
            None,
        )),
        ..Default::default()
    };
    assert_eq!(ctx.sources_root(), Some(root));
}

/// Outside a workspace it falls back to the project.
#[cfg(feature = "filesystem")]
#[test]
fn without_a_workspace_the_sources_root_is_the_project() {
    let ctx = ProjectContext {
        current_project: Some(local_src::LocalSrcProject::new_access("/proj", None)),
        ..Default::default()
    };
    assert_eq!(
        ctx.sources_root().as_deref(),
        Some(camino::Utf8Path::new("/proj"))
    );
}

/// With neither there is no root.
#[cfg(feature = "filesystem")]
#[test]
fn with_neither_there_is_no_sources_root() {
    assert_eq!(ProjectContext::default().sources_root(), None);
}

// ------------------- writes through the context

/// A workspace of two members, `app` using `lib` through a `dir` usage when
/// `app_usage` is given, in a temporary directory.
#[cfg(feature = "filesystem")]
fn two_members(app_usage: &str) -> camino_tempfile::Utf8TempDir {
    let dir = camino_tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("model.toml"),
        r#"manifest-version = "1.0"

[workspace]
members = ["app", "lib"]
"#,
    )
    .unwrap();
    for (name, usage) in [("app", app_usage), ("lib", "")] {
        std::fs::create_dir(dir.path().join(name)).unwrap();
        std::fs::write(
            dir.path().join(name).join("model.toml"),
            format!(
                r#"manifest-version = "1.0"

[project]
publisher = "acme"
name = "{name}"
version = "1.0.0"
sources = []
metamodel = "https://www.omg.org/spec/SysML/20250201"
{usage}"#
            ),
        )
        .unwrap();
    }
    dir
}

#[cfg(feature = "filesystem")]
fn member_document(text: &str) -> toml_edit::DocumentMut {
    text.parse().expect("a member manifest")
}

#[cfg(feature = "filesystem")]
fn member_context(dir: &camino_tempfile::Utf8TempDir, member: &str) -> ProjectContext {
    use crate::project::local_src::LocalSrcProject;
    let workspace = Workspace::load(dir.path()).unwrap();
    let dir = workspace.root().join(member);
    let member = workspace.member_at(&dir).unwrap().unwrap();
    let (manifest, document) = (member.project.clone(), member.document.clone());
    let project = LocalSrcProject::new_member(dir, None, manifest.clone());
    ProjectContext {
        current: Some(crate::project::ManifestSnapshot::toml(manifest, document)),
        current_project: Some(project),
        workspace: Some(workspace),
        ..Default::default()
    }
}

/// An edit changes the manifest, the current definition and the member the
/// workspace holds alike.
#[cfg(feature = "filesystem")]
#[test]
fn edit_manifest_brings_the_snapshot_up_to_date() {
    use crate::project::ProjectDefinition;
    let dir = two_members("");
    let mut ctx = member_context(&dir, "app");

    ctx.edit_manifest(|document| {
        edit::set_project_key(document, edit::ProjectKey::Version, "2.0.0".into())
    })
    .unwrap();

    let Some(ProjectDefinition::Toml(definition)) = ctx.current_definition() else {
        panic!("a `model.toml` definition");
    };
    assert_eq!(definition.version.to_string(), "2.0.0");
    let member = &ctx.workspace.as_ref().unwrap().members()[0];
    assert_eq!(member.project.version.to_string(), "2.0.0");
    assert!(
        std::fs::read_to_string(dir.path().join("app/model.toml"))
            .unwrap()
            .contains("2.0.0")
    );
}

/// An edit that makes the members cyclic is refused before it is written.
#[cfg(feature = "filesystem")]
#[test]
fn edit_manifest_rechecks_the_members_before_writing() {
    use crate::{
        commands::add::AddUsage,
        context::{EditError, ManifestStep},
        model::InterchangeProjectUsageRaw,
    };
    let dir = two_members(
        r#"[[inline-usages]]
dir = "../lib"
publisher = "acme"
name = "lib"
"#,
    );
    let mut ctx = member_context(&dir, "lib");
    let before = std::fs::read_to_string(dir.path().join("lib/model.toml")).unwrap();

    let result = ctx.edit(AddUsage::new(
        InterchangeProjectUsageRaw::Directory {
            dir: "../app".to_owned(),
            publisher: "acme".to_owned(),
            name: "app".to_owned(),
        }
        .validate()
        .unwrap(),
    ));
    assert_matches!(result, Err(EditError::Edit(ManifestStep::Workspace(_))));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("lib/model.toml")).unwrap(),
        before,
        "nothing was written"
    );
}

/// An edit that leaves the manifest unreadable is refused from the edited
/// document itself, and nothing is written.
#[cfg(feature = "filesystem")]
#[test]
fn edit_manifest_refuses_an_unreadable_manifest_without_writing() {
    use crate::context::{EditError, ManifestStep};
    let dir = two_members("");
    let mut ctx = member_context(&dir, "app");
    let before = std::fs::read_to_string(dir.path().join("app/model.toml")).unwrap();

    let result = ctx.edit_manifest(|document| {
        edit::set_project_key(document, edit::ProjectKey::Version, "not a version".into())
    });

    assert_matches!(result, Err(EditError::Edit(ManifestStep::Invalid(_))));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("app/model.toml")).unwrap(),
        before
    );
}

/// A member added to the workspace is checked with the workspace before
/// either file is written.
#[cfg(feature = "filesystem")]
#[test]
fn add_member_writes_the_member_then_the_root() {
    let dir = two_members("");
    let workspace = Workspace::load(dir.path()).unwrap();
    let mut ctx = ProjectContext::new(Some(workspace), None, None);
    let text = std::fs::read_to_string(dir.path().join("lib/model.toml"))
        .unwrap()
        .replace("name = \"lib\"", "name = \"extra\"");

    ctx.add_member(
        "extra",
        &member_document(&text),
        |_manifest| {
            std::fs::create_dir(dir.path().join("extra")).unwrap();
            std::fs::write(dir.path().join("extra/model.toml"), &text)
        },
        |()| panic!("the member is removed only when the root is not written"),
    )
    .unwrap();

    assert_eq!(ctx.workspace().unwrap().members().len(), 3);
    assert!(
        std::fs::read_to_string(dir.path().join("model.toml"))
            .unwrap()
            .contains("extra")
    );
    Workspace::load(dir.path()).expect("the workspace loads from disk");
}

/// A member that would duplicate another is refused without writing.
#[cfg(feature = "filesystem")]
#[test]
fn add_member_refuses_a_member_the_workspace_would_not_load_with() {
    use crate::context::AddMemberError;
    let dir = two_members("");
    let workspace = Workspace::load(dir.path()).unwrap();
    let mut ctx = ProjectContext::new(Some(workspace), None, None);
    let before = std::fs::read_to_string(dir.path().join("model.toml")).unwrap();
    // The same project as `lib`.
    let text = std::fs::read_to_string(dir.path().join("lib/model.toml")).unwrap();

    let result = ctx.add_member(
        "extra",
        &member_document(&text),
        |_manifest| -> Result<(), std::io::Error> {
            panic!("the member is written only after the checks")
        },
        |()| panic!("nothing is written to remove"),
    );

    assert_matches!(result, Err(AddMemberError::Load(_)));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("model.toml")).unwrap(),
        before
    );
}

/// Make `dir` read-only, so no file can be created in it.
#[cfg(all(feature = "filesystem", unix))]
fn set_read_only(dir: &camino::Utf8Path, read_only: bool) {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = if read_only { 0o555 } else { 0o755 };
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// A member written before the root fails to be is removed again.
#[cfg(all(feature = "filesystem", unix))]
#[test]
fn add_member_removes_the_member_when_the_root_is_not_written() {
    use crate::context::AddMemberError;
    let dir = two_members("");
    let workspace = Workspace::load(dir.path()).unwrap();
    let mut ctx = ProjectContext::new(Some(workspace), None, None);
    let before = std::fs::read_to_string(dir.path().join("model.toml")).unwrap();
    let text = std::fs::read_to_string(dir.path().join("lib/model.toml"))
        .unwrap()
        .replace("name = \"lib\"", "name = \"extra\"");
    let member = dir.path().join("extra");

    let result = ctx.add_member(
        "extra",
        &member_document(&text),
        |_manifest| {
            std::fs::create_dir(&member).unwrap();
            std::fs::write(member.join("model.toml"), &text)?;
            set_read_only(dir.path(), true);
            Ok::<_, std::io::Error>(())
        },
        |()| {
            set_read_only(dir.path(), false);
            wrapfs::remove_dir_all(&member)
        },
    );
    set_read_only(dir.path(), false);

    assert_matches!(result, Err(AddMemberError::Root(_)));
    assert!(!wrapfs::exists(&member).unwrap(), "the member is removed");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("model.toml")).unwrap(),
        before
    );
    assert_eq!(ctx.workspace().unwrap().members().len(), 2);
}

/// A member that cannot be removed again is named in the error.
#[cfg(all(feature = "filesystem", unix))]
#[test]
fn add_member_names_a_member_left_behind() {
    use crate::context::AddMemberError;
    let dir = two_members("");
    let workspace = Workspace::load(dir.path()).unwrap();
    let mut ctx = ProjectContext::new(Some(workspace), None, None);
    let text = std::fs::read_to_string(dir.path().join("lib/model.toml"))
        .unwrap()
        .replace("name = \"lib\"", "name = \"extra\"");
    let member = dir.path().join("extra");

    let result = ctx.add_member(
        "extra",
        &member_document(&text),
        |_manifest| {
            std::fs::create_dir(&member).unwrap();
            std::fs::write(member.join("model.toml"), &text)?;
            set_read_only(dir.path(), true);
            Ok::<_, std::io::Error>(())
        },
        |()| wrapfs::remove_dir_all(&member),
    );
    set_read_only(dir.path(), false);

    let error = result.unwrap_err();
    assert!(
        error.to_string().contains("`extra` is left on disk"),
        "{error}"
    );
    assert_matches!(
        error,
        AddMemberError::LeftBehind {
            member,
            write: _,
            removal: _,
        } if member == "extra"
    );
}

/// The manifest as it was is written back, in the snapshot as well.
#[cfg(feature = "filesystem")]
#[test]
fn restore_manifest_puts_the_manifest_back() {
    use crate::project::ProjectDefinition;
    let dir = two_members("");
    let mut ctx = member_context(&dir, "app");
    let backup = ctx.backup_manifest().unwrap();
    ctx.edit_manifest(|document| {
        edit::set_project_key(document, edit::ProjectKey::Version, "2.0.0".into())
    })
    .unwrap();

    ctx.restore_manifest(&backup).unwrap();

    let Some(ProjectDefinition::Toml(definition)) = ctx.current_definition() else {
        panic!("a `model.toml` definition");
    };
    assert_eq!(definition.version.to_string(), "1.0.0");
    assert!(
        std::fs::read_to_string(dir.path().join("app/model.toml"))
            .unwrap()
            .contains("version = \"1.0.0\"")
    );
}

/// A json edit is checked as reading the result would be, and refused
/// before anything is written.
#[cfg(feature = "filesystem")]
#[test]
fn a_json_edit_that_does_not_validate_is_not_written() {
    use crate::{
        context::{EditError, ManifestEdit, ManifestStep},
        project::{JsonDocuments, JsonEdit, local_src::LocalSrcProject},
    };

    struct SwitchFamily;
    impl ManifestEdit for SwitchFamily {
        type Output = ();
        type Error = std::convert::Infallible;

        fn json_documents(&self) -> JsonDocuments {
            JsonDocuments::Meta
        }

        fn toml(self, _edit: &mut edit::TomlEdit<'_>) -> Result<(), Self::Error> {
            Ok(())
        }

        fn json(
            self,
            _project: &LocalSrcProject,
            definition: &mut JsonEdit,
        ) -> Result<(), Self::Error> {
            // A Syside project needs a `root`, which this has none of.
            definition.maps_mut().meta_mut().insert(
                "metamodel".to_owned(),
                "https://www.sysand.com/spec/SysML/20250201".into(),
            );
            Ok(())
        }
    }

    let dir = camino_tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join(".project.json"),
        r#"{"name":"p","publisher":"acme","version":"1.0.0","usage":[],"x-extra":1}"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join(".meta.json"),
        r#"{"index":{},"created":"1970-01-01T00:00:00Z"}"#,
    )
    .unwrap();
    let project = LocalSrcProject::new_access(dir.path(), None);
    let definition = project.get_project_for_edit(None).unwrap();
    let mut ctx = ProjectContext::new(None, Some(project), definition);
    let before = std::fs::read_to_string(dir.path().join(".meta.json")).unwrap();

    let result = ctx.edit(SwitchFamily);

    assert_matches!(result, Err(EditError::Edit(ManifestStep::Invalid(_))));
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".meta.json")).unwrap(),
        before
    );
}

// ------------------- json edits keep what the model does not know

/// `.project.json` with a key before, between and after the keys the model
/// reads, and a key the model does not read inside a usage.
#[cfg(feature = "filesystem")]
const PRESERVING_INFO: &str = r#"{
  "x-first": {"nested": [1, 2]},
  "name": "p",
  "publisher": "acme",
  "x-middle": "kept",
  "version": "1.0.0",
  "usage": [
    {"x-note": "kept", "resource": "https://example.com/a.kpar", "versionConstraint": "^1"},
    {"resource": "https://example.com/b.kpar", "x-b": true}
  ],
  "x-last": null
}"#;

#[cfg(feature = "filesystem")]
const PRESERVING_META: &str = r#"{
  "x-meta": {"keep": true},
  "index": {"A": "a.sysml", "B": "b.sysml"},
  "created": "1970-01-01T00:00:00Z",
  "checksum": {
    "a.sysml": {"value": "", "algorithm": "NONE", "x-sum": 1},
    "b.sysml": {"value": "", "algorithm": "NONE"}
  },
  "x-meta-last": 2
}"#;

/// A context over a json project holding the documents above.
#[cfg(feature = "filesystem")]
fn preserving_context() -> (camino_tempfile::Utf8TempDir, ProjectContext) {
    let dir = camino_tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".project.json"), PRESERVING_INFO).unwrap();
    std::fs::write(dir.path().join(".meta.json"), PRESERVING_META).unwrap();
    let project = local_src::LocalSrcProject::new_access(dir.path(), None);
    let definition = project.get_project_for_edit(None).unwrap();
    (dir, ProjectContext::new(None, Some(project), definition))
}

#[cfg(feature = "filesystem")]
fn document(dir: &camino_tempfile::Utf8TempDir, file: &str) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(dir.path().join(file)).unwrap()).unwrap()
}

#[cfg(feature = "filesystem")]
fn keys(value: &serde_json::Value) -> Vec<&str> {
    value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect()
}

/// A constraint change reaches only the constraint: every other key, in the
/// usage and around it, and the key order stay as the file has them.
#[cfg(feature = "filesystem")]
#[test]
fn a_json_edit_keeps_unknown_keys_and_key_order() {
    use crate::commands::usage::{SetUsageConstraint, UsageTarget};

    let (dir, mut ctx) = preserving_context();
    let before_meta = std::fs::read_to_string(dir.path().join(".meta.json")).unwrap();

    ctx.edit(SetUsageConstraint {
        target: UsageTarget::Resource("https://example.com/a.kpar".to_owned()),
        constraint: "^2".parse().unwrap(),
    })
    .unwrap();

    let info = document(&dir, ".project.json");
    assert_eq!(
        keys(&info),
        [
            "x-first",
            "name",
            "publisher",
            "x-middle",
            "version",
            "usage",
            "x-last"
        ]
    );
    assert_eq!(info["x-first"], serde_json::json!({"nested": [1, 2]}));
    assert_eq!(info["x-middle"], "kept");
    assert!(info["x-last"].is_null());
    let usage = &info["usage"][0];
    assert_eq!(keys(usage), ["x-note", "resource", "versionConstraint"]);
    assert_eq!(usage["x-note"], "kept");
    assert_eq!(usage["versionConstraint"], "^2");
    assert_eq!(info["usage"][1]["x-b"], true);
    // A document the edit did not change is not rewritten.
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".meta.json")).unwrap(),
        before_meta
    );
}

/// Adding replaces a constraint in place and appends a usage; removing drops
/// a usage. Each keeps the keys of the usages it does not drop.
#[cfg(feature = "filesystem")]
#[test]
fn successive_json_edits_keep_unknown_keys() {
    use crate::{
        commands::{add::AddUsage, remove::RemoveUsage},
        model::{InterchangeProjectUsageRaw, UsageRef},
    };

    let (dir, mut ctx) = preserving_context();

    // Replaces the constraint of an existing usage.
    ctx.edit(AddUsage::new(
        InterchangeProjectUsageRaw::Resource {
            resource: "https://example.com/a.kpar".to_owned(),
            version_constraint: Some("^3".to_owned()),
        }
        .validate()
        .unwrap(),
    ))
    .unwrap();
    // Appends a usage.
    ctx.edit(AddUsage::new(
        InterchangeProjectUsageRaw::Resource {
            resource: "https://example.com/c.kpar".to_owned(),
            version_constraint: None,
        }
        .validate()
        .unwrap(),
    ))
    .unwrap();
    // Drops the first usage's neighbour.
    let removed = ctx
        .edit(RemoveUsage::new(UsageRef::Resource(
            fluent_uri::Iri::parse("https://example.com/b.kpar").unwrap(),
        )))
        .unwrap();
    assert_eq!(removed.len(), 1);

    let info = document(&dir, ".project.json");
    assert_eq!(
        keys(&info),
        [
            "x-first",
            "name",
            "publisher",
            "x-middle",
            "version",
            "usage",
            "x-last"
        ]
    );
    let usages = info["usage"].as_array().unwrap();
    assert_eq!(usages.len(), 2);
    assert_eq!(usages[0]["x-note"], "kept");
    assert_eq!(usages[0]["versionConstraint"], "^3");
    assert_eq!(usages[1]["resource"], "https://example.com/c.kpar");
    assert_eq!(info["x-middle"], "kept");
}

/// Changes to the metadata keep its unknown keys too, nested ones included.
#[cfg(feature = "filesystem")]
#[test]
fn a_json_meta_edit_keeps_unknown_keys_and_key_order() {
    use crate::commands::exclude::ExcludeFiles;

    let (dir, mut ctx) = preserving_context();
    let before_info = std::fs::read_to_string(dir.path().join(".project.json")).unwrap();

    ctx.edit(ExcludeFiles {
        paths: vec!["b.sysml".into()],
    })
    .unwrap();

    let meta = document(&dir, ".meta.json");
    assert_eq!(
        keys(&meta),
        ["x-meta", "index", "created", "checksum", "x-meta-last"]
    );
    assert_eq!(meta["x-meta"], serde_json::json!({"keep": true}));
    assert_eq!(meta["x-meta-last"], 2);
    assert_eq!(meta["index"], serde_json::json!({"A": "a.sysml"}));
    assert_eq!(keys(&meta["checksum"]), ["a.sysml"]);
    assert_eq!(meta["checksum"]["a.sysml"]["x-sum"], 1);
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".project.json")).unwrap(),
        before_info
    );
}

/// A backup restores the documents as they were, unknown keys included.
#[cfg(feature = "filesystem")]
#[test]
fn restoring_a_json_manifest_brings_back_unknown_keys() {
    use crate::commands::exclude::ExcludeFiles;

    let (dir, mut ctx) = preserving_context();
    let backup = ctx.backup_manifest().unwrap();
    ctx.edit(ExcludeFiles {
        paths: vec!["a.sysml".into()],
    })
    .unwrap();

    ctx.restore_manifest(&backup).unwrap();

    assert_eq!(
        document(&dir, ".meta.json"),
        serde_json::from_str::<serde_json::Value>(PRESERVING_META).unwrap()
    );
    assert_eq!(
        keys(&document(&dir, ".meta.json")),
        ["x-meta", "index", "created", "checksum", "x-meta-last"]
    );
}

/// An edit works on the documents the context holds: a file that changed
/// since the context was made is not read, and is overwritten by the edit.
#[cfg(feature = "filesystem")]
#[test]
fn edits_use_the_documents_the_context_holds() {
    use crate::commands::usage::{SetUsageConstraint, UsageTarget};

    let (dir, mut ctx) = preserving_context();
    std::fs::write(dir.path().join(".project.json"), "not json").unwrap();

    ctx.edit(SetUsageConstraint {
        target: UsageTarget::Resource("https://example.com/a.kpar".to_owned()),
        constraint: "^2".parse().unwrap(),
    })
    .unwrap();

    assert_eq!(
        document(&dir, ".project.json")["usage"][0]["versionConstraint"],
        "^2"
    );

    let dir = two_members("");
    let mut ctx = member_context(&dir, "app");
    std::fs::write(dir.path().join("app/model.toml"), "not toml").unwrap();

    ctx.edit_manifest(|document| {
        edit::set_project_key(document, edit::ProjectKey::Version, "2.0.0".into())
    })
    .unwrap();

    assert!(
        std::fs::read_to_string(dir.path().join("app/model.toml"))
            .unwrap()
            .contains("2.0.0")
    );
}

/// A write that fails leaves the snapshot as it was.
#[cfg(feature = "filesystem")]
#[test]
fn a_failed_write_keeps_the_snapshot() {
    use crate::project::ProjectDefinition;

    let dir = two_members("");
    let mut ctx = member_context(&dir, "app");
    // A directory where the manifest should be written.
    std::fs::remove_file(dir.path().join("app/model.toml")).unwrap();
    std::fs::create_dir(dir.path().join("app/model.toml")).unwrap();

    let result = ctx.edit_manifest(|document| {
        edit::set_project_key(document, edit::ProjectKey::Version, "2.0.0".into())
    });

    assert!(result.is_err());
    let Some(ProjectDefinition::Toml(definition)) = ctx.current_definition() else {
        panic!("a `model.toml` definition");
    };
    assert_eq!(definition.version.to_string(), "1.0.0");
    assert_eq!(
        ctx.workspace.as_ref().unwrap().members()[0]
            .project
            .version
            .to_string(),
        "1.0.0"
    );
}

/// A json edit that changes nothing writes neither document. A write
/// pretty-prints a document, which the ones here are not.
#[cfg(feature = "filesystem")]
#[test]
fn an_unchanged_json_edit_writes_nothing() {
    use crate::commands::usage::{SetUsageConstraint, UsageTarget};

    let (dir, mut ctx) = preserving_context();

    ctx.edit(SetUsageConstraint {
        target: UsageTarget::Resource("https://example.com/a.kpar".to_owned()),
        constraint: "^1".parse().unwrap(),
    })
    .unwrap();

    let read = |file| std::fs::read_to_string(dir.path().join(file)).unwrap();
    assert_eq!(read(".project.json"), PRESERVING_INFO);
    assert_eq!(read(".meta.json"), PRESERVING_META);
}

/// A json edit writes only the documents it changed, also when it
/// declares both.
#[cfg(feature = "filesystem")]
#[test]
fn a_json_edit_writes_only_the_changed_document() {
    use crate::{
        context::ManifestEdit,
        project::{JsonDocuments, JsonEdit, local_src::LocalSrcProject},
    };

    struct SetInfoKey;
    impl ManifestEdit for SetInfoKey {
        type Output = ();
        type Error = std::convert::Infallible;

        fn json_documents(&self) -> JsonDocuments {
            JsonDocuments::Both
        }

        fn toml(self, _edit: &mut edit::TomlEdit<'_>) -> Result<(), Self::Error> {
            Ok(())
        }

        fn json(
            self,
            _project: &LocalSrcProject,
            definition: &mut JsonEdit,
        ) -> Result<(), Self::Error> {
            definition
                .maps_mut()
                .info_mut()
                .insert("x-last".to_owned(), "set".into());
            Ok(())
        }
    }

    let (dir, mut ctx) = preserving_context();

    ctx.edit(SetInfoKey).unwrap();

    assert_eq!(document(&dir, ".project.json")["x-last"], "set");
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".meta.json")).unwrap(),
        PRESERVING_META
    );
}
