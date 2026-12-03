// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

//! A parsed `model.toml` as the readers see it: every value one of a few
//! kinds, with the byte span of each key and value.
//!
//! The document is a [`toml_edit::Document`], which keeps the spans of what
//! it parsed and becomes the document an editor changes in place without
//! being parsed again. Standard tables and inline tables are one kind
//! here, as are arrays and arrays of tables, because a manifest is read
//! the same whichever way it is written.

use std::ops::Range;

use toml_edit::{Document, Item, TableLike, Value};

/// One value of a document, with the span it is written at.
#[derive(Clone, Debug)]
pub struct Spanned<'a> {
    node: Node<'a>,
    span: Range<usize>,
}

/// What a value is.
#[derive(Clone, Debug)]
pub enum Node<'a> {
    String(&'a str),
    Integer(i64),
    Float(f64),
    Boolean(bool),
    Datetime(toml_edit::Datetime),
    Array(Vec<Spanned<'a>>),
    Table(TableView<'a>),
}

impl<'a> Spanned<'a> {
    pub fn get_ref(&self) -> &Node<'a> {
        &self.node
    }

    pub fn span(&self) -> Range<usize> {
        self.span.clone()
    }

    fn of_item(item: &'a Item) -> Option<Self> {
        match item {
            Item::None => None,
            Item::Value(value) => Some(Self::of_value(value)),
            Item::Table(table) => Some(Self {
                node: Node::Table(TableView(table)),
                span: table.span().unwrap_or_default(),
            }),
            Item::ArrayOfTables(tables) => Some(Self {
                node: Node::Array(
                    tables
                        .iter()
                        .map(|table| Self {
                            node: Node::Table(TableView(table)),
                            span: table.span().unwrap_or_default(),
                        })
                        .collect(),
                ),
                span: tables.span().unwrap_or_default(),
            }),
        }
    }

    fn of_value(value: &'a Value) -> Self {
        let node = match value {
            Value::String(text) => Node::String(text.value().as_str()),
            Value::Integer(integer) => Node::Integer(*integer.value()),
            Value::Float(float) => Node::Float(*float.value()),
            Value::Boolean(flag) => Node::Boolean(*flag.value()),
            Value::Datetime(datetime) => Node::Datetime(*datetime.value()),
            Value::Array(elements) => Node::Array(elements.iter().map(Self::of_value).collect()),
            Value::InlineTable(table) => Node::Table(TableView(table)),
        };
        Self {
            node,
            span: value.span().unwrap_or_default(),
        }
    }
}

impl Node<'_> {
    /// How a message names the kind of this value.
    pub fn type_str(&self) -> &'static str {
        match self {
            Self::String(_) => "string",
            Self::Integer(_) => "integer",
            Self::Float(_) => "float",
            Self::Boolean(_) => "boolean",
            Self::Datetime(_) => "datetime",
            Self::Array(_) => "array",
            Self::Table(_) => "table",
        }
    }
}

/// A table of a document, standard or inline.
#[derive(Clone, Copy)]
pub struct TableView<'a>(&'a dyn TableLike);

impl std::fmt::Debug for TableView<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map()
            .entries(self.0.iter().map(|(key, _)| (key, ())))
            .finish()
    }
}

/// A key of a table, with the span it is written at.
#[derive(Clone, Copy, Debug)]
pub struct KeyView<'a> {
    name: &'a str,
    span: Option<&'a toml_edit::Key>,
}

impl<'a> KeyView<'a> {
    pub fn get_ref(&self) -> &'a str {
        self.name
    }

    pub fn span(&self) -> Range<usize> {
        self.span.and_then(toml_edit::Key::span).unwrap_or_default()
    }
}

impl<'a> TableView<'a> {
    /// `table`, a standard table.
    pub fn of_table(table: &'a toml_edit::Table) -> Self {
        Self(table)
    }

    /// The root table of `document`.
    pub fn root(document: &'a Document<String>) -> Self {
        Self(document.as_table())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    pub fn get(&self, key: &str) -> Option<Spanned<'a>> {
        let table: &'a dyn TableLike = self.0;
        Spanned::of_item(table.get(key)?)
    }

    pub fn get_key_value(&self, key: &str) -> Option<(KeyView<'a>, Spanned<'a>)> {
        let table: &'a dyn TableLike = self.0;
        let (name, item) = table.get_key_value(key)?;
        Some((
            KeyView {
                name: name.get(),
                span: Some(name),
            },
            Spanned::of_item(item)?,
        ))
    }

    /// The keys, in the order the file writes them.
    pub fn keys(&self) -> impl Iterator<Item = KeyView<'a>> {
        let table: &'a dyn TableLike = self.0;
        table
            .iter()
            .filter(|(_, item)| !item.is_none())
            .map(move |(name, _)| KeyView {
                name,
                span: table.key(name),
            })
    }

    /// The entries, in the order the file writes them.
    pub fn iter(&self) -> impl Iterator<Item = (KeyView<'a>, Spanned<'a>)> {
        let table: &'a dyn TableLike = self.0;
        table.iter().filter_map(move |(name, item)| {
            Some((
                KeyView {
                    name,
                    span: table.key(name),
                },
                Spanned::of_item(item)?,
            ))
        })
    }
}
