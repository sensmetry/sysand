// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

//! Applying a manifest edit to an in-memory project, in the format it has.

use crate::{
    manifest::{edit::DocumentMut, project::ResolvedProject},
    project::{JsonDocuments, JsonEdit, JsonMaps, ManifestSnapshot, memory::InMemoryProject},
};

/// The JSON object `value` serializes to.
fn object(value: &impl serde::Serialize) -> serde_json::Map<String, serde_json::Value> {
    match serde_json::to_value(value).expect("a serializable document") {
        serde_json::Value::Object(object) => object,
        _ => unreachable!("a document is an object"),
    }
}

/// Run `toml` on the project's `model.toml` when it has one, else `json` on
/// its two documents. The result is stored only when the edit succeeds.
pub(crate) fn edit_in_memory<T, E>(
    project: &mut InMemoryProject,
    toml: impl FnOnce(&mut DocumentMut, &ResolvedProject) -> Result<T, E>,
    json: impl FnOnce(&mut JsonEdit) -> Result<T, E>,
) -> Result<T, E> {
    if let Some(snapshot) = &project.model_toml {
        let (resolved, stored) = snapshot.as_toml().expect("a `model.toml` project");
        let mut document = stored.clone().into_editable();
        let value = toml(&mut document, resolved)?;
        project.model_toml = Some(
            ManifestSnapshot::standalone(document)
                .expect("the manifest of an edited test project resolves"),
        );
        return Ok(value);
    }
    let info = project.info.as_mut().expect("a project with `info`");
    let meta = project.meta.as_mut().expect("a project with `meta`");
    let maps = JsonMaps::new(object(&*info), object(&*meta));
    let definition = maps.validate().expect("a valid test project");
    let before = maps.clone();
    let mut edit = JsonEdit::new(definition, maps);
    let value = json(&mut edit)?;
    let edited = edit
        .finish(JsonDocuments::Both, &before)
        .expect("an edited test project validates");
    let (edited_info, edited_meta) = edited
        .json_definition()
        .expect("a json project")
        .clone()
        .into_documents();
    *info = edited_info;
    *meta = edited_meta;
    Ok(value)
}
