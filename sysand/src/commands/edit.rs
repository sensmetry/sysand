// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

use anyhow::{Context as _, Result, bail};
use serde_json::{Map, Value as Json};
use sysand_core::{
    context::{EditError, ManifestEdit, ManifestStep, ProjectContext},
    manifest::{
        common::Maintainer,
        edit::{self, Array, DocumentMut, ListKey, ProjectKey, Value},
        project::ResolvedProject,
    },
    model::{IndexName, IndexPublisher, KnownMetamodel, MetamodelFamily},
    project::{JsonDocuments, JsonEdit, local_src::LocalSrcProject},
    utils::format_err,
};

use crate::{
    cli::{EditArgs, MetamodelKindCli},
    commands::info::log_license_files_note,
};

/// A failure of an edit, carried through the context's write path.
#[derive(Debug, thiserror::Error)]
#[error("{0:#}")]
struct EditFailed(anyhow::Error);

/// The edit `sysand edit` makes, in each manifest format.
struct EditCommand<'a> {
    edits: &'a EditArgs,
}

impl ManifestEdit for EditCommand<'_> {
    type Output = ();
    type Error = EditFailed;

    fn toml(
        self,
        document: &mut DocumentMut,
        _project: &ResolvedProject,
    ) -> Result<(), EditFailed> {
        refuse_computed_fields(self.edits).map_err(EditFailed)?;
        edit_toml(document, self.edits).map_err(EditFailed)
    }

    fn json_documents(&self) -> JsonDocuments {
        match (edits_info(self.edits), edits_meta(self.edits)) {
            (true, false) => JsonDocuments::Info,
            (false, true) => JsonDocuments::Meta,
            (true, true) | (false, false) => JsonDocuments::Both,
        }
    }

    fn json(self, _project: &LocalSrcProject, definition: &mut JsonEdit) -> Result<(), EditFailed> {
        let maps = definition.maps_mut();
        if edits_info(self.edits) {
            edit_info(self.edits, maps.info_mut()).map_err(EditFailed)?;
        }
        if edits_meta(self.edits) {
            edit_meta(self.edits, maps.meta_mut());
        }
        Ok(())
    }
}

/// Applies `edits` to the context's current project. Each of `.project.json`
/// and `.meta.json` is written (once) only if one of its fields is edited.
pub fn command_edit(ctx: &mut ProjectContext, edits: EditArgs) -> Result<()> {
    if !edits_info(&edits) && !edits_meta(&edits) {
        unreachable!()
    }
    ctx.edit(EditCommand { edits: &edits })
        .map_err(edit_error)?;
    if edits.license.is_some() {
        log_license_files_note();
    }
    Ok(())
}

/// The failure of an edit, spelled as the manifest read and write errors
/// always were.
fn edit_error(error: EditError<ManifestStep<EditFailed>>) -> anyhow::Error {
    match error {
        EditError::Edit(ManifestStep::Write(error)) => {
            anyhow::anyhow!("failed to write the manifest: {}", format_err(error))
        }
        EditError::Edit(ManifestStep::Edit(EditFailed(error))) => error,
        EditError::Edit(ManifestStep::Invalid(error)) => anyhow::Error::new(error),
        error => error.into(),
    }
}

fn edits_info(edits: &EditArgs) -> bool {
    let EditArgs {
        name,
        publisher,
        version,
        description,
        clear_description,
        license,
        clear_license,
        website,
        clear_website,
        add_maintainer,
        remove_maintainer,
        clear_maintainers,
        add_topic,
        remove_topic,
        clear_topics,
        metamodel: _,
        metamodel_release: _,
        metamodel_release_custom: _,
        custom_metamodel: _,
        clear_metamodel: _,
        root: _,
        clear_root: _,
        includes_derived: _,
        clear_includes_derived: _,
        includes_implied: _,
        clear_includes_implied: _,
    } = edits;
    name.is_some()
        || publisher.is_some()
        || version.is_some()
        || description.is_some()
        || *clear_description
        || license.is_some()
        || *clear_license
        || website.is_some()
        || *clear_website
        || !add_maintainer.is_empty()
        || !remove_maintainer.is_empty()
        || *clear_maintainers
        || !add_topic.is_empty()
        || !remove_topic.is_empty()
        || *clear_topics
}

