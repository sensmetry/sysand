// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

use fluent_uri::Iri;
use serde::{Deserialize, Serialize};
use toml_edit::{InlineTable, Value};
use typed_path::{Utf8UnixPath, Utf8UnixPathBuf};

use crate::index_location::IndexSource;
use crate::paths::{PathKind, UnixPathError, parse_unix_path};
use crate::project::utils::serialize_unix_path;

#[cfg(feature = "filesystem")]
pub mod local_fs;

// TODO: validate IRIs
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    #[serde(rename = "index", skip_serializing_if = "Vec::is_empty", default)]
    pub indexes: Vec<Index>,
    #[serde(rename = "project", skip_serializing_if = "Vec::is_empty", default)]
    pub projects: Vec<ConfigProject>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigProject {
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub identifiers: Vec<Iri<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub sources: Vec<OverrideSource>,
}

/// A project source. Local paths follow the usage path rule: relative, no
/// `.` component, `..` only as leading components, and no trailing slash on
/// a file.
#[derive(Clone, Eq, Debug, Deserialize, Ord, PartialEq, PartialOrd, Serialize)]
// Serde reports any error raised inside a variant of an untagged enum as
// `data did not match any variant`, so the local paths are validated in the
// conversion from `OverrideSourceRaw`, which keeps the specific error.
#[serde(untagged, try_from = "OverrideSourceRaw")]
pub enum OverrideSource {
    // Path must be a Unix path relative to workspace root
    Editable {
        #[serde(serialize_with = "serialize_unix_path")]
        editable: Utf8UnixPathBuf,
    },
    // Path must be a Unix path relative to workspace root
    LocalSrc {
        #[serde(serialize_with = "serialize_unix_path")]
        src_path: Utf8UnixPathBuf,
    },
    // Path must be a Unix path relative to workspace root
    LocalKpar {
        #[serde(serialize_with = "serialize_unix_path")]
        kpar_path: Utf8UnixPathBuf,
    },
    RemoteKpar {
        remote_kpar: Iri<String>,
    },
    RemoteSrc {
        remote_src: Iri<String>,
    },
    RemoteGit {
        remote_git: Iri<String>,
    },
}

/// The shape of an [`OverrideSource`] in TOML, before its local path is
/// validated.
#[derive(Deserialize)]
#[serde(untagged)]
enum OverrideSourceRaw {
    Editable { editable: String },
    LocalSrc { src_path: String },
    LocalKpar { kpar_path: String },
    RemoteKpar { remote_kpar: Iri<String> },
    RemoteSrc { remote_src: Iri<String> },
    RemoteGit { remote_git: Iri<String> },
}

impl TryFrom<OverrideSourceRaw> for OverrideSource {
    type Error = UnixPathError;

    fn try_from(raw: OverrideSourceRaw) -> Result<Self, Self::Error> {
        let local = |path: &str, kind| parse_unix_path(path, kind).map(Utf8UnixPath::to_path_buf);
        Ok(match raw {
            OverrideSourceRaw::Editable { editable } => Self::Editable {
                editable: local(&editable, PathKind::Directory)?,
            },
            OverrideSourceRaw::LocalSrc { src_path } => Self::LocalSrc {
                src_path: local(&src_path, PathKind::Directory)?,
            },
            OverrideSourceRaw::LocalKpar { kpar_path } => Self::LocalKpar {
                kpar_path: local(&kpar_path, PathKind::File)?,
            },
            OverrideSourceRaw::RemoteKpar { remote_kpar } => Self::RemoteKpar { remote_kpar },
            OverrideSourceRaw::RemoteSrc { remote_src } => Self::RemoteSrc { remote_src },
            OverrideSourceRaw::RemoteGit { remote_git } => Self::RemoteGit { remote_git },
        })
    }
}

impl OverrideSource {
    pub fn to_toml(&self) -> InlineTable {
        let mut table = InlineTable::new();
        match self {
            Self::Editable { editable } => {
                debug_assert!(
                    editable.is_relative(),
                    "editable project path is absolute: `{editable}`"
                );
                table.insert("editable", Value::from(editable.as_str()));
            }
            Self::LocalKpar { kpar_path } => {
                table.insert("kpar_path", Value::from(kpar_path.as_str()));
            }
            Self::LocalSrc { src_path } => {
                table.insert("src_path", Value::from(src_path.as_str()));
            }
            Self::RemoteGit { remote_git } => {
                table.insert("remote_git", Value::from(remote_git.as_str()));
            }
            Self::RemoteKpar { remote_kpar } => {
                table.insert("remote_kpar", Value::from(remote_kpar.as_str()));
            }
            Self::RemoteSrc { remote_src } => {
                table.insert("remote_src", Value::from(remote_src.as_str()));
            }
        }
        table
    }
}

impl Config {
    pub fn merge(&mut self, config: Self) {
        let Self {
            mut indexes,
            mut projects,
        } = config;
        self.indexes.append(&mut indexes);
        self.projects.append(&mut projects);
    }

    pub fn index_urls(
        &self,
        index_urls: Vec<IndexSource>,
        default_urls: Vec<IndexSource>,
        default_override_urls: Vec<IndexSource>,
    ) -> Vec<IndexSource> {
        if default_override_urls.is_empty() {
            self.index_urls_no_default_override(index_urls, default_urls)
        } else {
            self.index_urls_with_default_override(index_urls, default_override_urls)
        }
    }

    /// Locations of the indexes marked `default = true`, in configuration
    /// order
    pub fn default_index_locations(&self) -> Vec<IndexSource> {
        self.indexes
            .iter()
            .filter(|i| i.default.unwrap_or(false))
            .map(|i| i.url.clone())
            .collect()
    }

    fn index_urls_no_default_override(
        &self,
        index_urls: Vec<IndexSource>,
        default_urls: Vec<IndexSource>,
    ) -> Vec<IndexSource> {
        let mut indexes = self.indexes.clone();

        indexes.sort_by_key(|i| i.default.unwrap_or(false));

        let has_default = indexes
            .last()
            .and_then(|index| index.default)
            .unwrap_or(false);

        let end = if has_default { vec![] } else { default_urls };

        index_urls
            .into_iter()
            .chain(indexes.into_iter().map(|i| i.url))
            .chain(end)
            .collect()
    }

    fn index_urls_with_default_override(
        &self,
        index_urls: Vec<IndexSource>,
        default_urls: Vec<IndexSource>,
    ) -> Vec<IndexSource> {
        index_urls
            .into_iter()
            .chain(
                self.indexes
                    .iter()
                    .filter(|i| !i.default.unwrap_or(false))
                    .map(|i| i.url.clone()),
            )
            .chain(default_urls)
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    name: Option<String>,
    url: IndexSource,
    default: Option<bool>,
}

impl Index {
    pub fn new_url(url: IndexSource) -> Self {
        Self {
            name: None,
            url,
            default: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Copy)]
pub enum AuthSource {
    EnvVar,
    Keyring,
}

#[cfg(test)]
#[path = "./mod_tests.rs"]
mod tests;
