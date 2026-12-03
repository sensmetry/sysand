// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

use crate::project::snapshot_testing::PutManifest as _;
use crate::{
    add::{AddError, add_json, add_toml},
    commands::{edit_testing::edit_in_memory, remove},
    model::{InterchangeProjectInfoRaw, InterchangeProjectUsageRaw},
    project::memory::InMemoryProject,
    utils::format_err,
};
use std::assert_matches;

fn do_add(
    project: &mut InMemoryProject,
    usage: &InterchangeProjectUsageRaw,
) -> Result<bool, AddError<!>> {
    let validated = usage
        .validate()
        .unwrap_or_else(|error| panic!("a valid usage: {error}"));
    edit_in_memory(
        project,
        |edit| add_toml(edit, &validated),
        |definition| add_json(definition, &validated),
    )
}

fn resource(iri: &str) -> InterchangeProjectUsageRaw {
    InterchangeProjectUsageRaw::Resource {
        resource: iri.to_owned(),
        version_constraint: None,
    }
}

fn project() -> InMemoryProject {
    InMemoryProject {
        info: Some(InterchangeProjectInfoRaw {
            name: "main".to_owned(),
            publisher: Some("publisher".to_owned()),
            description: None,
            version: "1.2.3".to_owned(),
            license: None,
            maintainer: vec![],
            topic: vec![],
            usage: vec![],
            website: None,
        }),
        meta: Some(crate::model::InterchangeProjectMetadataRaw::minimal(
            "1970-01-01T00:00:00Z".to_owned(),
        )),
        ..InMemoryProject::default()
    }
}

fn index(publisher: &str, name: &str, constraint: &str) -> InterchangeProjectUsageRaw {
    InterchangeProjectUsageRaw::Index {
        publisher: publisher.to_owned(),
        name: name.to_owned(),
        version_constraint: constraint.to_owned(),
    }
}

fn directory(dir: &str, publisher: &str, name: &str) -> InterchangeProjectUsageRaw {
    InterchangeProjectUsageRaw::Directory {
        dir: dir.to_owned(),
        publisher: publisher.to_owned(),
        name: name.to_owned(),
    }
}

fn kpar(kpar_path: &str, publisher: &str, name: &str) -> InterchangeProjectUsageRaw {
    InterchangeProjectUsageRaw::KparPath {
        kpar_path: kpar_path.to_owned(),
        publisher: publisher.to_owned(),
        name: name.to_owned(),
    }
}

fn remote_kpar(kpar_url: &str, publisher: &str, name: &str) -> InterchangeProjectUsageRaw {
    InterchangeProjectUsageRaw::RemoteKpar {
        kpar_url: kpar_url.to_owned(),
        publisher: Some(publisher.to_owned()),
        name: name.to_owned(),
    }
}

fn project_with_usage(usage: InterchangeProjectUsageRaw) -> InMemoryProject {
    let mut project = project();
    project.info.as_mut().unwrap().usage = vec![usage];
    project
}

#[test]
fn add_refuses_a_resource_that_duplicates_a_directory_usage() {
    let mut project = project_with_usage(InterchangeProjectUsageRaw::Directory {
        dir: "../my.project".to_owned(),
        publisher: "acme-labs".to_owned(),
        name: "my.project".to_owned(),
    });

    let err = do_add(&mut project, &resource("pkg:sysand/acme-labs/my.project")).unwrap_err();

    let message = format_err(err);
    assert!(
        message.contains("already declared as a directory usage"),
        "{message}"
    );
    assert_eq!(project.info.unwrap().usage.len(), 1);
}

#[test]
fn add_refuses_a_directory_that_duplicates_a_resource_usage() {
    let mut project = project_with_usage(InterchangeProjectUsageRaw::Resource {
        resource: "pkg:sysand/acme-labs/my.project".to_owned(),
        version_constraint: None,
    });

    let err = do_add(
        &mut project,
        &InterchangeProjectUsageRaw::Directory {
            dir: "../my.project".to_owned(),
            publisher: "acme-labs".to_owned(),
            name: "my.project".to_owned(),
        },
    )
    .unwrap_err();

    let message = format_err(err);
    assert!(
        message.contains("already declared as a resource usage"),
        "{message}"
    );
    assert_eq!(project.info.unwrap().usage.len(), 1);
}

