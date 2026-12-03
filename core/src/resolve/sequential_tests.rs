// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

use std::collections::HashMap;

use fluent_uri::Iri;
use indexmap::IndexMap;

use crate::{
    model::{InterchangeProjectInfoRaw, InterchangeProjectMetadataRaw},
    project::{ProjectRead as _, memory::InMemoryProject, utils::Identifier},
    resolve::{
        ResolutionInfo, ResolutionOutcome, ResolveRead,
        memory::{AcceptAll, MemoryResolver},
        sequential::SequentialResolver,
    },
};

fn mock_project<S: AsRef<str>, T: AsRef<str>, V: AsRef<str>>(
    uri: S,
    name: T,
    version: V,
) -> (Iri<String>, InMemoryProject) {
    (
        Iri::parse(uri.as_ref().to_owned()).unwrap(),
        InMemoryProject {
            info: Some(InterchangeProjectInfoRaw {
                name: name.as_ref().to_owned(),
                publisher: None,
                description: None,
                version: version.as_ref().to_owned(),
                license: None,
                maintainer: vec![],
                website: None,
                topic: vec![],
                usage: vec![],
            }),
            meta: Some(InterchangeProjectMetadataRaw {
                index: Some(IndexMap::default()),
                root: None,
                exports: None,
                created: crate::model::format_created_now(),
                metamodel: None,
                includes_derived: None,
                includes_implied: None,
                checksum: Some(IndexMap::default()),
            }),
            files: HashMap::default(),
            model_toml: None,
            nominal_sources: vec![],
            source_may_offer_multiple_versions: false,
        },
    )
}

fn mock_iri_resolver<I: IntoIterator<Item = (Iri<String>, InMemoryProject)>>(
    projects: I,
) -> MemoryResolver<AcceptAll, InMemoryProject> {
    MemoryResolver {
        iri_predicate: AcceptAll {},
        projects: HashMap::from_iter(
            projects
                .into_iter()
                .map(|(k, v)| (Identifier::from_iri_owned(k), vec![v])),
        ),
    }
}

fn expect_to_resolve_iri<R: ResolveRead>(resolver: &R, uri: &str) -> Vec<R::ProjectStorage> {
    let uri = ResolutionInfo::iri(Iri::parse(uri).unwrap().into());
    let resolved = resolver.resolve_read(&uri).unwrap();

    let foo_projects: Result<Vec<_>, _> =
        if let ResolutionOutcome::Resolved(foo_projects) = resolved {
            foo_projects.into_iter().collect()
        } else {
            panic!("expected foo to resolve")
        };

    foo_projects.unwrap()
}

#[test]
fn resolution_preference() {
    let resolver_1 = mock_iri_resolver([
        mock_project("urn:kpar:foo", "foo", "1.2.3"),
        mock_project("urn:kpar:bar", "bar", "1.2.3"),
    ]);

    let resolver_2 = mock_iri_resolver([
        mock_project("urn:kpar:bar", "bar", "3.2.1"),
        mock_project("urn:kpar:baz", "baz", "3.2.1"),
    ]);

    let resolver = SequentialResolver::new([resolver_1, resolver_2]);

    let foos = expect_to_resolve_iri(&resolver, "urn:kpar:foo");

    assert_eq!(foos.len(), 1);
    assert_eq!(
        foos[0]
            .version_and_usage()
            .unwrap()
            .map(|read| read.version.to_string()),
        Some("1.2.3".to_owned())
    );

    let bars = expect_to_resolve_iri(&resolver, "urn:kpar:bar");

    assert_eq!(bars.len(), 2);
    assert_eq!(
        bars[0]
            .version_and_usage()
            .unwrap()
            .map(|read| read.version.to_string()),
        Some("1.2.3".to_owned())
    );
    assert_eq!(
        bars[1]
            .version_and_usage()
            .unwrap()
            .map(|read| read.version.to_string()),
        Some("3.2.1".to_owned())
    );

    let bazs = expect_to_resolve_iri(&resolver, "urn:kpar:baz");

    assert_eq!(bazs.len(), 1);
    assert_eq!(
        bazs[0]
            .version_and_usage()
            .unwrap()
            .map(|read| read.version.to_string()),
        Some("3.2.1".to_owned())
    );
}
