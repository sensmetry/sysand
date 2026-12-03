// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

//! A `model.toml` read as TOML, and the positions its diagnostics point
//! at.
//!
//! [`Source::read`] parses the text into a [`Document`]: every key and
//! every value carries its own byte span, so a reader holds the span of
//! whatever it is looking at and nothing is indexed up front. A span becomes a [`Position`]
//! (a file, a line and a column) only when a diagnostic needs one, through
//! [`Source::position`].

use std::ops::Range;

use toml_edit::Document;

use crate::manifest::diagnostics::{Diagnostic, Position};

/// A file read as TOML, under the name its messages call it by.
///
/// The only thing that turns a byte span into a [`Position`]: every span
/// it turns is one that parsing its own text produced, so a span always
/// falls on a character of the text it is measured against.
///
/// A document that is edited in memory has no text its spans refer to; its
/// source has none either, and its diagnostics carry no position.
#[derive(Clone, Debug)]
pub struct Source<'a> {
    file: &'a str,
    text: Option<&'a str>,
}

impl<'a> Source<'a> {
    pub fn new(file: &'a str, text: &'a str) -> Self {
        Self {
            file,
            text: Some(text),
        }
    }

    /// The source of a document that is not read from a file.
    pub fn of_document(file: &'a str) -> Self {
        Self { file, text: None }
    }

    pub fn file(&self) -> &'a str {
        self.file
    }

    /// The document, every key and value with its span.
    ///
    /// The `Err` is the one failure that stops a read before any rule of
    /// the manifest runs: the file is not TOML at all.
    pub fn read(&self) -> Result<Document<String>, Diagnostic> {
        Document::parse(self.text.unwrap_or_default().to_owned())
            .map_err(|error| self.syntax_error(&error, error.span()))
    }

    /// The text of a span, exactly as the file writes it.
    pub fn spelled(&self, span: Range<usize>) -> Option<&'a str> {
        self.text.map(|text| &text[span])
    }

    /// The start of the file: the empty span at byte 0, line 1, column 1.
    ///
    /// What a diagnostic about the file as a whole points at. The empty
    /// span makes such a diagnostic sort first, as
    /// [`crate::manifest::diagnostics::Diagnostics::sort_by_position`]
    /// orders by span start.
    pub fn start(&self) -> Option<Position> {
        self.position(0..0)
    }

    /// The position of `span.start`: its 1-based line and character
    /// column. `None` when there is no text the span refers to.
    pub fn position(&self, span: Range<usize>) -> Option<Position> {
        let text = self.text?;
        assert!(
            text.is_char_boundary(span.start),
            "offset {} is not a character boundary of the text it was parsed from",
            span.start
        );
        let before = &text[..span.start];
        let line = before.bytes().filter(|byte| *byte == b'\n').count() + 1;
        let column = before
            .rsplit_once('\n')
            .map_or(before, |(_, last)| last)
            .chars()
            .count()
            + 1;
        Some(Position {
            line,
            column,
            span: Some(span),
        })
    }

    /// A file that is not TOML at all, said the same way wherever it is
    /// found.
    fn syntax_error(
        &self,
        error: &impl std::fmt::Display,
        span: Option<Range<usize>>,
    ) -> Diagnostic {
        Diagnostic::error(format!("`{}` is not valid TOML: {error}", self.file))
            .at_opt(span.and_then(|span| self.position(span)))
    }
}

#[cfg(test)]
#[path = "./spans_tests.rs"]
mod tests;