#[test]
fn add_refuses_a_kpar_path_that_duplicates_a_directory_usage() {
    // Both are typed, but of different kinds, so neither merge path sees it.
    let mut project = project_with_usage(InterchangeProjectUsageRaw::Directory {
        dir: "../my.project".to_owned(),
        publisher: "acme-labs".to_owned(),
        name: "my.project".to_owned(),
    });

    let err = do_add(
        &mut project,
        &InterchangeProjectUsageRaw::KparPath {
            kpar_path: "../my.project.kpar".to_owned(),
            publisher: "acme-labs".to_owned(),
            name: "my.project".to_owned(),
        },
    )
    .unwrap_err();

    let message = format_err(err);
    assert!(message.contains("as a KPAR path usage"), "{message}");
    assert_eq!(project.info.unwrap().usage.len(), 1);
}

#[test]
fn add_allows_a_directory_usage_of_a_different_project() {
    let mut project = project_with_usage(InterchangeProjectUsageRaw::Directory {
        dir: "../my.project".to_owned(),
        publisher: "acme-labs".to_owned(),
        name: "my.project".to_owned(),
    });

    do_add(&mut project, &resource("pkg:sysand/acme-labs/other")).unwrap();

    assert_eq!(project.info.unwrap().usage.len(), 2);
}

#[test]
fn add_writes_an_index_usage_as_spelled() {
    let mut project = project();

    assert!(do_add(&mut project, &index("Acme Labs", "My Lib", "^1")).unwrap());

    assert_eq!(
        project.info.unwrap().usage,
        [index("Acme Labs", "My Lib", "^1")]
    );
}

/// A different constraint replaces the existing one, as `cargo add` does.
#[test]
fn add_replaces_the_constraint_of_a_usage_spelled_the_same() {
    let mut project = project_with_usage(index("Acme Labs", "My Lib", "^1"));

    assert!(!do_add(&mut project, &index("Acme Labs", "My Lib", "^1")).unwrap());
    assert!(do_add(&mut project, &index("Acme Labs", "My Lib", "*")).unwrap());
    assert!(do_add(&mut project, &index("Acme Labs", "My Lib", "^2")).unwrap());

    assert_eq!(
        project.info.unwrap().usage,
        [index("Acme Labs", "My Lib", "^2")]
    );
}

#[test]
fn add_replaces_the_constraint_of_a_resource_usage() {
    let constrained = |vc: &str| InterchangeProjectUsageRaw::Resource {
        resource: "urn:kpar:lib".to_owned(),
        version_constraint: Some(vc.to_owned()),
    };
    let mut project = project_with_usage(constrained("^1"));

    assert!(do_add(&mut project, &constrained("*")).unwrap());
    assert!(do_add(&mut project, &constrained("^2")).unwrap());
    // Without a constraint, the existing one is kept
    assert!(!do_add(&mut project, &resource("urn:kpar:lib")).unwrap());

    assert_eq!(project.info.unwrap().usage, [constrained("^2")]);
}

#[test]
fn add_refuses_an_index_usage_spelled_differently() {
    let mut project = project_with_usage(index("Acme Labs", "My Lib", "^1"));

    let err = do_add(&mut project, &index("acme labs", "my lib", "^1")).unwrap_err();

    assert_matches!(
        err,
        AddError::TypedUsageSpelledDifferently { kind: "an index", existing, new }
            if existing == "Acme Labs/My Lib" && new == "acme labs/my lib"
    );
    assert_eq!(project.info.unwrap().usage.len(), 1);
}

#[test]
fn add_refuses_an_index_usage_over_a_legacy_purl() {
    let mut project = project_with_usage(resource("pkg:sysand/acme-labs/my-lib"));

    let err = do_add(&mut project, &index("Acme Labs", "My Lib", "^1")).unwrap_err();

    assert_eq!(
        format_err(err),
        "`pkg:sysand/acme-labs/my-lib` is already declared as a resource usage;\n\
         remove it before adding it as an index usage"
    );
    assert_eq!(project.info.unwrap().usage.len(), 1);
}

