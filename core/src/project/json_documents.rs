// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

//! The json manifest documents as their files hold them.

#![expect(
    clippy::expect_used,
    reason = "the usages and checksums edited here are validated documents, and a Raw usage or checksum always serializes"
)]

use serde_json::{Map, Value};

use crate::{
    commands::usage::ConstraintChange,
    manifest::diagnostics::Diagnostic,
    model::{
        InterchangeProjectChecksumRaw, InterchangeProjectInfoPartial,
        InterchangeProjectMetadataPartial, InterchangeProjectUsage, InterchangeProjectUsageRaw,
        PROJECT_JSON_FILE, PartialManifest,
    },
    project::{JsonDefinition, ManifestSnapshot, utils::ProjectDeserializationError},
    utils::format_err,
};

const USAGE_KEY: &str = "usage";
const CHECKSUM_KEY: &str = "checksum";
const INDEX_KEY: &str = "index";
const VERSION_CONSTRAINT_KEY: &str = "versionConstraint";

/// The two json manifest documents as their files hold them, so an edit
/// keeps every key and the key order the model does not know about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonMaps {
    /// `.project.json`.
    info: Map<String, Value>,
    /// `.meta.json`.
    meta: Map<String, Value>,
}

/// Which json documents an edit changes, and so which a write replaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonDocuments {
    /// `.project.json`.
    Info,
    /// `.meta.json`.
    Meta,
    /// Both documents.
    Both,
}

impl JsonDocuments {
    /// Whether `.project.json` is one of them.
    pub fn has_info(self) -> bool {
        self == Self::Info || self == Self::Both
    }

    /// Whether `.meta.json` is one of them.
    pub fn has_meta(self) -> bool {
        self == Self::Meta || self == Self::Both
    }

    /// The documents in which `after` differs from `before`, if any.
    pub fn changed(before: &JsonMaps, after: &JsonMaps) -> Option<Self> {
        match (before.info != after.info, before.meta != after.meta) {
            (false, false) => None,
            (true, false) => Some(Self::Info),
            (false, true) => Some(Self::Meta),
            (true, true) => Some(Self::Both),
        }
    }

    /// Whether `after` differs from `before` only in these documents.
    fn covers(self, before: &JsonMaps, after: &JsonMaps) -> bool {
        (self.has_info() || before.info == after.info)
            && (self.has_meta() || before.meta == after.meta)
    }
}

impl JsonMaps {
    #[cfg(feature = "filesystem")]
    pub(crate) fn new(info: Map<String, Value>, meta: Map<String, Value>) -> Self {
        Self { info, meta }
    }

    /// `.project.json`.
    pub fn info(&self) -> &Map<String, Value> {
        &self.info
    }

    /// `.meta.json`.
    pub fn meta(&self) -> &Map<String, Value> {
        &self.meta
    }

    /// `.project.json`, to change. The changed documents are validated
    /// again when the edit finishes.
    pub fn info_mut(&mut self) -> &mut Map<String, Value> {
        &mut self.info
    }

    /// `.meta.json`, to change. The changed documents are validated again
    /// when the edit finishes.
    pub fn meta_mut(&mut self) -> &mut Map<String, Value> {
        &mut self.meta
    }

    /// The documents a project writes for `definition`: its typed forms,
    /// serialized.
    pub fn of_written(definition: &JsonDefinition) -> Self {
        fn object(value: &impl serde::Serialize) -> Map<String, Value> {
            match serde_json::to_value(value).expect("a document serializes") {
                Value::Object(object) => object,
                _ => unreachable!("a document is an object"),
            }
        }
        Self {
            info: object(definition.info()),
            meta: object(definition.meta()),
        }
    }

    /// The documents as reading them would validate them, with the
    /// warnings dropped.
    pub fn validate(&self) -> Result<JsonDefinition, ProjectDeserializationError> {
        fn validated<T: PartialManifest>(
            document: &Map<String, Value>,
            metamodel: Option<&str>,
        ) -> Result<T::Validated, ProjectDeserializationError> {
            let partial = T::deserialize(document.clone())
                .map_err(|e| ProjectDeserializationError::new(T::FILE, e))?;
            match partial.validate_manifest(metamodel) {
                Ok(validated) => Ok(validated.value),
                Err(report) => Err(ProjectDeserializationError::invalid(T::FILE, report)),
            }
        }
        // The metadata carries the metamodel the other document is
        // validated against.
        let meta = validated::<InterchangeProjectMetadataPartial>(&self.meta, None)?;
        let info =
            validated::<InterchangeProjectInfoPartial>(&self.info, meta.metamodel.as_deref())?;
        JsonDefinition::new(info, meta).map_err(|error| {
            ProjectDeserializationError::invalid(
                PROJECT_JSON_FILE,
                Diagnostic::error(format_err(error)),
            )
        })
    }
}

