// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

use std::assert_matches;

use fluent_uri::Iri;
use indexmap::IndexMap;

use crate::symbols::Language;

use crate::{
    manifest::diagnostics::{Diagnostics, Validated},
    model::{
        InterchangeProjectInfoPartial, InterchangeProjectInfoRaw,
        InterchangeProjectMetadataPartial, InterchangeProjectMetadataRaw,
        InterchangeProjectValidationError, KERML_SPEC_PREFIX, KnownMetamodel, Metamodel,
        MetamodelFamily, MetamodelParseError, MetamodelRelease, OmgStdlibIri,
        PROJECT_FIELD_MAX_LEN, ProjectName, ProjectPublisher, SYSML_SPEC_PREFIX, SpecKind,
        project_hash_hex,
    },
    utils::lowercase_hex,
};

fn digest(hex: &str) -> crate::utils::Sha256HexDigest {
    crate::utils::Sha256HexDigest::parse(hex.to_owned()).unwrap()
}

#[test]
fn str_hash_agrees_with_shell() {
    // cat <(echo -n "foobar") <(echo -n "bazbum") | sha256sum | cut -f 1 -d ' '
    // ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^_ just a fancy way to write echo -n "foobarbazbum"
    //                                              as if concatenated from two separate files
    assert_eq!(
        lowercase_hex(super::project_hash_str("foobar", "bazbum")),
        "e6e2e042d1d461877c7e79cc890af5de00f603739c17486dc1464acfc0f77797"
    );
}

#[test]
fn json_hash_agrees_with_shell() {
    let info = InterchangeProjectInfoRaw {
        name: "json_hash_agrees_with_shell".to_owned(),
        publisher: None,
        description: None,
        version: "1.2.3".to_owned(),
        license: None,
        maintainer: vec![],
        website: None,
        topic: vec![],
        usage: vec![],
    };

    let meta = InterchangeProjectMetadataRaw {
        index: Some(IndexMap::new()),
        root: None,
        exports: None,
        created: "0000-00-00T00:00:00.123456789Z".to_owned(),
        metamodel: None,
        includes_derived: None,
        includes_implied: None,
        checksum: None,
    };

    assert_eq!(
        serde_json::to_string(&info).unwrap(),
        r#"{"name":"json_hash_agrees_with_shell","version":"1.2.3"}"#
    );
    assert_eq!(
        serde_json::to_string(&meta).unwrap(),
        r#"{"index":{},"created":"0000-00-00T00:00:00.123456789Z"}"#
    );

    // cat <(echo -n '{"name":"json_hash_agrees_with_shell","version":"1.2.3"}') <(echo -n '{"index":{},"created":"0000-00-00T00:00:00.123456789Z"}') | sha256sum | cut -f 1 -d ' '
    assert_eq!(
        lowercase_hex(super::project_hash_raw(&info, &meta)),
        "3b08c7119d89c406de6bdfbed29566077209d295736264229ad5d2e33991b3b4"
    );
}

/// Message for a char that is not allowed, described as `$c`
macro_rules! disallowed {
    ($c:literal) => {
        concat!(
            "cannot contain ",
            $c,
            "; only letters, digits, space, non-ASCII punctuation and `_-.&',+()` are allowed"
        )
    };
}

/// Inputs rejected by both `ProjectPublisher::parse` and `ProjectName::parse`,
/// with the expected message suffix (after `publisher `/`name `)
const INVALID_PUBLISHERS_NAMES: &[(&str, &str)] = &[
    ("", "cannot be empty"),
    ("a/b", "cannot contain `/`"),
    ("a:b", "cannot contain `:`"),
    ("a<b", "cannot contain `<`"),
    ("a>b", "cannot contain `>`"),
    (
        "a\tb",
        "cannot contain `\\t`; only letters, digits, space, non-ASCII punctuation and `_-.&',+()` are allowed",
    ),
    (
        "a\nb",
        "cannot contain `\\n`; only letters, digits, space, non-ASCII punctuation and `_-.&',+()` are allowed",
    ),
    (
        "a\0b",
        "cannot contain `\\0`; only letters, digits, space, non-ASCII punctuation and `_-.&',+()` are allowed",
    ),
    (
        "a\u{7f}b",
        "cannot contain `\\u{7f}`; only letters, digits, space, non-ASCII punctuation and `_-.&',+()` are allowed",
    ),
    (" ", "cannot start with ` `"),
    (" a", "cannot start with ` `"),
    ("a ", "cannot end with ` `"),
    (
        "a*b",
        "cannot contain `*`; only letters, digits, space, non-ASCII punctuation and `_-.&',+()` are allowed",
    ),
    ("\u{a0}a", disallowed!("U+00A0")),
    (
        "a\u{200b}b",
        "cannot contain U+200B; only letters, digits, space, non-ASCII punctuation and `_-.&',+()` are allowed",
    ),
    (
        "a\u{202e}b",
        "cannot contain U+202E; only letters, digits, space, non-ASCII punctuation and `_-.&',+()` are allowed",
    ),
    (
        "\u{3164}",
        "cannot contain U+3164; only letters, digits, space, non-ASCII punctuation and `_-.&',+()` are allowed",
    ),
    (
        "a\u{e000}",
        "cannot contain U+E000; only letters, digits, space, non-ASCII punctuation and `_-.&',+()` are allowed",
    ),
    (
        "a\u{1f600}",
        "cannot contain `\u{1f600}` (U+1F600); only letters, digits, space, non-ASCII punctuation and `_-.&',+()` are allowed",
    ),
    (".", "must contain at least one letter or digit"),
    ("..", "must contain at least one letter or digit"),
    ("-_.", "must contain at least one letter or digit"),
    (
        "a`b",
        "cannot contain U+0060 (backtick); only letters, digits, space, non-ASCII punctuation and `_-.&',+()` are allowed",
    ),
    ("a\u{2122}", disallowed!("`\u{2122}` (U+2122)")),
    // Fullwidth math symbol, not punctuation
    ("a\u{ff0b}b", disallowed!("`\u{ff0b}` (U+FF0B)")),
    // Abuses
    // Shell, JSON and TOML metacharacters
    ("a$b", disallowed!("`$`")),
    ("a;b", disallowed!("`;`")),
    ("a|b", disallowed!("`|`")),
    ("a?b", disallowed!("`?`")),
    ("a#b", disallowed!("`#`")),
    ("a@b", disallowed!("`@`")),
    ("a!b", disallowed!("`!`")),
    ("a%b", disallowed!("`%`")),
    ("a=b", disallowed!("`=`")),
    ("a~b", disallowed!("`~`")),
    ("a^b", disallowed!("`^`")),
    ("a[b]", disallowed!("`[`")),
    ("a{b}", disallowed!("`{`")),
    ("a\\b", disallowed!("`\\`")),
    ("a\"b", disallowed!("`\"`")),
    // Paths, IRIs and CLI options
    ("../x", "cannot contain `/`"),
    ("C:\\x", "cannot contain `:`"),
    ("https://example.com", "cannot contain `:`"),
    ("pkg:sysand/a/b", "cannot contain `:`"),
    ("--", "must contain at least one letter or digit"),
    // Invisible and format chars
    ("a\u{200d}b", disallowed!("U+200D")),
    ("a\u{fe0f}", disallowed!("U+FE0F")),
    // No letter or digit
    ("_", "must contain at least one letter or digit"),
];

