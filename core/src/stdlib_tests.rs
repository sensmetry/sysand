// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

use crate::model::{OmgStdlibIri, SpecKind};

use super::{STD_LIB_ASSETS_20250201, is_known_std_lib};

#[test]
fn every_embedded_std_lib_is_known() {
    for (iri, _info, _meta) in STD_LIB_ASSETS_20250201 {
        let parsed = OmgStdlibIri::parse(iri).expect("an embedded IRI is stdlib-shaped");
        assert!(is_known_std_lib(parsed.spec, parsed.stem), "`{iri}`");
    }
}

#[test]
fn a_std_lib_is_known_only_under_its_own_spec() {
    assert!(is_known_std_lib(SpecKind::SysMl, "Systems-Library"));
    assert!(!is_known_std_lib(SpecKind::KerMl, "Systems-Library"));
    assert!(is_known_std_lib(SpecKind::KerMl, "Semantic-Library"));
    assert!(!is_known_std_lib(SpecKind::SysMl, "Semantic-Library"));
}