fn edits_meta(edits: &EditArgs) -> bool {
    let EditArgs {
        metamodel,
        custom_metamodel,
        clear_metamodel,
        root,
        clear_root,
        includes_derived,
        clear_includes_derived,
        includes_implied,
        clear_includes_implied,
        name: _,
        publisher: _,
        version: _,
        description: _,
        clear_description: _,
        license: _,
        clear_license: _,
        website: _,
        clear_website: _,
        add_maintainer: _,
        remove_maintainer: _,
        clear_maintainers: _,
        add_topic: _,
        remove_topic: _,
        clear_topics: _,
        metamodel_release: _,
        metamodel_release_custom: _,
    } = edits;
    metamodel.is_some()
        || custom_metamodel.is_some()
        || *clear_metamodel
        || root.is_some()
        || *clear_root
        || includes_derived.is_some()
        || *clear_includes_derived
        || includes_implied.is_some()
        || *clear_includes_implied
}

/// Sets `key` of `document` to `value`, or removes it when there is none.
fn set_key(document: &mut Map<String, Json>, key: &str, value: Option<Json>) {
    match value {
        Some(value) => {
            document.insert(key.to_owned(), value);
        }
        None => {
            document.shift_remove(key);
        }
    }
}

/// Applies a `--<set>`/`--clear-<set>` pair to `key`.
fn set_or_clear(document: &mut Map<String, Json>, key: &str, set: Option<Json>, clear: bool) {
    if set.is_some() {
        set_key(document, key, set);
    } else if clear {
        set_key(document, key, None);
    }
}

fn edit_info(edits: &EditArgs, info: &mut Map<String, Json>) -> Result<()> {
    let string = |value: &str| Some(Json::String(value.to_owned()));
    if let Some(name) = &edits.name {
        set_key(info, "name", string(name.as_str()));
    }
    if let Some(publisher) = &edits.publisher {
        set_key(info, "publisher", string(publisher.as_str()));
    }
    if let Some(version) = &edits.version {
        set_key(info, "version", string(&version.to_string()));
    }
    set_or_clear(
        info,
        "description",
        edits.description.as_deref().and_then(string),
        edits.clear_description,
    );
    set_or_clear(
        info,
        "license",
        edits
            .license
            .as_ref()
            .and_then(|license| string(license.as_ref())),
        edits.clear_license,
    );
    set_or_clear(
        info,
        "website",
        edits
            .website
            .as_ref()
            .and_then(|website| string(website.as_ref())),
        edits.clear_website,
    );
    edit_list(
        "maintainer",
        info,
        edits.clear_maintainers,
        &edits.remove_maintainer,
        &edits.add_maintainer,
    )?;
    edit_list(
        "topic",
        info,
        edits.clear_topics,
        &edits.remove_topic,
        &edits.add_topic,
    )?;
    Ok(())
}

/// Clears the list `kind` of `document` (if `clear`), then removes every
/// entry equal to one of `remove`, then appends `add`. A value to remove
/// that is not in the list is an error.
fn edit_list(
    kind: &str,
    document: &mut Map<String, Json>,
    clear: bool,
    remove: &[String],
    add: &[String],
) -> Result<()> {
    let mut list = match document.get(kind) {
        Some(Json::Array(list)) if !clear => list.clone(),
        _ => Vec::new(),
    };
    for value in remove {
        let len = list.len();
        list.retain(|entry| entry.as_str() != Some(value));
        if list.len() == len {
            bail!("project has no {kind} `{value}`");
        }
    }
    list.extend(add.iter().cloned().map(Json::String));
    if list.is_empty() {
        document.shift_remove(kind);
    } else {
        document.insert(kind.to_owned(), Json::Array(list));
    }
    Ok(())
}

/// Refuses the fields a build computes (`index`, `checksum`, `created`,
/// `includesDerived`, `includesImplied`) on a toml project.
///
/// `sysand edit` has no flag for the first three, so only the `includes*`
/// fields can reach here. The manifest has no room for them, so the refusal
/// is permanent.
fn refuse_computed_fields(edits: &EditArgs) -> Result<()> {
    if edits.includes_derived.is_some() {
        refuse_computed_field("includes-derived", "set")?;
    }
    if edits.clear_includes_derived {
        refuse_computed_field("includes-derived", "cleared")?;
    }
    if edits.includes_implied.is_some() {
        refuse_computed_field("includes-implied", "set")?;
    }
    if edits.clear_includes_implied {
        refuse_computed_field("includes-implied", "cleared")?;
    }
    Ok(())
}