/// A json project being edited: its documents as the files have them, and
/// the typed form they validate to.
///
/// The typed operations change both together, for the changes that cannot
/// make a valid project invalid. Any other change goes through
/// [`JsonEdit::maps_mut`], and [`JsonEdit::finish`] then validates the
/// documents as reading the files would.
#[derive(Debug, Clone)]
pub struct JsonEdit {
    definition: JsonDefinition,
    maps: JsonMaps,
    /// Whether `maps` were changed past what `definition` holds.
    stale: bool,
}

impl JsonEdit {
    /// The project `definition`, which is the validation of `maps`.
    pub fn new(definition: JsonDefinition, maps: JsonMaps) -> Self {
        Self {
            definition,
            maps,
            stale: false,
        }
    }

    /// `.project.json` as the model reads it, before any change other than
    /// a typed operation.
    pub fn info(&self) -> &crate::model::InterchangeProjectInfoRaw {
        self.definition.info()
    }

    /// [`Self::info`], validated.
    pub fn validated_info(&self) -> &crate::model::InterchangeProjectInfo {
        self.definition.validated_info()
    }

    /// `.meta.json` as the model reads it, before any change other than a
    /// typed operation.
    pub fn meta(&self) -> &crate::model::InterchangeProjectMetadataRaw {
        self.definition.meta()
    }

    /// The documents as the files have them.
    pub fn maps(&self) -> &JsonMaps {
        &self.maps
    }

    /// The documents, to change in any way. [`JsonEdit::finish`] then
    /// validates them.
    pub fn maps_mut(&mut self) -> &mut JsonMaps {
        self.stale = true;
        &mut self.maps
    }

    /// The edited project, validated again when the documents were changed
    /// other than by typed operations.
    ///
    /// `documents` are the ones the edit declared, and `before` the
    /// documents it started from: nothing outside `documents` may differ.
    pub fn finish(
        self,
        documents: JsonDocuments,
        before: &JsonMaps,
    ) -> Result<ManifestSnapshot, ProjectDeserializationError> {
        debug_assert!(
            documents.covers(before, &self.maps),
            "an edit changed a json document it did not declare"
        );
        let definition = if self.stale {
            self.maps.validate()?
        } else {
            self.definition
        };
        Ok(ManifestSnapshot::json(definition, self.maps))
    }

    /// Set the version constraint of the usage at `index`, which is an
    /// index or a resource usage.
    pub fn set_usage_constraint(
        &mut self,
        index: usize,
        constraint: &semver::VersionReq,
    ) -> ConstraintChange {
        let text = constraint.to_string();
        let Some(usage) = usage_object(&mut self.maps.info, index) else {
            return ConstraintChange::NotFound;
        };
        let old = usage
            .get(VERSION_CONSTRAINT_KEY)
            .and_then(Value::as_str)
            .map(str::to_owned);
        if old.as_deref() == Some(text.as_str()) {
            return ConstraintChange::Unchanged { constraint: text };
        }
        usage.insert(
            VERSION_CONSTRAINT_KEY.to_owned(),
            Value::String(text.clone()),
        );
        match self.definition.info.usage.get_mut(index) {
            Some(InterchangeProjectUsageRaw::Resource {
                resource: _,
                version_constraint,
            }) => *version_constraint = Some(text.clone()),
            Some(InterchangeProjectUsageRaw::Index {
                publisher: _,
                name: _,
                version_constraint,
            }) => version_constraint.clone_from(&text),
            Some(_) | None => {}
        }
        match self.definition.validated_info.usage.get_mut(index) {
            Some(InterchangeProjectUsage::Resource {
                resource: _,
                version_constraint,
            }) => *version_constraint = Some(constraint.clone()),
            Some(InterchangeProjectUsage::Index {
                publisher: _,
                name: _,
                version_constraint,
            }) => version_constraint.clone_from(constraint),
            Some(_) | None => {}
        }
        ConstraintChange::Replaced { old, new: text }
    }