#[test]
fn add_refuses_a_legacy_purl_over_an_index_usage() {
    let mut project = project_with_usage(index("Acme Labs", "My Lib", "^1"));

    let err = do_add(&mut project, &resource("pkg:sysand/acme-labs/my-lib")).unwrap_err();

    assert_matches!(
        err,
        AddError::DuplicateIdentifier {
            existing: "an index",
            identifier: _,
            new: _
        }
    );
}

/// Directory and KPAR usages of the same project, spelled differently and
/// from another path, are refused the way index usages are
#[test]
fn add_refuses_a_path_usage_spelled_differently() {
    for (existing, new, kind) in [
        (
            directory("lib", "Acme Labs", "My Lib"),
            directory("other", "acme labs", "my lib"),
            "a directory",
        ),
        (
            kpar("lib.kpar", "Acme Labs", "My Lib"),
            kpar("other.kpar", "acme labs", "my lib"),
            "a KPAR path",
        ),
    ] {
        let mut project = project_with_usage(existing.clone());

        let err = do_add(&mut project, &new).unwrap_err();

        assert_eq!(
            format_err(&err),
            format!(
                "`acme labs/my lib` is already declared as {kind} usage `Acme Labs/My Lib`;\n\
                 a typed usage must spell the publisher and name exactly as the project does"
            )
        );
        assert_eq!(project.info.unwrap().usage, [existing]);
    }
}

/// From the same path, the project was renamed, so the usage takes the new
/// spelling
#[test]
fn add_respells_a_path_usage_from_the_same_path() {
    let mut project = project_with_usage(directory("lib", "Acme Labs", "My Lib"));

    do_add(&mut project, &directory("lib", "acme labs", "my lib")).unwrap();

    assert_eq!(
        project.info.unwrap().usage,
        [directory("lib", "acme labs", "my lib")]
    );
}

/// A located usage already declared as given is left alone
#[test]
fn add_ignores_a_located_usage_already_present() {
    for usage in [
        directory("lib", "Acme Labs", "My Lib"),
        kpar("lib.kpar", "Acme Labs", "My Lib"),
        remote_kpar("https://example.com/lib.kpar", "Acme Labs", "My Lib"),
    ] {
        let mut project = project_with_usage(usage.clone());

        assert!(!do_add(&mut project, &usage).unwrap());
        assert_eq!(project.info.unwrap().usage, [usage]);
    }
}

/// A KPAR URL usage of the same project moves to the new URL
#[test]
fn add_moves_a_remote_kpar_usage_to_a_new_url() {
    let mut project = project_with_usage(remote_kpar(
        "https://example.com/old.kpar",
        "Acme Labs",
        "My Lib",
    ));

    assert!(
        do_add(
            &mut project,
            &remote_kpar("https://example.com/new.kpar", "Acme Labs", "My Lib"),
        )
        .unwrap()
    );

    assert_eq!(
        project.info.unwrap().usage,
        [remote_kpar(
            "https://example.com/new.kpar",
            "Acme Labs",
            "My Lib"
        )]
    );
}

/// From the same URL, the project was renamed, so the usage takes the new
/// spelling
#[test]
fn add_respells_a_remote_kpar_usage_from_the_same_url() {
    let mut project = project_with_usage(remote_kpar(
        "https://example.com/lib.kpar",
        "Acme Labs",
        "My Lib",
    ));

    assert!(
        do_add(
            &mut project,
            &remote_kpar("https://example.com/lib.kpar", "acme labs", "my lib"),
        )
        .unwrap()
    );

    assert_eq!(
        project.info.unwrap().usage,
        [remote_kpar(
            "https://example.com/lib.kpar",
            "acme labs",
            "my lib"
        )]
    );
}

mod spell_index_usage {
    use std::{assert_matches, collections::HashMap};

    use crate::{
        add::{IndexSpellingError, spell_index_usage},
        env::memory::MemoryStorageEnvironment,
        model::InterchangeProjectInfoRaw,
        project::{memory::InMemoryProject, utils::Identifier},
    };