fn refuse_computed_field(field: &str, verb: &str) -> Result<()> {
    bail!(
        "`{field}` is computed when the KPAR is built\n\
        {SP:>8} and cannot be {verb} on a `model.toml` project",
        SP = ' '
    );
}

fn edit_meta(edits: &EditArgs, meta: &mut Map<String, Json>) {
    if let Some(kind) = edits.metamodel {
        set_key(
            meta,
            "metamodel",
            Some(Json::String(omg_metamodel(kind, edits).to_string())),
        );
    } else if let Some(metamodel) = &edits.custom_metamodel {
        set_key(meta, "metamodel", Some(Json::String(metamodel.clone())));
    } else if edits.clear_metamodel {
        set_key(meta, "metamodel", None);
    }
    set_or_clear(
        meta,
        "root",
        edits
            .root
            .as_ref()
            .map(|root| Json::String(root.to_string())),
        edits.clear_root,
    );
    set_or_clear(
        meta,
        "includesDerived",
        edits.includes_derived.map(Json::Bool),
        edits.clear_includes_derived,
    );
    set_or_clear(
        meta,
        "includesImplied",
        edits.includes_implied.map(Json::Bool),
        edits.clear_includes_implied,
    );
}

// --- `model.toml` projects --------------------------------------------
//
// The edits go into the existing document in place.
//
// The flags are named after `.project.json`'s fields, and three are spelled
// differently in a manifest: `maintainer`/`maintainers`, `topic`/`topics`,
// and `website`, which is one key of a `[project.urls]` table. Writing the
// json spelling would be silent: an unknown key is only a warning, and the
// value reads back as absent.
//
// A manifest also validates what the json documents do not: a maintainer
// without an email, or a name or publisher the identifier rule refuses,
// would make a `model.toml` unreadable. Those are refused here with the
// reader's own parsers. The version and the license are already parsed by
// the argument parser.
//
// Lists go through the in-place array editors so `--add-*` and
// `--remove-*` keep the comments inside them.