const VALID_PUBLISHERS_NAMES: &[&str] = &[
    "a",
    "1",
    "1a",
    "a_",
    "a_b",
    "_a",
    "Acme Labs",
    "my.project-1_x",
    "Ąžuolas",
    "a b",
    "日本",
    "\u{915}\u{94d}\u{937}",
    "l\u{b7}l",
    "a.",
    "a-.b",
    "a - b",
    "ACME Inc.",
    "AT&T",
    "O'Reilly Media",
    "Foo, Inc.",
    "C++ Tools",
    "C++",
    "a++b",
    "Foo (EU (West))",
    "J. R. Smith",
    "a((b",
    // Fullwidth letters and digits
    "\u{ff21}\u{ff22}\u{ff23}",
    "\u{ff11}",
    // Punctuation, including non-ASCII, anywhere but the start
    "a. .b",
    "a-",
    "a,",
    "a&",
    "a(",
    "a'",
    "O\u{2019}Reilly",
    "a\u{2013}b",
    "A\u{FF06}B",
    "a\u{FF08}b\u{FF09}",
    "a\u{5F4}",
    // Start with punctuation or a combining mark
    ".a",
    "-a",
    "\u{301}a",
    "'a",
    // Double spaces
    "a  b",
    // Hebrew "Ltd."
    "\u{5D1}\u{5E2}\u{5F4}\u{5DE}",
    // Hebrew letter with geresh at the end
    "\u{5E6}\u{5F3}",
    // Tibetan "Tibetan script", with tsheg between syllables
    "\u{F56}\u{F7C}\u{F51}\u{F0B}\u{F61}\u{F72}\u{F42}",
    // Unusual, but allowed
    "0",
    "123",
    // Decomposed (NFD) form
    "e\u{301}",
    // Many combining marks
    "Z\u{334}\u{321}\u{322}a\u{337}l\u{336}g\u{338}o",
    // Mixed scripts
    "\u{410}cme",
    "abc\u{5d1}\u{5e2}\u{5f4}\u{5de}",
];

#[test]
fn project_publisher_parse() {
    for &valid in VALID_PUBLISHERS_NAMES {
        let publisher = ProjectPublisher::parse(valid.to_owned()).unwrap();
        assert_eq!(publisher.as_str(), valid);
        assert_eq!(publisher.into_string(), valid);
    }
    for &(invalid, msg) in INVALID_PUBLISHERS_NAMES {
        assert_eq!(
            ProjectPublisher::parse(invalid.to_owned()).map_err(|(s, e)| (s, e.to_string())),
            Err((invalid.to_owned(), format!("publisher {msg}"))),
            "input: {invalid:?}"
        );
    }
}

#[test]
fn project_name_parse() {
    for &valid in VALID_PUBLISHERS_NAMES {
        let name = ProjectName::parse(valid.to_owned()).unwrap();
        assert_eq!(name.as_str(), valid);
        assert_eq!(name.into_string(), valid);
    }
    for &(invalid, msg) in INVALID_PUBLISHERS_NAMES {
        assert_eq!(
            ProjectName::parse(invalid.to_owned()).map_err(|(s, e)| (s, e.to_string())),
            Err((invalid.to_owned(), format!("name {msg}"))),
            "input: {invalid:?}"
        );
    }
}

#[test]
fn project_field_max_len() {
    let max = "a".repeat(PROJECT_FIELD_MAX_LEN);
    ProjectPublisher::parse(max.clone()).unwrap();
    ProjectName::parse(max).unwrap();
    // Limit is in bytes (U+0105 is 2 bytes)
    for too_long in [
        "a".repeat(PROJECT_FIELD_MAX_LEN + 1),
        "\u{105}".repeat(PROJECT_FIELD_MAX_LEN / 2 + 1),
    ] {
        let len = too_long.len();
        assert_eq!(
            ProjectName::parse(too_long.clone()).map_err(|(s, e)| (s, e.to_string())),
            Err((
                too_long,
                format!(
                    "name cannot be longer than {PROJECT_FIELD_MAX_LEN} bytes, but is {len} bytes long"
                )
            ))
        );
    }
}

mod index_usage {
    use std::assert_matches;

    use crate::{
        model::{
            InterchangeProjectUsage, InterchangeProjectUsageRaw, InterchangeProjectValidationError,
        },
        project::utils::Identifier,
    };

    fn parse(json: &str) -> Result<InterchangeProjectUsageRaw, serde_json::Error> {
        serde_json::from_str(json)
    }

    fn index(publisher: &str, name: &str, constraint: &str) -> InterchangeProjectUsageRaw {
        InterchangeProjectUsageRaw::Index {
            publisher: publisher.to_owned(),
            name: name.to_owned(),
            version_constraint: constraint.to_owned(),
        }
    }

    #[test]
    fn parses_and_round_trips() {
        let json = r#"{"publisher":"Acme Labs","name":"My Lib","versionConstraint":"^1.2"}"#;
        let usage = parse(json).unwrap();
        assert_eq!(usage, index("Acme Labs", "My Lib", "^1.2"));
        assert_eq!(serde_json::to_string(&usage).unwrap(), json);
    }