    fn installed(publisher: &str, version: &str) -> InMemoryProject {
        InMemoryProject {
            info: Some(InterchangeProjectInfoRaw {
                name: "My Lib".to_owned(),
                publisher: Some(publisher.to_owned()),
                description: None,
                version: version.to_owned(),
                license: None,
                maintainer: vec![],
                topic: vec![],
                usage: vec![],
                website: None,
            }),
            meta: Some(crate::model::InterchangeProjectMetadataRaw::minimal(
                "1970-01-01T00:00:00Z".to_owned(),
            )),
            ..InMemoryProject::default()
        }
    }

    fn env(versions: Vec<(&str, InMemoryProject)>) -> MemoryStorageEnvironment<InMemoryProject> {
        MemoryStorageEnvironment {
            projects: HashMap::from([(
                Identifier::from_spelling("acme-labs", "my-lib").into_string(),
                versions
                    .into_iter()
                    .map(|(version, project)| (version.parse().unwrap(), project))
                    .collect(),
            )]),
        }
    }

    /// The installed spelling, whatever version and constraint
    #[test]
    fn takes_the_installed_spelling() {
        let env = env(vec![("2.0.0", installed("ACME Labs", "2.0.0"))]);
        assert_eq!(
            spell_index_usage(
                Some(&env),
                &crate::model::IndexPublisher::parse("acme-labs".to_owned()).unwrap(),
                &crate::model::IndexName::parse("my-lib".to_owned()).unwrap()
            )
            .unwrap(),
            (
                crate::model::IndexPublisher::parse("ACME Labs".to_owned()).unwrap(),
                crate::model::IndexName::parse("My Lib".to_owned()).unwrap()
            )
        );
        assert_matches!(
            spell_index_usage(Some(&env), &crate::model::IndexPublisher::parse("Acme Labs".to_owned()).unwrap(), &crate::model::IndexName::parse("My Lib".to_owned()).unwrap()),
            Err(IndexSpellingError::Misspelled { spelling, usage: _, version: _ }) if spelling == "ACME Labs/My Lib"
        );
    }

    /// A project installed under the usage's identifier that declares another
    /// identity is refused, whether or not the usage is normalized
    #[test]
    fn refuses_a_project_that_declares_another_identity() {
        let env = env(vec![("1.0.0", installed("Globex", "1.0.0"))]);
        for (publisher, name) in [("acme-labs", "my-lib"), ("ACME Labs", "My Lib")] {
            assert_matches!(
                spell_index_usage(
                    Some(&env),
                    &crate::model::IndexPublisher::parse(publisher.to_owned()).unwrap(),
                    &crate::model::IndexName::parse(name.to_owned()).unwrap()
                ),
                Err(IndexSpellingError::OtherProject { spelling, usage: _, version: _ })
                    if spelling == "Globex/My Lib"
            );
        }
    }

    #[test]
    fn fails_without_project_information() {
        let env = env(vec![("1.0.0", InMemoryProject::default())]);
        assert_matches!(
            spell_index_usage(Some(&env), &crate::model::IndexPublisher::parse("acme-labs".to_owned()).unwrap(), &crate::model::IndexName::parse("my-lib".to_owned()).unwrap()),
            Err(IndexSpellingError::MissingInfo { version, usage: _ }) if version == semver::Version::new(1, 0, 0)
        );
    }

    #[test]
    fn fails_when_not_installed() {
        let env = env(vec![]);
        assert_matches!(
            spell_index_usage(
                Some(&env),
                &crate::model::IndexPublisher::parse("acme-labs".to_owned()).unwrap(),
                &crate::model::IndexName::parse("my-lib".to_owned()).unwrap()
            ),
            Err(IndexSpellingError::NotInstalled {
                normalized: true,
                usage: _
            })
        );
        assert_matches!(
            spell_index_usage::<MemoryStorageEnvironment<InMemoryProject>>(
                None,
                &crate::model::IndexPublisher::parse("Acme Labs".to_owned()).unwrap(),
                &crate::model::IndexName::parse("My Lib".to_owned()).unwrap()
            ),
            Err(IndexSpellingError::NotInstalled {
                normalized: false,
                usage: _
            })
        );
    }
}

mod index_usage_to_add {
    use std::assert_matches;

    use semver::VersionReq;