fn edit_toml(document: &mut DocumentMut, edits: &EditArgs) -> Result<()> {
    if let Some(name) = &edits.name {
        IndexName::parse(name.as_str()).map_err(|e| anyhow::anyhow!("`{}`: {e}", e.value))?;
        edit::set_project_key(document, ProjectKey::Name, name.as_str().into())?;
    }
    if let Some(publisher) = &edits.publisher {
        IndexPublisher::parse(publisher.as_str())
            .map_err(|e| anyhow::anyhow!("`{}`: {e}", e.value))?;
        edit::set_project_key(document, ProjectKey::Publisher, publisher.as_str().into())?;
    }
    if let Some(version) = &edits.version {
        edit::set_project_key(document, ProjectKey::Version, version.to_string().into())?;
    }
    if let Some(description) = &edits.description {
        edit::set_project_key(
            document,
            ProjectKey::Description,
            description.as_str().into(),
        )?;
    } else if edits.clear_description {
        edit::clear_project_key(document, ProjectKey::Description)?;
    }
    if let Some(license) = &edits.license {
        edit::set_project_key(document, ProjectKey::License, license.to_string().into())?;
    } else if edits.clear_license {
        edit::clear_project_key(document, ProjectKey::License)?;
    }
    // `urls` is a table, so this is not a `[project]` key
    if let Some(website) = &edits.website {
        edit::set_url_key(document, "website", website.as_str())?;
    } else if edits.clear_website {
        edit::clear_url_key(document, "website")?;
    }
    for value in &edits.add_maintainer {
        Maintainer::parse(value)?;
    }
    edit_toml_list(
        document,
        "maintainer",
        ListKey::Maintainers,
        edits.clear_maintainers,
        &edits.remove_maintainer,
        &edits.add_maintainer,
    )?;
    edit_toml_list(
        document,
        "topic",
        ListKey::Topics,
        edits.clear_topics,
        &edits.remove_topic,
        &edits.add_topic,
    )?;
    // `root` first, so that a metamodel switch in the same edit sees it
    if let Some(root) = &edits.root {
        edit::set_project_key(document, ProjectKey::Root, root.as_str().into())?;
    } else if edits.clear_root {
        edit::clear_project_key(document, ProjectKey::Root)?;
    }
    let metamodel = match (edits.metamodel, &edits.custom_metamodel) {
        (Some(kind), _) => Some(omg_metamodel(kind, edits)),
        // A `model.toml` accepts only recognized metamodels.
        (None, Some(metamodel)) => Some(crate::commands::check_metamodel(metamodel)?),
        (None, None) => None,
    };
    if let Some(metamodel) = metamodel {
        let value = metamodel.to_string();
        // A switch is refused when the target schema's required key is
        // missing or a key is left that it refuses, and warns when a key is
        // left that the target ignores.
        let has_key = |key: &str| {
            document
                .get("project")
                .and_then(|project| project.get(key))
                .is_some()
        };
        let has_root = has_key("root");
        let has_sources = has_key("sources");
        match metamodel.family {
            MetamodelFamily::Syside if !has_root => {
                bail!(
                    "changing the metamodel to `{value}` requires `root`; `model.toml` does not \
                     have it\n\
                    {SP:>8} pass `--root <PATH>` with it",
                    SP = ' ',
                );
            }
            MetamodelFamily::Syside if has_sources => edit::remove_empty_sources(document)
                .with_context(|| format!("changing the metamodel to `{value}`"))?,
            MetamodelFamily::Omg if !has_sources => {
                edit::add_empty_sources(document)?;
                if has_root {
                    log::warn!(
                        "`root` is only supported by the Syside metamodel and will be ignored \
                         under `{value}`; `sysand edit --clear-root` removes it"
                    );
                }
            }
            MetamodelFamily::Omg if has_root => {
                log::warn!(
                    "`root` is only supported by the Syside metamodel and will be ignored under \
                     `{value}`; `sysand edit --clear-root` removes it"
                );
            }
            _ => {}
        }
        edit::set_project_key(document, ProjectKey::Metamodel, value.into())?;
    } else if edits.clear_metamodel {
        // A `model.toml` without a metamodel is unreadable; a json project
        // has no such rule and keeps the flag.
        bail!(
            "`metamodel` cannot be cleared from a `model.toml` project:\n\
            {SP:>8} every project declares one; `--metamodel` changes it",
            SP = ' ',
        );
    }

    Ok(())
}

/// [`edit_list`] on the `[project]` list `key`: clears it (if `clear`),
/// then removes every entry equal to one of `remove`, then appends `add`.
/// A value to remove that is not in the list is an error.
fn edit_toml_list(
    document: &mut DocumentMut,
    kind: &str,
    key: ListKey,
    clear: bool,
    remove: &[String],
    add: &[String],
) -> Result<()> {
    if clear {
        edit::clear_project_key(document, key.into())?;
    }
    for value in remove {
        let entries: Vec<String> = document
            .get("project")
            .and_then(|project| project.get(key.as_str()))
            .and_then(|list| list.as_array())
            .map_or_default(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            });
        let mut found = false;
        // Removed from the end, so the indexes of the rest stay valid
        for (at, entry) in entries.iter().enumerate().rev() {
            if entry == value {
                edit::remove_list_entry(document, key, at)?;
                found = true;
            }
        }
        if !found {
            bail!("project has no {kind} `{value}`");
        }
    }
    if !add.is_empty() {
        let present = document
            .get("project")
            .and_then(|project| project.get(key.as_str()))
            .is_some_and(|list| list.as_array().is_some());
        if present {
            for value in add {
                edit::push_list_entry(document, key, value)?;
            }
        } else {
            let list: Array = add
                .iter()
                .map(|value| Value::from(value.as_str()))
                .collect();
            edit::set_project_key(document, key.into(), Value::Array(list))?;
        }
    }
    Ok(())
}

/// The OMG metamodel of `kind` that `--metamodel` names, at the release
/// `--metamodel-release-custom` or `--metamodel-release` gives.
fn omg_metamodel(kind: MetamodelKindCli, edits: &EditArgs) -> KnownMetamodel {
    let release = edits
        .metamodel_release_custom
        .clone()
        .unwrap_or_else(|| edits.metamodel_release.into());
    KnownMetamodel::omg(kind.into(), release)
}