    #[test]
    fn requires_a_constraint() {
        let err = parse(r#"{"publisher":"Acme Labs","name":"My Lib"}"#).unwrap_err();
        assert!(err.is_data(), "{err}");
    }

    #[test]
    fn typed_kinds_reject_extra_keys() {
        for kind in [
            r#""dir":"lib","publisher":"acme","name":"lib""#,
            r#""kparPath":"lib.kpar","publisher":"acme","name":"lib""#,
            r#""publisher":"acme","name":"lib","versionConstraint":"^1""#,
        ] {
            assert!(
                parse(&format!("{{{kind}}}")).is_ok(),
                "{kind} did not parse"
            );
            for key in ["versionConstraint", "dir", "git", "anything"] {
                if !kind.contains(&format!(r#""{key}""#)) {
                    let json = format!(r#"{{{kind},"{key}":"x"}}"#);
                    assert!(parse(&json).is_err(), "{json} parsed");
                }
            }
        }
    }

    #[test]
    fn a_resource_usage_ignores_extra_keys() {
        let usage = parse(
            r#"{"resource":"pkg:sysand/acme/lib","publisher":"acme","name":"lib","x-note":"x"}"#,
        )
        .unwrap();
        assert_eq!(
            usage,
            InterchangeProjectUsageRaw::Resource {
                resource: "pkg:sysand/acme/lib".to_owned(),
                version_constraint: None,
            }
        );
    }

    #[test]
    fn validates() {
        let valid = index("Acme Labs", "My.Lib", "^1.2").validate().unwrap();
        assert_eq!(
            valid,
            InterchangeProjectUsage::Index {
                publisher: crate::model::IndexPublisher::parse("Acme Labs".to_owned()).unwrap(),
                name: crate::model::IndexName::parse("My.Lib".to_owned()).unwrap(),
                version_constraint: semver::VersionReq::parse("^1.2").unwrap(),
            }
        );
        assert_matches!(
            index("A", "My Lib", "^1").validate(),
            Err(
                InterchangeProjectValidationError::InvalidIndexUsagePublisher {
                    publisher: _,
                    name: _
                }
            )
        );
        assert_matches!(
            index("Acme", "my..lib", "^1").validate(),
            Err(InterchangeProjectValidationError::InvalidIndexUsageName {
                publisher: _,
                name: _
            })
        );
        assert_matches!(
            index("Acme", "My Lib", "not a constraint").validate(),
            Err(
                InterchangeProjectValidationError::InvalidIndexUsageVersionConstraint {
                    publisher: _,
                    name: _,
                    constraint: _,
                    source: _
                }
            )
        );
    }

    #[test]
    fn shares_its_identifier() {
        let usage = index("Acme Labs", "My.Lib", "^1").validate().unwrap();
        let directory = InterchangeProjectUsageRaw::Directory {
            dir: "lib".to_owned(),
            publisher: "Acme Labs".to_owned(),
            name: "My.Lib".to_owned(),
        }
        .validate()
        .unwrap();
        let identifier = Identifier::from(&usage);
        assert_eq!(identifier.as_str(), "pkg:sysand/acme-labs/my.lib");
        assert_eq!(identifier, Identifier::from(&directory));
        let resource = InterchangeProjectUsageRaw::Resource {
            resource: "pkg:sysand/acme-labs/my.lib".to_owned(),
            version_constraint: None,
        }
        .validate()
        .unwrap();
        assert_eq!(identifier, Identifier::from(&resource));
    }
}

mod kpar_url_usage {
    use std::assert_matches;

    use crate::{
        model::{InterchangeProjectUsageRaw, InterchangeProjectValidationError},
        project::utils::Identifier,
    };

    const STDLIB: &str = "https://www.omg.org/spec/KerML/20250201/Semantic-Library.kpar";

    fn parse(json: &str) -> Result<InterchangeProjectUsageRaw, serde_json::Error> {
        serde_json::from_str(json)
    }

    fn kpar_url(url: &str, publisher: Option<&str>, name: &str) -> InterchangeProjectUsageRaw {
        InterchangeProjectUsageRaw::RemoteKpar {
            kpar_url: url.to_owned(),
            publisher: publisher.map(str::to_owned),
            name: name.to_owned(),
        }
    }

    #[test]
    fn parses_and_round_trips() {
        for (json, usage) in [
            (
                r#"{"kparUrl":"https://example.com/lib.kpar","publisher":"Acme","name":"Lib"}"#,
                kpar_url("https://example.com/lib.kpar", Some("Acme"), "Lib"),
            ),
            (
                &format!(r#"{{"kparUrl":"{STDLIB}","name":"Kernel Semantic Library"}}"#),
                kpar_url(STDLIB, None, "Kernel Semantic Library"),
            ),
        ] {
            assert_eq!(parse(json).unwrap(), usage);
            assert_eq!(serde_json::to_string(&usage).unwrap(), json);
        }
    }

    #[test]
    fn rejects_extra_keys() {
        for key in ["versionConstraint", "dir", "anything"] {
            let json =
                format!(r#"{{"kparUrl":"https://example.com/lib.kpar","name":"Lib","{key}":"x"}}"#);
            assert!(parse(&json).is_err(), "{json} parsed");
        }
    }

    #[test]
    fn only_a_stdlib_iri_may_omit_the_publisher() {
        kpar_url(STDLIB, None, "Kernel Semantic Library")
            .validate()
            .unwrap();
        kpar_url("https://example.com/lib.kpar", Some("Acme"), "Lib")
            .validate()
            .unwrap();
        assert_matches!(
            kpar_url("https://example.com/lib.kpar", None, "Lib").validate(),
            Err(
                InterchangeProjectValidationError::RemoteKparUsageNoPublisher {
                    kpar_url: _,
                    name: _
                }
            )
        );
    }

    #[test]
    fn only_an_http_url_is_accepted() {
        assert_matches!(
            kpar_url("file:///tmp/lib.kpar", Some("Acme"), "Lib").validate(),
            Err(InterchangeProjectValidationError::RemoteKparUsageNotHttp(_))
        );
        kpar_url("http://example.com/lib.kpar", Some("Acme"), "Lib")
            .validate()
            .unwrap();
    }

    #[test]
    fn is_identified_by_its_url() {
        let usage = kpar_url("https://example.com/lib.kpar", Some("Acme"), "Lib");
        assert_eq!(
            Identifier::from(&usage.validate().unwrap()).as_str(),
            "https://example.com/lib.kpar"
        );
    }

    #[test]
    fn a_stdlib_usage_has_no_typed_publisher_name() {
        assert_eq!(
            kpar_url(STDLIB, None, "Kernel Semantic Library").typed_publisher_name(),
            None
        );
        assert_eq!(
            kpar_url("https://example.com/lib.kpar", Some("Acme"), "Lib").typed_publisher_name(),
            Some(("Acme", "Lib"))
        );
    }
}

#[test]
fn index_publisher_and_name_follow_the_unnormalized_purl_rules() {
    use crate::model::{IdentifierError, IdentifierKind, IndexName, IndexPublisher};

    for publisher in ["acme", "Acme Labs", "acme-labs", "ACME 2"] {
        let parsed = IndexPublisher::parse(publisher.to_owned()).unwrap();
        assert_eq!(parsed.as_str(), publisher);
    }
    assert_eq!(
        IndexPublisher::parse("Acme Labs".to_owned())
            .unwrap()
            .normalized(),
        "acme-labs"
    );
    // `Foo & Bar` and `Ünï Labs` are valid project publishers, but not
    // valid in an index
    for publisher in [
        "ab",
        "Foo & Bar",
        "acme.labs",
        "acme  labs",
        "-acme",
        "Ünï Labs",
    ] {
        assert_eq!(
            IndexPublisher::parse(publisher.to_owned()),
            Err(IdentifierError {
                kind: IdentifierKind::Publisher,
                value: publisher.to_owned(),
            }),
            "{publisher}"
        );
    }
    ProjectPublisher::parse("Foo & Bar".to_owned()).unwrap();

    for name in ["lib", "My.Lib", "my-lib v2"] {
        let parsed = IndexName::parse(name.to_owned()).unwrap();
        assert_eq!(parsed.as_str(), name);
    }
    assert_eq!(
        IndexName::parse("My.Lib".to_owned()).unwrap().normalized(),
        "my.lib"
    );
    for name in ["ab", "my_lib", "my..lib", "my/lib"] {
        assert_eq!(
            IndexName::parse(name.to_owned()),
            Err(IdentifierError {
                kind: IdentifierKind::Name,
                value: name.to_owned(),
            }),
            "{name}"
        );
    }

    // Serialized as the plain string, and validated when deserialized
    let publisher = IndexPublisher::parse("Acme Labs".to_owned()).unwrap();
    assert_eq!(serde_json::to_string(&publisher).unwrap(), r#""Acme Labs""#);
    assert_eq!(
        serde_json::from_str::<IndexPublisher>(r#""Acme Labs""#).unwrap(),
        publisher
    );
    serde_json::from_str::<IndexPublisher>(r#""Foo & Bar""#).unwrap_err();
}

#[test]
fn index_publisher_and_name_normalize() {
    use crate::model::{IndexName, IndexPublisher};

    let publisher = |s: &str| IndexPublisher::parse(s.to_owned()).unwrap();
    let name = |s: &str| IndexName::parse(s.to_owned()).unwrap();

    assert_eq!(publisher("ACME LABS").normalized(), "acme-labs");
    assert_eq!(name("My.Project Alpha").normalized(), "my.project-alpha");

    for (s, normalized) in [
        ("acme-labs", true),
        ("Acme Labs", false),
        ("acme labs", false),
        ("ACME", false),
    ] {
        assert_eq!(publisher(s).is_normalized(), normalized, "{s:?}");
        assert_eq!(publisher(s).normalized() == s, normalized, "{s:?}");
    }
    assert!(name("my.lib").is_normalized());
    assert!(!name("My Lib").is_normalized());
}

/// A project publisher or name keeps its spelling, and stores its normalized
/// form
#[test]
fn project_publisher_and_name_store_their_normalized_form() {
    let publisher = ProjectPublisher::parse("Foo & Bar".to_owned()).unwrap();
    assert_eq!(publisher.as_str(), "Foo & Bar");
    assert_eq!(publisher.to_string(), "Foo & Bar");
    assert_eq!(publisher.normalized(), "foo-bar");
    assert_eq!(publisher.clone().into_normalized(), "foo-bar");
    assert_eq!(publisher.into_string(), "Foo & Bar");

    let name = ProjectName::parse("Ａｃｍｅ Lib".to_owned()).unwrap();
    assert_eq!(name.as_str(), "Ａｃｍｅ Lib");
    assert_eq!(name.normalized(), "acme-lib");

    // Serialized as spelled; the normalized form is recomputed when read
    let json = serde_json::to_string(&name).unwrap();
    assert_eq!(json, r#""Ａｃｍｅ Lib""#);
    assert_eq!(serde_json::from_str::<ProjectName>(&json).unwrap(), name);
}

/// Normalization folds every run of separators into a single `-` (keeping a
/// lone `.`), and drops them at either end
#[test]
fn project_fields_normalize_separators() {
    use super::normalize;

    for (spelling, normalized) in [
        ("Acme Labs", "acme-labs"),
        ("My.Lib v2", "my.lib-v2"),
        ("ACME Inc.", "acme-inc"),
        ("AT&T", "at-t"),
        ("C++ Tools", "c-tools"),
        ("Foo (EU)", "foo-eu"),
        ("O'Reilly", "o-reilly"),
        ("Foo, Inc.", "foo-inc"),
        ("my_lib", "my-lib"),
        ("a. b", "a-b"),
        ("a..b", "a-b"),
        ("v1.0 (beta)", "v1.0-beta"),
        // Fullwidth punctuation, which NFKC makes ASCII, separates words too
        ("Acme／Labs", "acme-labs"),
        ("Acme：Labs", "acme-labs"),
        // Fullwidth letters are folded to their ASCII lowercase
        ("Ａｃｍｅ", "acme"),
        // Non-ASCII words are kept, case folded
        ("Ąžuolas Ūkis", "ąžuolas-ūkis"),
    ] {
        assert_eq!(normalize(spelling), normalized, "{spelling:?}");
    }
}

/// An index spelling normalizes as a project spelling the same way it does
/// as an index spelling
#[test]
fn project_normalization_agrees_with_index_normalization() {
    use super::{normalize, normalize_index_field};

    for spelling in [
        "acme",
        "Acme Labs",
        "ACME-LABS-42",
        "My.Project Alpha",
        "my.lib-v2",
        "1.2",
        "4cme",
    ] {
        crate::model::IndexName::parse(spelling.to_owned()).unwrap();
        assert_eq!(
            normalize(spelling),
            normalize_index_field(spelling),
            "{spelling:?}"
        );
    }
}

/// An index publisher or name is the project publisher or name its spelling
/// parses as
#[test]
fn an_index_field_converts_to_the_project_field() {
    use crate::model::{IndexName, IndexPublisher};

    for spelling in ["acme", "Acme Labs", "ACME-LABS-42", "4cme"] {
        assert_eq!(
            ProjectPublisher::from(IndexPublisher::parse(spelling).unwrap()),
            ProjectPublisher::parse(spelling.to_owned()).unwrap(),
            "{spelling:?}"
        );
    }
    for spelling in ["acme", "My.Project Alpha", "my.lib-v2", "1.2"] {
        assert_eq!(
            ProjectName::from(IndexName::parse(spelling).unwrap()),
            ProjectName::parse(spelling.to_owned()).unwrap(),
            "{spelling:?}"
        );
    }
}

/// A publisher or name must be valid once normalized too, e.g. not get too
/// long, as NFKC can expand some characters
#[test]
fn project_publisher_and_name_must_be_valid_once_normalized() {
    // U+0F77 is an identifier character that NFKC triples in length
    let field = format!("a{}", "\u{0F77}".repeat(99));
    assert!(field.len() <= 300);
    for err in [
        ProjectPublisher::parse(field.clone()).unwrap_err(),
        ProjectName::parse(field.clone()).unwrap_err(),
    ] {
        assert_eq!(err.0, field);
        let message = err.1.to_string();
        assert!(
            message.contains("normalizes to `a") && message.contains("cannot be longer than 300"),
            "{message}"
        );
    }
}

/// A typed usage's spelling normalizes as an index spells it when it can,
/// and otherwise as a project does
#[test]
fn typed_spellings_normalize_as_index_or_project() {
    use super::{IdentifierKind, normalize_typed};

    assert_eq!(
        normalize_typed("Acme Labs", IdentifierKind::Publisher),
        "acme-labs"
    );
    assert_eq!(
        normalize_typed("My.Lib v2", IdentifierKind::Name),
        "my.lib-v2"
    );
    // Not valid in an index: normalized as a project
    assert_eq!(
        normalize_typed("Foo & Bar", IdentifierKind::Publisher),
        "foo-bar"
    );
    assert_eq!(normalize_typed("My_Lib", IdentifierKind::Name), "my-lib");
    // Not even a valid project field: kept as it is
    assert_eq!(normalize_typed("a/b", IdentifierKind::Publisher), "a/b");
}

/// A validated directory or KPAR usage holds a project publisher and name,
/// so an invalid one is refused
#[test]
fn directory_and_kpar_usages_validate_their_spelling() {
    use crate::model::{InterchangeProjectUsageRaw, InterchangeProjectValidationError};

    let dir = |publisher: &str, name: &str| InterchangeProjectUsageRaw::Directory {
        dir: "../dep".to_owned(),
        publisher: publisher.to_owned(),
        name: name.to_owned(),
    };
    let kpar = |publisher: &str, name: &str| InterchangeProjectUsageRaw::KparPath {
        kpar_path: "dep.kpar".to_owned(),
        publisher: publisher.to_owned(),
        name: name.to_owned(),
    };

    // Valid for a project, though not for an index
    let crate::model::InterchangeProjectUsage::Directory {
        publisher,
        name,
        dir: _,
    } = dir("Foo & Bar", "My_Lib").validate().unwrap()
    else {
        panic!("a directory usage validates to a directory usage");
    };
    assert_eq!((publisher.as_str(), name.as_str()), ("Foo & Bar", "My_Lib"));

    for usage in [dir("a/b", "lib"), kpar("a/b", "lib")] {
        assert_matches!(
            usage.validate(),
            Err(InterchangeProjectValidationError::InvalidUsagePublisher {
                publisher: _,
                name: _,
                source: _
            }),
            "{usage:?}"
        );
    }
    for usage in [dir("acme", ""), kpar("acme", "")] {
        assert_matches!(
            usage.validate(),
            Err(InterchangeProjectValidationError::InvalidUsageName {
                publisher: _,
                name: _,
                source: _
            }),
            "{usage:?}"
        );
    }
}

/// A project declares each dependency once: two usages that derive the
/// same identifier are refused, whatever their version constraints or
/// sources, since a lock records one edge per identifier.
#[test]
fn a_dependency_declared_twice_is_refused() {
    use crate::model::{InterchangeProjectUsageRaw, InterchangeProjectValidationError};

    let resource = |constraint: &str| InterchangeProjectUsageRaw::Resource {
        resource: "https://example.com/lib.kpar".to_owned(),
        version_constraint: Some(constraint.to_owned()),
    };
    let dir = |dir: &str| InterchangeProjectUsageRaw::Directory {
        dir: dir.to_owned(),
        publisher: "acme".to_owned(),
        name: "lib".to_owned(),
    };
    for usage in [
        vec![resource(">=1.0"), resource("<2.0")],
        vec![dir("../lib"), dir("../other/lib")],
    ] {
        let info = InterchangeProjectInfoRaw {
            name: "app".to_owned(),
            publisher: None,
            description: None,
            version: "1.0.0".to_owned(),
            license: None,
            maintainer: vec![],
            website: None,
            topic: vec![],
            usage,
        };
        let error = info.validate().expect_err("a duplicate usage");
        assert_matches!(
            &error,
            InterchangeProjectValidationError::DuplicateUsage(_),
            "{error}"
        );
        assert!(
            error.to_string().ends_with("is listed more than once"),
            "{error}"
        );
    }
}

/// Usage identities are compared normalized: `Acme/Lib` and `acme/lib`
/// are one dependency.
#[test]
fn a_dependency_declared_twice_in_different_spellings_is_refused() {
    use crate::model::{InterchangeProjectUsageRaw, InterchangeProjectValidationError};

    let dir = |dir: &str, publisher: &str, name: &str| InterchangeProjectUsageRaw::Directory {
        dir: dir.to_owned(),
        publisher: publisher.to_owned(),
        name: name.to_owned(),
    };
    let info = InterchangeProjectInfoRaw {
        name: "app".to_owned(),
        publisher: None,
        description: None,
        version: "1.0.0".to_owned(),
        license: None,
        maintainer: vec![],
        website: None,
        topic: vec![],
        usage: vec![dir("../lib", "acme", "lib"), dir("../other", "Acme", "Lib")],
    };
    assert_matches!(
        info.validate(),
        Err(InterchangeProjectValidationError::DuplicateUsage(_))
    );
}

#[test]
fn a_version_that_is_not_semver_is_refused() {
    let info = InterchangeProjectInfoRaw {
        name: "app".to_owned(),
        publisher: None,
        description: None,
        version: "2023-11".to_owned(),
        license: None,
        maintainer: vec![],
        website: None,
        topic: vec![],
        usage: vec![],
    };
    let error = info.validate().expect_err("an invalid version");
    assert!(
        error
            .to_string()
            .contains("invalid Semantic Version `2023-11`"),
        "{error}"
    );
}

/// A `pkg:sysand` PURL names a publisher and a name; the error says
/// which part is missing.
#[test]
fn a_malformed_sysand_purl_usage_reports_why() {
    use crate::model::InterchangeProjectUsageRaw;

    let usage = InterchangeProjectUsageRaw::Resource {
        resource: "pkg:sysand/acme".to_owned(),
        version_constraint: Some("^1.0.0".to_owned()),
    };
    let error = usage.validate().expect_err("a malformed PURL");
    assert!(
        crate::utils::format_err(&error).contains("expected exactly two `/`-separated segments"),
        "{error}"
    );
}

#[test]
fn urn_sysand_resource_usage_is_rejected() {
    use crate::model::{InterchangeProjectUsageRaw, InterchangeProjectValidationError};

    for resource in [
        "urn:sysand:acme-inc/foo",
        "URN:Sysand:acme-inc/foo",
        "urn:sysand:",
    ] {
        let usage = InterchangeProjectUsageRaw::Resource {
            resource: resource.to_owned(),
            version_constraint: None,
        };
        let err = usage.validate().unwrap_err();
        assert_matches!(&err, InterchangeProjectValidationError::UrnSysandUsage(r) if r == resource, "{err:?}");
    }

    // Only the `urn:sysand` namespace is internal
    for resource in [
        "urn:sysandx:acme-inc/foo",
        "urn:kpar:sysand",
        "urn:x:urn:sysand:a/b",
    ] {
        InterchangeProjectUsageRaw::Resource {
            resource: resource.to_owned(),
            version_constraint: None,
        }
        .validate()
        .unwrap();
    }
}

#[test]
fn metamodel_family_prefixes_and_names() {
    assert_eq!(MetamodelFamily::Omg.prefix(), "https://www.omg.org/spec/");
    assert!(SYSML_SPEC_PREFIX.starts_with(MetamodelFamily::Omg.prefix()));
    assert!(KERML_SPEC_PREFIX.starts_with(MetamodelFamily::Omg.prefix()));
    assert_eq!(
        MetamodelFamily::Syside.prefix(),
        "https://www.sysand.com/spec/"
    );
    for family in [MetamodelFamily::Omg, MetamodelFamily::Syside] {
        assert_eq!(
            family.prefix(),
            format!("https://www.{}/spec/", family.host())
        );
    }
    assert_eq!(MetamodelFamily::Omg.to_string(), "OMG");
    assert_eq!(MetamodelFamily::Syside.to_string(), "Syside");
}

const OMG_SYSML: &str = "https://www.omg.org/spec/SysML/20250201";
const OMG_KERML: &str = "https://www.omg.org/spec/KerML/20250201";
const SYSIDE_SYSML: &str = "https://www.sysand.com/spec/SysML/20250201";
const SYSIDE_KERML: &str = "https://www.sysand.com/spec/KerML/20250201";

/// A recognized value is `<family prefix><spec-kind>/<date>`, in either of
/// the two families.
#[test]
fn metamodel_parses_both_families() {
    for (value, family, spec) in [
        (OMG_SYSML, MetamodelFamily::Omg, SpecKind::SysMl),
        (OMG_KERML, MetamodelFamily::Omg, SpecKind::KerMl),
        (SYSIDE_SYSML, MetamodelFamily::Syside, SpecKind::SysMl),
        (SYSIDE_KERML, MetamodelFamily::Syside, SpecKind::KerMl),
    ] {
        assert_eq!(
            metamodel(value),
            Metamodel::Known(KnownMetamodel {
                family,
                spec,
                release: MetamodelRelease::Release20250201
            })
        );
    }
}

/// `Display` gives back exactly the value a metamodel was parsed from.
#[test]
fn metamodel_round_trips_through_display() {
    for value in [
        OMG_SYSML,
        OMG_KERML,
        SYSIDE_SYSML,
        SYSIDE_KERML,
        "https://example.com/x",
    ] {
        assert_eq!(metamodel(value).to_string(), value);
        assert_eq!(String::from(metamodel(value)), value);
    }
}

/// Values without the prefix of a recognized metamodel are some other
/// metamodel; a well-formed release that does not exist is still known.
#[test]
fn metamodel_parses_other_values() {
    for value in [
        "https://example.com/spec/SysML/20250201",
        "http://www.omg.org/spec/SysML/20250201",
        "https://www.omg.org/spec/UML/20250201",
        "https://www.omg.org/spec/SysML",
    ] {
        assert_eq!(
            metamodel(value),
            Metamodel::Other(Iri::parse(value.to_owned()).unwrap()),
            "{value} should not be recognized"
        );
    }

    assert_eq!(
        metamodel("https://www.omg.org/spec/SysML/20991299")
            .known()
            .map(|known| known.release.as_str()),
        Some("20991299")
    );
}

/// A recognized prefix followed by anything other than a release date is
/// an error, reported with the date exactly as written.
#[test]
fn metamodel_rejects_a_malformed_release() {
    for (value, release) in [
        ("https://www.omg.org/spec/SysML/", ""),
        ("https://www.omg.org/spec/SysML/2025020", "2025020"),
        ("https://www.omg.org/spec/SysML/2025020a", "2025020a"),
        ("https://www.omg.org/spec/KerML/20251301", "20251301"),
        ("https://www.omg.org/spec/KerML/20250001", "20250001"),
        ("https://www.sysand.com/spec/SysML/19250201", "19250201"),
        ("https://www.omg.org/spec/SysML/20250201/", "20250201/"),
        (
            "https://www.omg.org/spec/SysML/20250201/extra",
            "20250201/extra",
        ),
    ] {
        assert_eq!(
            Metamodel::parse(value),
            Err(MetamodelParseError::InvalidRelease {
                metamodel: value.to_owned(),
                release: release.to_owned()
            }),
            "{value} should have an invalid release"
        );
    }
}

/// A project without a `metamodel` is treated as an OMG-metamodel project;
/// an unrecognized value is validated against the OMG schema.
#[test]
fn metamodel_schema_family_of_a_project() {
    assert_eq!(Metamodel::schema_family(None), MetamodelFamily::Omg);
    assert_eq!(
        Metamodel::schema_family(Some(&metamodel(OMG_SYSML))),
        MetamodelFamily::Omg
    );
    assert_eq!(
        Metamodel::schema_family(Some(&metamodel(SYSIDE_KERML))),
        MetamodelFamily::Syside
    );
    let other = metamodel("https://example.com/x");
    assert_eq!(Metamodel::schema_family(Some(&other)), MetamodelFamily::Omg);
    assert_eq!(other.known(), None);
}

/// Validation parses the metamodel; only a malformed release of a
/// recognized metamodel is an error.
#[test]
fn validate_parses_the_metamodel() {
    let raw = |value: &str| InterchangeProjectMetadataRaw {
        index: Some(IndexMap::new()),
        root: None,
        exports: None,
        created: "2026-01-01T00:00:00Z".to_owned(),
        metamodel: Some(value.to_owned()),
        includes_derived: None,
        includes_implied: None,
        checksum: None,
    };
    for value in [
        "https://www.omg.org/spec/SysML/20250601",
        SYSIDE_KERML,
        "https://example.com/x",
    ] {
        let validated = raw(value).validate().expect("a valid metadata document");
        assert_eq!(validated.metamodel, Some(metamodel(value)));
    }

    assert_matches!(
        raw("https://www.omg.org/spec/SysML/2025").validate(),
        Err(InterchangeProjectValidationError::InvalidMetamodel(
            MetamodelParseError::InvalidRelease {
                metamodel: _,
                release: _
            }
        ))
    );
    assert_matches!(
        raw("not a url").validate(),
        Err(InterchangeProjectValidationError::InvalidMetamodel(
            MetamodelParseError::NotUrl { value: _, error: _ }
        ))
    );
}

/// The phrase a message uses to name a project's metamodel; it follows
/// "uses" in the direction error, so it carries its own article.
#[test]
fn metamodel_describes_itself() {
    assert_eq!(
        Metamodel::describe(Some(&metamodel(OMG_SYSML))),
        "the OMG metamodel `https://www.omg.org/spec/SysML/20250201`"
    );
    assert_eq!(
        Metamodel::describe(Some(&metamodel(SYSIDE_KERML))),
        "the Syside metamodel `https://www.sysand.com/spec/KerML/20250201`"
    );
    assert_eq!(
        Metamodel::describe(None),
        "no declared metamodel (OMG assumed)"
    );
    assert_eq!(
        Metamodel::describe(Some(&metamodel("https://example.com/x"))),
        "the unrecognized metamodel `https://example.com/x`"
    );
}

#[test]
fn metamodel_release_shape() {
    assert_eq!(
        MetamodelRelease::parse("20250201"),
        Some(MetamodelRelease::Release20250201)
    );
    for date in ["20991299", "20000100"] {
        let release = MetamodelRelease::parse(date).expect("a well-formed release");
        assert_matches!(release, MetamodelRelease::Other(_));
        assert_eq!(release.as_str(), date);
    }
    for date in [
        "",
        "2025020",
        "202502011",
        "19250201",
        "20251301",
        "20250001",
        "2025+101",
        "2025-201",
        "+0250201",
    ] {
        assert!(MetamodelRelease::parse(date).is_none(), "{date}");
    }
}

fn metamodel(value: &str) -> Metamodel {
    Metamodel::parse(value).expect("a well-formed metamodel")
}

// ----------------------------------------------------------------------
// The partial parse of a json manifest

fn info_partial(json: &str) -> InterchangeProjectInfoPartial {
    serde_json::from_str(json).expect("valid json")
}

fn meta_partial(json: &str) -> InterchangeProjectMetadataPartial {
    serde_json::from_str(json).expect("valid json")
}

const COMPLETE_INFO: &str = r#"{
    "name": "widgets",
    "publisher": "acme",
    "description": "a project",
    "version": "1.2.3",
    "license": "MIT",
    "maintainer": ["A B <a@b.c>"],
    "website": "https://example.com/",
    "topic": ["parts"],
    "usage": [{"resource": "pkg:sysand/acme/other"}]
}"#;

const COMPLETE_META: &str = r#"{
    "index": {"P": "main.sysml"},
    "created": "2026-01-01T00:00:00Z",
    "metamodel": "https://www.omg.org/spec/SysML/20250201",
    "includesDerived": false,
    "includesImplied": true,
    "checksum": {"main.sysml": {"value": "ab", "algorithm": "sha256"}}
}"#;

/// A document that parsed before parses to the same value, by the longer
/// route.
#[test]
fn partial_info_validates_into_raw() {
    let direct: InterchangeProjectInfoRaw =
        serde_json::from_str(COMPLETE_INFO).expect("a complete document");
    let validated = info_partial(COMPLETE_INFO)
        .validate(".project.json", None)
        .expect("a complete document validates");

    assert_eq!(validated.value, direct);
    assert_eq!(validated.warnings, Vec::new());
}

#[test]
fn partial_meta_keeps_every_field_it_parsed() {
    let direct: InterchangeProjectMetadataRaw =
        serde_json::from_str(COMPLETE_META).expect("a complete document");
    let validated = meta_partial(COMPLETE_META)
        .validate(".meta.json", None)
        .expect("a complete document validates");

    assert_eq!(validated.value, direct);
}

/// Every missing key is reported, in one report.
#[test]
fn partial_info_reports_every_missing_key_together() {
    let report = info_partial("{}")
        .validate(".project.json", None)
        .expect_err("an empty document is not a project");

    assert_eq!(
        report.in_file(".project.json").to_string(),
        "missing key `name` in `.project.json`\n\
         missing key `version` in `.project.json`"
    );
}

#[test]
fn partial_meta_reports_every_missing_key_together() {
    let report = meta_partial("{}")
        .validate(".meta.json", None)
        .expect_err("an empty document is not metadata");

    assert_eq!(
        report.in_file(".meta.json").to_string(),
        "missing key `index` in `.meta.json`\n\
         missing key `created` in `.meta.json`"
    );
}

/// The missing-key suffix names an unrecognized metamodel.
#[test]
fn missing_key_names_an_unrecognized_metamodel() {
    let unrecognized = meta_partial(r#"{"metamodel": "https://example.com/x"}"#)
        .validate(".meta.json", None)
        .expect_err("no index, no created");
    assert!(
        unrecognized
            .clone()
            .in_file(".meta.json")
            .to_string()
            .contains("this may be because the project uses a metamodel"),
        "unexpected report: {unrecognized:?}"
    );

    let recognized = meta_partial(r#"{"metamodel": "https://www.omg.org/spec/SysML/20250201"}"#)
        .validate(".meta.json", None)
        .expect_err("no index, no created");
    assert_eq!(
        recognized.in_file(".meta.json").to_string(),
        "missing key `index` in `.meta.json`\n\
         missing key `created` in `.meta.json`"
    );
}

/// A key this version does not know is a warning, for the json manifests too.
#[test]
fn partial_collects_unknown_keys_as_warnings() {
    let validated = info_partial(r#"{"name": "n", "version": "1.0.0", "shiny": 1}"#)
        .validate(".project.json", None)
        .expect("an unknown key does not stop the read");

    assert_eq!(validated.warnings.len(), 1);
    assert_eq!(
        validated.warnings[0].message,
        "unknown key `shiny` in `.project.json`"
    );
}

/// A value of the wrong type is still serde's to report: it knows where
/// the value is, and says what it expected.
#[test]
fn partial_still_fails_on_a_wrong_type() {
    let error = serde_json::from_str::<InterchangeProjectInfoPartial>(
        r#"{
  "name": 3,
  "version": "1.0.0"
}"#,
    )
    .expect_err("a name is a string");

    assert!(
        error.to_string().contains("invalid type"),
        "unexpected error: {error}"
    );
    assert_eq!(error.line(), 2);
}

/// A null list is an empty list.
#[test]
fn a_null_list_is_an_empty_list() {
    let validated = info_partial(r#"{"name": "n", "version": "1.0.0", "usage": null}"#)
        .validate(".project.json", None)
        .expect("a null list is a list of nothing");

    assert_eq!(validated.value.usage, []);
    assert_eq!(validated.value.maintainer, Vec::<String>::new());
}

// ------------------------------------------------- what a metamodel admits

/// A `KerML` project admits `.kerml` files only, and a `SysML` project
/// admits `.sysml` and `.kerml`, SysML being layered on KerML.
#[test]
fn a_kerml_metamodel_admits_kerml_only() {
    for value in [
        "https://www.omg.org/spec/KerML/20250201",
        "https://www.sysand.com/spec/KerML/20250201",
    ] {
        let kind = KnownMetamodel::recognize(value).expect("recognized");
        assert!(kind.spec.admits(Language::KerML), "{value}");
        assert!(!kind.spec.admits(Language::SysML), "{value}");
    }
}

#[test]
fn a_sysml_metamodel_admits_both() {
    for value in [
        "https://www.omg.org/spec/SysML/20250201",
        "https://www.sysand.com/spec/SysML/20250201",
    ] {
        let kind = KnownMetamodel::recognize(value).expect("recognized");
        assert!(kind.spec.admits(Language::KerML), "{value}");
        assert!(kind.spec.admits(Language::SysML), "{value}");
    }
}

/// Both families answer this the same way, the Syside metamodels
/// mirroring the OMG spec kind they extend.
#[test]
fn the_two_families_admit_the_same_languages() {
    for spec in ["KerML", "SysML"] {
        let omg = KnownMetamodel::recognize(&format!("https://www.omg.org/spec/{spec}/20250201"))
            .expect("recognized");
        let syside =
            KnownMetamodel::recognize(&format!("https://www.sysand.com/spec/{spec}/20991231"))
                .expect("recognized");
        for language in [Language::KerML, Language::SysML] {
            assert_eq!(
                omg.spec.admits(language),
                syside.spec.admits(language),
                "{spec}"
            );
        }
    }
}

// ---------------------------------------------------------------------
// The two shapes of `.meta.json`.

const SYSIDE_SYSML_URL: &str = "https://www.sysand.com/spec/SysML/20250201";

const SYSIDE_META: &str = r#"{
    "root": "main.sysml",
    "exports": ["Main", "Helper"],
    "created": "2026-01-01T00:00:00Z",
    "metamodel": "https://www.sysand.com/spec/SysML/20250201",
    "checksum": {"main.sysml": {"value": "0000000000000000000000000000000000000000000000000000000000000000", "algorithm": "SHA256"}}
}"#;

const INDEX_IGNORED: &str = "`index` in `.meta.json` is not used by the Syside metamodel and is ignored; \
                     a Syside KPAR carries `root` and `exports`";
const ROOT_MISSING: &str = "missing key `root` in `.meta.json`; the Syside metamodel requires it";
const EXPORTS_MISSING: &str =
    "missing key `exports` in `.meta.json`; the Syside metamodel requires it";

fn meta_texts(report: &Diagnostics) -> Vec<&str> {
    report
        .diagnostics()
        .iter()
        .map(|diagnostic| diagnostic.message.as_str())
        .collect()
}

/// A `.meta.json` read with the Syside shape accepted, as a build with the
/// `syside-kpar` feature reads it.
fn syside_meta(json: &str) -> Result<Validated<InterchangeProjectMetadataRaw>, Diagnostics> {
    meta_partial(json).validate_with(".meta.json", None, true)
}

/// Without the `syside-kpar` feature the Syside shape is refused, however
/// well-formed: its format is not final. The shape is still judged, so a
/// malformed document gets its own errors beside the refusal.
#[test]
fn a_syside_meta_json_is_refused_unless_accepted() {
    const REFUSED: &str = "`.meta.json` declares the Syside metamodel \
                           `https://www.sysand.com/spec/SysML/20250201`, whose `.meta.json` \
                           format is not final;\nSyside json projects and KPARs are not \
                           accepted yet";
    let report = meta_partial(SYSIDE_META)
        .validate_with(".meta.json", None, false)
        .expect_err("refused");
    assert_eq!(meta_texts(&report), [REFUSED]);

    let report = meta_partial(
        r#"{"exports": [], "created": "2026-01-01T00:00:00Z",
            "metamodel": "https://www.sysand.com/spec/SysML/20250201"}"#,
    )
    .validate_with(".meta.json", None, false)
    .expect_err("refused");
    assert_eq!(meta_texts(&report), [REFUSED, ROOT_MISSING]);

    // An OMG document is untouched.
    meta_partial(COMPLETE_META)
        .validate_with(".meta.json", None, false)
        .expect("an OMG document validates");
}

/// The Syside shape reads, types, and round-trips: `root` and `exports`
/// carried, no `index`.
#[test]
fn a_syside_meta_json_reads_with_no_warning() {
    let validated = syside_meta(SYSIDE_META).expect("a Syside document validates");
    assert!(validated.warnings.is_empty(), "{:?}", validated.warnings);
    let raw = validated.value;
    assert_eq!(raw.index, None);
    assert_eq!(raw.root.as_deref(), Some("main.sysml"));
    assert_eq!(
        raw.exports,
        Some(vec!["Main".to_owned(), "Helper".to_owned()])
    );

    let typed = raw.validate().expect("the typed form");
    assert_eq!(
        typed.root.as_ref().map(|root| root.as_str()),
        Some("main.sysml")
    );
    assert_eq!(typed.index, None);
    let back: InterchangeProjectMetadataRaw = typed.into();
    assert_eq!(back, raw);
}

#[test]
fn an_omg_meta_json_reads_as_before() {
    let validated = syside_meta(COMPLETE_META).expect("an OMG document validates");
    assert_eq!(validated.warnings, []);
    assert!(validated.value.root.is_none());
    assert!(validated.value.exports.is_none());
    assert_eq!(validated.value.index.as_ref().map(IndexMap::len), Some(1));
}

/// Under a Syside metamodel the missing key is `root` and the message
/// names the family; under any other, `index` is missing with the plain
/// missing-key text.
#[test]
fn a_syside_meta_json_without_root_is_missing_the_key() {
    let report = syside_meta(&format!(
        r#"{{"exports": ["Main"], "created": "2026-01-01T00:00:00Z", "metamodel": "{SYSIDE_SYSML_URL}"}}"#
    ))
    .expect_err("no root");
    assert_eq!(meta_texts(&report), [ROOT_MISSING]);

    let report = syside_meta(r#"{"created": "2026-01-01T00:00:00Z"}"#).expect_err("no index");
    assert_eq!(meta_texts(&report), ["missing key `index` in `.meta.json`"]);
}

/// `exports` is the Syside shape's second key.
#[test]
fn a_syside_meta_json_without_exports_is_missing_the_key() {
    let report = syside_meta(&format!(
        r#"{{"root": "main.sysml", "created": "2026-01-01T00:00:00Z", "metamodel": "{SYSIDE_SYSML_URL}"}}"#
    ))
    .expect_err("no exports");
    assert_eq!(meta_texts(&report), [EXPORTS_MISSING]);
}

/// An `index` beside `root` and `exports` is a warning and is dropped; an
/// `index` *instead of* them does not stand in for them, so the document
/// gets the warning and both errors.
#[test]
fn an_index_in_a_syside_meta_json_is_warned_about_and_dropped() {
    let validated = syside_meta(&format!(
        r#"{{"index": {{"Main": "main.sysml"}}, "root": "main.sysml", "exports": ["Main"],
            "created": "2026-01-01T00:00:00Z", "metamodel": "{SYSIDE_SYSML_URL}"}}"#
    ))
    .expect("the document validates with a warning");
    assert_eq!(
        validated
            .warnings
            .iter()
            .map(|w| w.message.as_str())
            .collect::<Vec<_>>(),
        [INDEX_IGNORED]
    );
    assert_eq!(validated.value.index, None);

    // The OMG shape under a Syside metamodel: an `index`, nothing else.
    let report = syside_meta(&format!(
        r#"{{"index": {{"Main": "main.sysml"}}, "created": "2026-01-01T00:00:00Z",
            "metamodel": "{SYSIDE_SYSML_URL}"}}"#
    ))
    .expect_err("index does not stand in for root and exports");
    assert_eq!(
        meta_texts(&report),
        [INDEX_IGNORED, ROOT_MISSING, EXPORTS_MISSING]
    );
}

#[test]
fn an_empty_index_in_a_syside_document_is_warned_about_too() {
    let validated = syside_meta(&format!(
        r#"{{"index": {{}}, "root": "main.sysml", "exports": [],
            "created": "2026-01-01T00:00:00Z", "metamodel": "{SYSIDE_SYSML_URL}"}}"#
    ))
    .expect("validates with a warning");
    assert_eq!(validated.warnings.len(), 1);
    assert_eq!(validated.value.index, None);
}

/// The json side of the foreign-key rule: `root` or `exports` under an
/// OMG or absent metamodel is a warning naming the key, and the value is
/// dropped.
#[test]
fn root_or_exports_in_an_omg_meta_json_is_a_warning() {
    for (extra, expected) in [
        (
            r#""root": "main.sysml","#,
            vec![
                "`root` in `.meta.json` is only supported by the Syside metamodel and is ignored here",
            ],
        ),
        (
            r#""exports": ["Main"],"#,
            vec![
                "`exports` in `.meta.json` is only supported by the Syside metamodel and is ignored here",
            ],
        ),
        (
            r#""root": "main.sysml", "exports": ["Main"],"#,
            vec![
                "`root` in `.meta.json` is only supported by the Syside metamodel and is ignored here",
                "`exports` in `.meta.json` is only supported by the Syside metamodel and is ignored here",
            ],
        ),
    ] {
        for metamodel in [
            r#""metamodel": "https://www.omg.org/spec/SysML/20250201","#,
            "",
        ] {
            let validated = syside_meta(&format!(
                r#"{{"index": {{}}, {extra} {metamodel} "created": "2026-01-01T00:00:00Z"}}"#
            ))
            .unwrap_or_else(|report| panic!("{extra} {metamodel}: {report:?}"));
            assert_eq!(
                validated
                    .warnings
                    .iter()
                    .map(|w| w.message.as_str())
                    .collect::<Vec<_>>(),
                expected,
                "{extra} {metamodel}"
            );
            assert!(validated.value.root.is_none() && validated.value.exports.is_none());
            assert_eq!(validated.value.index, Some(IndexMap::new()));
        }
    }
}

/// On the json side too, `root` is held to the checks a `sources` entry
/// is held to, and a `root` that fails them is not also
/// reported missing.
#[test]
fn a_syside_meta_json_root_is_held_to_the_sources_entry_checks() {
    let report = syside_meta(&format!(
        r#"{{"root": "../up.sysml", "exports": [], "created": "2026-01-01T00:00:00Z",
            "metamodel": "{SYSIDE_SYSML_URL}"}}"#
    ))
    .expect_err("an escaping root");
    assert_eq!(
        meta_texts(&report),
        [
            "`root` `../up.sysml` is not in the form a `sources` entry takes: relative, \
             `/`-separated,\nwith no `.` or `..` component and no repeated or leading slash"
        ]
    );
}

/// An unrecognized metamodel selects the OMG shape:
/// `index` is required with the suffix naming the value, and `root` is a
/// foreign key.
#[test]
fn an_unrecognized_metamodel_reads_as_the_omg_shape() {
    let report = syside_meta(
        r#"{"root": "main.sysml", "created": "2026-01-01T00:00:00Z", "metamodel": "https://example.com/x"}"#,
    )
    .expect_err("no index");
    let texts = meta_texts(&report);
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts[0].starts_with("missing key `index` in `.meta.json`; this may be because"));
    assert!(texts[0].contains("`https://example.com/x`"));
    assert_eq!(
        texts[1],
        "`root` in `.meta.json` is only supported by the Syside metamodel and is ignored here"
    );
}