    use super::index;
    use crate::{
        add::{AddError, IndexUsageToAdd, index_usage_to_add},
        model::InterchangeProjectUsageRaw,
    };

    fn to_add(
        usages: &[InterchangeProjectUsageRaw],
        spelling: (&str, &str),
        constraint: Option<&str>,
    ) -> Result<IndexUsageToAdd, AddError<!>> {
        let (publisher, name) =
            crate::model::parse_index_usage_spelling(spelling.0, spelling.1).unwrap();
        let usages: Vec<_> = usages
            .iter()
            .map(|usage| usage.validate().unwrap())
            .collect();
        index_usage_to_add(
            &usages,
            publisher,
            name,
            constraint.map(|c| VersionReq::parse(c).unwrap()),
        )
    }

    #[test]
    fn a_project_not_declared_is_new() {
        assert_eq!(
            to_add(&[], ("acme-labs", "my-lib"), None).unwrap(),
            IndexUsageToAdd::New {
                publisher: crate::model::IndexPublisher::parse("acme-labs".to_owned()).unwrap(),
                name: crate::model::IndexName::parse("my-lib".to_owned()).unwrap(),
                version_constraint: None,
                normalized: true,
            }
        );
        assert_matches!(
            to_add(&[], ("Acme Labs", "My Lib"), Some("^1")),
            Ok(IndexUsageToAdd::New {
                normalized: false,
                publisher: _,
                name: _,
                version_constraint: _
            })
        );
    }

    #[test]
    fn a_declared_usage_without_a_constraint_is_already_present() {
        let declared = [index("Acme Labs", "My Lib", "^1")];
        for spelling in [("Acme Labs", "My Lib"), ("acme-labs", "my-lib")] {
            assert_eq!(
                to_add(&declared, spelling, None).unwrap(),
                IndexUsageToAdd::AlreadyPresent
            );
        }
    }

    /// With a constraint, the usage is spelled as declared, also when given
    /// normalized
    #[test]
    fn a_declared_usage_with_a_constraint_is_ready_spelled_as_declared() {
        let declared = [index("Acme Labs", "My Lib", "^1")];
        for spelling in [("Acme Labs", "My Lib"), ("acme-labs", "my-lib")] {
            assert_eq!(
                to_add(&declared, spelling, Some("^2")).unwrap(),
                IndexUsageToAdd::Ready(index("Acme Labs", "My Lib", "^2").validate().unwrap())
            );
        }
    }

    #[test]
    fn another_spelling_of_a_declared_usage_is_refused() {
        let declared = [index("Acme Labs", "My Lib", "^1")];
        for constraint in [None, Some("^2")] {
            assert_matches!(
                to_add(&declared, ("ACME Labs", "My Lib"), constraint),
                Err(AddError::TypedUsageSpelledDifferently { kind: "an index", existing, new })
                    if existing == "Acme Labs/My Lib" && new == "ACME Labs/My Lib"
            );
        }
    }

    #[test]
    fn a_project_declared_as_another_kind_is_refused() {
        let declared = [InterchangeProjectUsageRaw::Directory {
            dir: "lib".to_owned(),
            publisher: "Acme Labs".to_owned(),
            name: "My Lib".to_owned(),
        }];
        assert_matches!(
            to_add(&declared, ("Acme Labs", "My Lib"), Some("^1")),
            Err(AddError::DuplicateIdentifier {
                existing: "a directory",
                new: "an index",
                identifier: _
            })
        );
    }

    #[test]
    fn a_spelling_no_index_usage_can_have_is_refused() {
        assert_matches!(
            crate::model::parse_index_usage_spelling("A", "My Lib"),
            Err(
                crate::model::InterchangeProjectValidationError::InvalidIndexUsagePublisher {
                    publisher: _,
                    name: _
                }
            )
        );
    }
}

// --- `model.toml` projects --------------------------------------------

const TOML_MANIFEST: &str = r#"manifest-version = "1.0"

[project]
publisher = "acme"
name = "app"
version = "1.0.0"
sources = []
metamodel = "https://www.omg.org/spec/SysML/20250201"
# the things we depend on
[[inline-usages]]
publisher = "acme"
name = "lib"
version = "^1"
"#;