    /// Append `usage`, of a project the usages do not declare yet.
    pub fn push_usage(&mut self, usage: &InterchangeProjectUsage) {
        let raw = InterchangeProjectUsageRaw::from(usage.clone());
        let value = serde_json::to_value(&raw).expect("a usage serializes");
        usages_mut(&mut self.maps.info).push(value);
        self.definition.info.usage.push(raw);
        self.definition.validated_info.usage.push(usage.clone());
    }

    /// Remove the usages at `indices`, which are in ascending order. The
    /// key goes with the last usage.
    pub fn remove_usages(&mut self, indices: &[usize]) {
        let usages = usages_mut(&mut self.maps.info);
        for index in indices.iter().rev() {
            if *index < usages.len() {
                usages.remove(*index);
                self.definition.info.usage.remove(*index);
                self.definition.validated_info.usage.remove(*index);
            }
        }
        if usages.is_empty() {
            self.maps.info.shift_remove(USAGE_KEY);
        }
    }

    /// Put `new` in place of the usage at `index`, which is `old`. Keys of
    /// the usage that neither form has are kept.
    pub fn replace_usage(
        &mut self,
        index: usize,
        old: &InterchangeProjectUsageRaw,
        new: &InterchangeProjectUsageRaw,
    ) {
        let maps = self.maps_mut();
        let (Some(current), Some(old), Some(new)) = (
            usage_object(&mut maps.info, index),
            object_of(old),
            object_of(new),
        ) else {
            return;
        };
        for key in old.keys().filter(|key| !new.contains_key(*key)) {
            current.shift_remove(key);
        }
        for (key, value) in new {
            current.insert(key, value);
        }
    }

    /// Remove the checksum of `path`, returning it.
    pub fn remove_checksum(&mut self, path: &str) -> Option<InterchangeProjectChecksumRaw> {
        let Some(Value::Object(checksums)) = self.maps_mut().meta.get_mut(CHECKSUM_KEY) else {
            return None;
        };
        let removed = checksums.shift_remove(path)?;
        Some(serde_json::from_value(removed).expect("a validated checksum parses"))
    }

    /// Set the checksum of `path`.
    pub fn set_checksum(&mut self, path: &str, checksum: &InterchangeProjectChecksumRaw) {
        let checksum = serde_json::to_value(checksum).expect("a checksum serializes");
        let slot = self
            .maps_mut()
            .meta
            .entry(CHECKSUM_KEY)
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(checksums) = slot {
            checksums.insert(path.to_owned(), checksum);
        }
    }

    /// Remove every symbol of the index that `path` declares, returning
    /// them. A document without an index has none.
    pub fn remove_index(&mut self, path: &str) -> Vec<String> {
        let Some(Value::Object(index)) = self.maps_mut().meta.get_mut(INDEX_KEY) else {
            return Vec::new();
        };
        let symbols: Vec<String> = index
            .iter()
            .filter(|(_, file)| file.as_str() == Some(path))
            .map(|(symbol, _)| symbol.clone())
            .collect();
        for symbol in &symbols {
            index.shift_remove(symbol);
        }
        symbols
    }

    /// Declare `symbol` in `path`. Returns false when the document has no
    /// index.
    pub fn insert_index(&mut self, symbol: String, path: &str) -> bool {
        let Some(Value::Object(index)) = self.maps_mut().meta.get_mut(INDEX_KEY) else {
            return false;
        };
        index.insert(symbol, Value::String(path.to_owned()));
        true
    }
}

/// The array of usages of `info`, created when the document has none.
fn usages_mut(info: &mut Map<String, Value>) -> &mut Vec<Value> {
    let slot = info
        .entry(USAGE_KEY)
        .or_insert_with(|| Value::Array(Vec::new()));
    if !slot.is_array() {
        *slot = Value::Array(Vec::new());
    }
    match slot {
        Value::Array(usages) => usages,
        _ => unreachable!("the slot was made an array above"),
    }
}

/// The usage at `index` of `info`.
fn usage_object(info: &mut Map<String, Value>, index: usize) -> Option<&mut Map<String, Value>> {
    match usages_mut(info).get_mut(index) {
        Some(Value::Object(usage)) => Some(usage),
        _ => None,
    }
}

/// `usage` as the object a document holds.
fn object_of(usage: &InterchangeProjectUsageRaw) -> Option<Map<String, Value>> {
    match serde_json::to_value(usage).expect("a usage serializes") {
        Value::Object(object) => Some(object),
        _ => None,
    }
}