/// The caller's metamodel, when it gives one, decides the family.
#[test]
fn the_callers_metamodel_overrides_the_documents() {
    let validated =
        meta_partial(r#"{"root": "main.sysml", "exports": [], "created": "2026-01-01T00:00:00Z"}"#)
            .validate_with(".meta.json", Some(SYSIDE_SYSML_URL), true)
            .expect("the caller says Syside");
    assert_eq!(validated.warnings, []);
    assert_eq!(validated.value.root.as_deref(), Some("main.sysml"));
}

/// An OMG document keeps its meaning and its bytes. `"index": {}` is
/// `Some(empty)`, never `None`; it serializes to the bytes it was read
/// from; and the project hash is computed over those bytes.
#[test]
fn an_omg_document_with_an_empty_index_round_trips_and_hashes_the_same() {
    let meta_text = r#"{"index":{},"created":"2026-01-01T00:00:00Z"}"#;
    let raw = syside_meta(meta_text).expect("validates").value;
    assert_eq!(raw.index, Some(IndexMap::new()));
    assert_eq!(serde_json::to_string(&raw).expect("serializes"), meta_text);

    let info_text = r#"{"name":"widgets","version":"1.0.0"}"#;
    let info: InterchangeProjectInfoRaw = serde_json::from_str(info_text).expect("info");
    assert_eq!(
        project_hash_hex(&info, &raw),
        digest(&lowercase_hex(super::project_hash_str(
            serde_json::to_string(&info).expect("info"),
            meta_text
        )))
    );
}

/// Neither shape serializes the other shape's keys.
#[test]
fn both_shapes_serialize_without_the_other_shapes_keys() {
    let syside = syside_meta(SYSIDE_META).expect("validates").value;
    let text = serde_json::to_string_pretty(&syside).expect("serializes");
    assert!(!text.contains("\"index\""), "{text}");
    assert!(text.contains(r#""root": "main.sysml""#), "{text}");
    assert!(text.contains("\"exports\""), "{text}");

    let omg = syside_meta(COMPLETE_META).expect("validates").value;
    let text = serde_json::to_string_pretty(&omg).expect("serializes");
    assert!(
        !text.contains("\"root\"") && !text.contains("\"exports\""),
        "{text}"
    );
}

/// The one question a consumer asks of either shape.
#[test]
fn exported_symbols_reads_whichever_shape_the_document_has() {
    let syside = syside_meta(SYSIDE_META).expect("validates").value;
    assert_eq!(
        syside.exported_symbols().collect::<Vec<_>>(),
        ["Main", "Helper"]
    );
    let omg = syside_meta(COMPLETE_META).expect("validates").value;
    assert_eq!(omg.exported_symbols().collect::<Vec<_>>(), ["P"]);
}

#[test]
fn source_paths_of_a_syside_document_include_its_root() {
    let syside = syside_meta(SYSIDE_META).expect("validates").value;
    let paths = syside.source_paths(true);
    assert!(paths.contains("main.sysml"));
    assert_eq!(paths.len(), 1);
}

/// A Syside project's source list is the `checksum` keys that are model
/// files. Since `checksum` covers the whole archive, the readme and the license are keys too,
/// and a consumer that took every key would lex `README.md`.
#[test]
fn source_paths_of_a_root_shaped_document_are_its_model_files() {
    let raw = syside_meta(
        r#"{"root": "main.sysml", "exports": ["Main"], "created": "2026-01-01T00:00:00Z",
            "metamodel": "https://www.sysand.com/spec/SysML/20250201",
            "checksum": {
                "main.sysml": {"value": "0000000000000000000000000000000000000000000000000000000000000000", "algorithm": "SHA256"},
                "README.md": {"value": "0000000000000000000000000000000000000000000000000000000000000000", "algorithm": "SHA256"},
                "LICENSES/MIT.txt": {"value": "0000000000000000000000000000000000000000000000000000000000000000", "algorithm": "SHA256"}}}"#,
    )
    .expect("validates")
    .value;
    let mut paths: Vec<String> = raw.source_paths(true).into_iter().collect();
    paths.sort();
    assert_eq!(paths, ["main.sysml"]);

    // An OMG document's keys are all sources.
    let omg = syside_meta(COMPLETE_META).expect("validates").value;
    assert_eq!(omg.source_paths(true).len(), 1);
}

/// A `dir` or `kpar_path` usage path follows the `model.toml` rule: no `.`
/// component, `..` only at the start, and no trailing slash on a file.
#[test]
fn a_local_usage_path_follows_the_manifest_rule() {
    let directory = |dir: &str| crate::model::InterchangeProjectUsageRaw::Directory {
        dir: dir.to_owned(),
        publisher: "acme".to_owned(),
        name: "lib".to_owned(),
    };
    let kpar = |kpar_path: &str| crate::model::InterchangeProjectUsageRaw::KparPath {
        kpar_path: kpar_path.to_owned(),
        publisher: "acme".to_owned(),
        name: "lib".to_owned(),
    };
    for raw in [
        directory("."),
        directory("./lib"),
        directory("vendor/../lib"),
        kpar("vendor/./lib.kpar"),
        kpar("vendor/../lib.kpar"),
        kpar("lib.kpar/"),
    ] {
        assert_matches!(
            raw.validate(),
            Err(InterchangeProjectValidationError::InvalidUsagePath {
                publisher: _,
                name: _,
                source: _
            }),
            "{raw:?}"
        );
    }
    for raw in [
        directory("../lib"),
        directory("lib/"),
        kpar("../vendor/lib.kpar"),
    ] {
        raw.validate().expect("a normal relative path");
    }
}

#[test]
fn omg_stdlib_iri_splits_into_spec_date_and_stem() {
    assert_eq!(
        OmgStdlibIri::parse("https://www.omg.org/spec/KerML/20250201/Semantic-Library.kpar"),
        Some(OmgStdlibIri {
            spec: SpecKind::KerMl,
            date: "20250201",
            stem: "Semantic-Library",
        })
    );
    assert_eq!(
        OmgStdlibIri::parse("https://www.omg.org/spec/SysML/20250201/Systems-Library.kpar")
            .map(|parsed| parsed.spec),
        Some(SpecKind::SysMl)
    );
}

#[test]
fn omg_stdlib_iri_refuses_other_shapes() {
    for iri in [
        "https://www.omg.org/spec/SysML/baddate/Systems-Library.kpar",
        "https://www.omg.org/spec/SysML/2025020/Systems-Library.kpar",
        "https://www.omg.org/spec/SysML/20250201/a/Systems-Library.kpar",
        "https://www.omg.org/spec/SysML/20250201/.kpar",
        "https://www.omg.org/spec/SysML/20250201/Systems-Library.kpar?x",
        "https://example.com/spec/SysML/20250201/Systems-Library.kpar",
    ] {
        assert_eq!(OmgStdlibIri::parse(iri), None, "`{iri}`");
    }
}
