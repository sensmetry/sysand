// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

use std::{assert_matches, collections::HashMap};

use fluent_uri::Iri;
use indexmap::IndexMap;
use semver::{Version, VersionReq};

use super::{VersionListing, do_versions};
use crate::{
    info::InfoError,
    model::{
        IndexName, IndexPublisher, InterchangeProjectInfoRaw, InterchangeProjectMetadataRaw,
        InterchangeProjectUsage,
    },
    project::{memory::InMemoryProject, utils::Identifier},
    resolve::{
        ResolutionInfo,
        memory::{AcceptAll, MemoryResolver},
    },
};

const IRI: &str = "urn:kpar:listed";

fn project(version: &str) -> InMemoryProject {
    InMemoryProject {
        info: Some(InterchangeProjectInfoRaw {
            name: "listed".to_owned(),
            publisher: None,
            description: None,
            version: version.to_owned(),
            license: None,
            maintainer: vec![],
            website: None,
            topic: vec![],
            usage: vec![],
        }),
        meta: Some(InterchangeProjectMetadataRaw {
            index: Some(IndexMap::new()),
            root: None,
            exports: None,
            created: "2026-01-01T00:00:00Z".to_owned(),
            metamodel: None,
            includes_derived: None,
            includes_implied: None,
            checksum: None,
        }),
        files: HashMap::new(),
        model_toml: None,
        nominal_sources: vec![],
        source_may_offer_multiple_versions: false,
    }
}

fn resolver(candidates: Vec<InMemoryProject>) -> MemoryResolver<AcceptAll, InMemoryProject> {
    MemoryResolver::from_iter([(Identifier::from_iri_unchecked_str(IRI), candidates)])
}

fn iri() -> ResolutionInfo {
    ResolutionInfo::iri(Iri::parse(IRI).unwrap().into())
}

fn v(s: &str) -> Version {
    Version::parse(s).unwrap()
}

#[test]
fn lists_distinct_semver_versions_highest_first() {
    let resolver = resolver(vec![project("0.10.3"), project("1.2.3"), project("0.10.3")]);

    let listing = do_versions(iri(), &resolver).unwrap();

    assert_eq!(
        listing,
        VersionListing {
            versions: vec![v("1.2.3"), v("0.10.3")],
            ignored: vec![],
        }
    );
}

#[test]
fn only_non_semver_versions_is_unreadable() {
    let resolver = resolver(vec![project("nightly"), project("latest")]);

    let error = do_versions(iri(), &resolver).unwrap_err();

    assert_matches!(error, InfoError::NoReadableProject { usage: _, reasons } if reasons.len() == 2);
}

#[test]
fn candidates_without_a_version_are_skipped() {
    let resolver = resolver(vec![InMemoryProject::default(), project("1.0.0")]);

    let listing = do_versions(iri(), &resolver).unwrap();

    assert_eq!(listing.versions, vec![v("1.0.0")]);
    assert_eq!(listing.ignored, Vec::<String>::new());
}

/// When no candidate declares a version, the error says so for each.
#[test]
fn nothing_usable_is_no_readable_project() {
    let resolver = resolver(vec![InMemoryProject::default()]);

    assert_matches!(
        do_versions(iri(), &resolver).unwrap_err(),
        InfoError::NoReadableProject { usage: _, reasons }
            if reasons == ["a project was found that declares no version"]
    );
}

#[test]
fn unknown_iri_is_not_found() {
    let resolver = resolver(vec![project("1.0.0")]);
    let other: Iri<String> = Iri::parse("urn:kpar:other").unwrap().into();

    assert_matches!(
        do_versions(ResolutionInfo::iri(other), &resolver).unwrap_err(),
        InfoError::NotFound {
            usage: _,
            reason: _
        }
    );
}

#[test]
fn index_usage_lists_the_versions_of_its_project() {
    let publisher = IndexPublisher::parse("acme").unwrap();
    let name = IndexName::parse("listed").unwrap();
    let resolver = MemoryResolver::<AcceptAll, InMemoryProject>::from_iter([(
        Identifier::from_index(&publisher, &name),
        vec![project("1.0.0"), project("2.0.0")],
    )]);
    let resolve = ResolutionInfo::new(
        InterchangeProjectUsage::Index {
            publisher,
            name,
            version_constraint: VersionReq::parse("=1.0.0").unwrap(),
        },
        None,
    );

    let listing = do_versions(resolve, &resolver).unwrap();

    assert_eq!(listing.versions, vec![v("2.0.0"), v("1.0.0")]);
}
