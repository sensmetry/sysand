// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

use std::assert_matches;
use std::{error::Error, io::Write as _};

use camino_tempfile::tempdir;
use fluent_uri::Iri;

use crate::test_fs;
use crate::{
    config::{Config, ConfigProject, Index, OverrideSource, local_fs},
    index_location::IndexSource,
    project::utils::wrapfs,
};

fn checked_dir(path: &str) -> crate::paths::DirectoryPath {
    crate::paths::DirectoryPath::parse(path).unwrap()
}

fn iri(iri: &str) -> Iri<String> {
    Iri::parse(iri).unwrap().into()
}

#[test]
fn load_configs() -> Result<(), Box<dyn Error>> {
    let dir = tempdir()?;
    let config_path = dir.path().join(local_fs::CONFIG_FILE);
    let mut config_file = wrapfs::File::create(config_path)?;
    let config = Config {
        indexes: vec![Index::new_url(
            IndexSource::parse("http://www.example.com").unwrap(),
        )],
        projects: vec![],
    };
    config_file.write_all(toml::to_string_pretty(&config)?.as_bytes())?;

    // `None` user config: `load_configs` itself would read the
    // developer's real `~/.config/sysand/sysand.toml` and make the
    // assertion environment-dependent.
    let config_read = local_fs::load_configs_from(None, dir.path())?;

    assert_eq!(config_read, config);

    Ok(())
}

#[test]
fn load_configs_merges_user_config_before_working_dir() -> Result<(), Box<dyn Error>> {
    let user_dir = tempdir()?;
    let user_path = user_dir.path().join(local_fs::CONFIG_FILE);
    let user_config = Config {
        indexes: vec![Index::new_url(
            IndexSource::parse("http://user.example.com").unwrap(),
        )],
        projects: vec![],
    };
    wrapfs::write(&user_path, toml::to_string(&user_config)?)?;

    let working_dir = tempdir()?;
    let working_config = Config {
        indexes: vec![Index::new_url(
            IndexSource::parse("http://working.example.com").unwrap(),
        )],
        projects: vec![],
    };
    wrapfs::write(
        working_dir.path().join(local_fs::CONFIG_FILE),
        toml::to_string(&working_config)?,
    )?;

    let config_read = local_fs::load_configs_from(Some(&user_path), working_dir.path())?;

    let mut expected = user_config;
    expected.merge(working_config);
    assert_eq!(config_read, expected);

    Ok(())
}

#[test]
fn get_config_defaults_where_read_config_fails() -> Result<(), Box<dyn Error>> {
    let dir = tempdir()?;
    let missing = dir.path().join(local_fs::CONFIG_FILE);

    // A directory is not a configuration file either.
    for path in [missing.as_path(), dir.path()] {
        assert_eq!(local_fs::get_config(path)?, Config::default());
        let err = local_fs::read_config(path).unwrap_err();
        assert_matches!(err, local_fs::ConfigReadError::Io(_), "{path}: {err:?}");
        assert!(err.to_string().contains(path.as_str()), "{err}");
    }

    Ok(())
}

#[test]
fn add_project_source_to_config() -> Result<(), Box<dyn Error>> {
    let dir = tempdir()?;
    let config_path = dir.path().join(local_fs::CONFIG_FILE);
    let iri = iri("urn:kpar:test");
    let source = OverrideSource::LocalSrc {
        src_path: checked_dir("local/test"),
    };

    local_fs::add_project_source_to_config(&config_path, iri.borrow(), &source)?;

    let config = Config {
        indexes: vec![],
        projects: vec![ConfigProject {
            identifiers: vec![iri],
            sources: vec![source],
        }],
    };

    assert_eq!(
        config,
        toml::from_str(wrapfs::read_to_string(config_path)?.as_str())?,
    );

    Ok(())
}

#[test]
fn remove_project_source_from_config() -> Result<(), Box<dyn Error>> {
    let dir = tempdir()?;
    let config_path = dir.path().join(local_fs::CONFIG_FILE);
    let mut config_file = wrapfs::File::create(&config_path)?;
    let iri = iri("urn:kpar:test");
    let source = OverrideSource::LocalSrc {
        src_path: checked_dir("local/test"),
    };
    let config = Config {
        indexes: vec![],
        projects: vec![ConfigProject {
            identifiers: vec![iri.clone()],
            sources: vec![source],
        }],
    };
    config_file.write_all(toml::to_string_pretty(&config)?.as_bytes())?;

    local_fs::remove_project_source_from_config(&config_path, iri.borrow())?;

    assert!(!test_fs::is_file(&config_path));

    Ok(())
}

#[test]
fn adding_a_project_source_refuses_an_invalid_config() -> Result<(), Box<dyn Error>> {
    let dir = tempdir()?;
    let path = dir.path().join(local_fs::CONFIG_FILE);
    let invalid = "[[project]]\nidentifiers = 5\n";
    wrapfs::write(&path, invalid)?;

    let source = OverrideSource::Editable {
        editable: checked_dir("local/dep"),
    };
    let result =
        local_fs::add_project_source_to_config(&path, Iri::parse("urn:kpar:b").unwrap(), &source);

    assert_matches!(result, Err(local_fs::ConfigProjectSourceError::Invalid(_)));
    assert_eq!(wrapfs::read_to_string(&path)?, invalid);
    assert_matches!(
        local_fs::remove_project_source_from_config(&path, Iri::parse("urn:kpar:a").unwrap()),
        Err(local_fs::ConfigProjectSourceError::Invalid(_))
    );
    assert_eq!(wrapfs::read_to_string(&path)?, invalid);
    Ok(())
}

/// A local source path takes the rule of a usage path: no `.` component,
/// `..` only at the start, no trailing slash on a file, and relative.
#[test]
fn a_local_source_path_follows_the_usage_path_rule() -> Result<(), Box<dyn Error>> {
    let dir = tempdir()?;
    let config_path = dir.path().join(local_fs::CONFIG_FILE);
    let config = |source: &str| {
        format!(
            r#"[[project]]
identifiers = ["urn:kpar:dep"]
sources = [{{ {source} }}]
"#
        )
    };
    for source in [
        r#"kpar_path = "../aaa/.././a.kpar""#,
        r#"src_path = "./dep""#,
        r#"kpar_path = "../a.kpar/""#,
        r#"editable = "/abs/dep""#,
    ] {
        wrapfs::write(&config_path, config(source))?;
        let err = local_fs::read_config(&config_path).expect_err(source);
        let local_fs::ConfigReadError::Toml(_, err) = err else {
            panic!("{source}: {err:?}");
        };
        assert!(err.message().starts_with("path `"), "{source}: {err}");
    }
    for source in [r#"kpar_path = "../a.kpar""#, r#"editable = "dep/""#] {
        wrapfs::write(&config_path, config(source))?;
        local_fs::read_config(&config_path)?;
    }
    Ok(())
}