fn toml_project() -> InMemoryProject {
    let mut project = InMemoryProject::default();
    project
        .put_manifest_document(&TOML_MANIFEST.parse().expect("a manifest"), false)
        .expect("stores a manifest");
    project
}

fn index_usage(project: &str, constraint: &str) -> InterchangeProjectUsageRaw {
    InterchangeProjectUsageRaw::Index {
        publisher: "acme".to_owned(),
        name: project.to_owned(),
        version_constraint: constraint.to_owned(),
    }
}

#[test]
fn adding_an_index_usage_appends_an_entry() {
    let mut project = toml_project();

    assert!(do_add(&mut project, &index_usage("other", "^2")).expect("a new usage"));

    let manifest = project.model_toml_text().expect("a manifest");
    assert!(manifest.contains("name = \"other\""));
    assert!(manifest.contains("version = \"^2\""));
    // The comment that introduces the array is still there.
    assert!(manifest.contains("# the things we depend on"));
}

#[test]
fn adding_a_duplicate_is_not_an_error() {
    // `false` means the usage was already there and nothing was written.
    let mut project = toml_project();

    assert!(!do_add(&mut project, &index_usage("lib", "^1")).expect("already present"));
}

#[test]
fn adding_a_different_constraint_sets_it() {
    let mut project = toml_project();

    assert!(do_add(&mut project, &index_usage("lib", "^2")).expect("the constraint changes"));

    let manifest = project.model_toml_text().expect("a manifest");
    assert!(manifest.contains("version = \"^2\""));
    assert!(!manifest.contains("version = \"^1\""));
}

#[test]
fn adding_a_resource_usage_is_refused() {
    let mut project = toml_project();

    for resource in ["urn:kpar:something", "pkg:sysand/acme/other"] {
        let error = do_add(
            &mut project,
            &InterchangeProjectUsageRaw::Resource {
                resource: resource.to_owned(),
                version_constraint: Some("^1".to_owned()),
            },
        )
        .expect_err("no manifest form");
        assert!(
            error
                .to_string()
                .contains("cannot declare a resource usage")
        );
    }
}

#[test]
fn adding_a_directory_usage_appends_a_dir_entry() {
    let mut project = toml_project();

    assert!(
        do_add(
            &mut project,
            &InterchangeProjectUsageRaw::Directory {
                dir: "../other".to_owned(),
                publisher: "acme".to_owned(),
                name: "other".to_owned(),
            }
        )
        .expect("a dir usage")
    );

    assert!(
        project
            .model_toml_text()
            .expect("a manifest")
            .contains("dir = \"../other\"")
    );
}

#[test]
fn removing_a_usage_takes_its_entry() {
    let mut project = toml_project();

    remove::remove_in_memory(
        &mut project,
        crate::model::UsageRef::Resource(fluent_uri::Iri::parse("pkg:sysand/acme/lib").unwrap()),
    )
    .expect("a declared usage");

    assert!(
        !project
            .model_toml_text()
            .expect("a manifest")
            .contains("name = \"lib\"")
    );
}

#[test]
fn removing_a_dir_entry_by_identity() {
    // The json arm needs `experimental remove` for a typed usage; a
    // manifest entry is matched by its identity whatever kind it is.
    let mut project = toml_project();
    do_add(
        &mut project,
        &InterchangeProjectUsageRaw::Directory {
            dir: "../other".to_owned(),
            publisher: "acme".to_owned(),
            name: "other".to_owned(),
        },
    )
    .expect("a dir usage");

    remove::remove_in_memory(
        &mut project,
        crate::model::UsageRef::Resource(fluent_uri::Iri::parse("pkg:sysand/acme/other").unwrap()),
    )
    .expect("a dir entry is removed by identity");

    assert!(
        !project
            .model_toml_text()
            .expect("a manifest")
            .contains("../other")
    );
}

#[test]
fn removing_an_iri_that_is_not_a_purl_is_refused() {
    let mut project = toml_project();

    remove::remove_in_memory(
        &mut project,
        crate::model::UsageRef::Resource(fluent_uri::Iri::parse("urn:kpar:something").unwrap()),
    )
    .expect_err("not a project name");
}

// ---------------------------- the spelling an index usage is written with
