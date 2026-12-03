// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

use std::{
    io::{Read as _, Write as _},
    num::NonZeroU64,
    sync::Arc,
};

use url::Url;

use crate::{
    auth::{HTTPAuthentication, Unauthenticated},
    cancel::CancellationToken,
    context::ProjectContext,
    lock::Source,
    project::{
        KparMeta, ProjectRead as _, ProjectReadAsync as _,
        reqwest_kpar_download::{ReqwestIndexKparDownloadedProject, ReqwestKparDownloadedError},
    },
    resolve::net_utils::create_reqwest_client,
    utils::sha256_lowercase_hex,
};

use super::ReqwestRemoteKparDownloadedProject;

fn digest(hex: &str) -> crate::utils::Sha256HexDigest {
    crate::utils::Sha256HexDigest::parse(hex.to_owned()).unwrap()
}

impl<Policy: HTTPAuthentication> ReqwestRemoteKparDownloadedProject<Policy> {
    /// True iff the archive has been downloaded and verified against the
    /// expected digest and size (if present).
    fn is_downloaded_and_verified(&self) -> bool {
        self.downloaded_verified.initialized()
    }
}

#[test]
fn basic_download_request() -> Result<(), Box<dyn std::error::Error>> {
    let buf = {
        let mut cursor = std::io::Cursor::new(vec![]);
        let mut zip = zip::ZipWriter::new(&mut cursor);

        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            // TODO: why set permissions explicitly here?
            .unix_permissions(0o755);

        zip.start_file("some_root_dir/.project.json", options)?;
        zip.write_all(br#"{"name":"basic_download_request","version":"1.2.3"}"#)?;
        zip.start_file("some_root_dir/.meta.json", options)?;
        zip.write_all(br#"{"index":{},"created":"2000-01-01T00:00:00Z"}"#)?;
        zip.start_file("some_root_dir/test.sysml", options)?;
        zip.write_all(b"package Test;")?;

        zip.finish().unwrap();

        cursor.flush()?;
        cursor.into_inner()
    };

    let mut server = mockito::Server::new();

    let url = Url::parse(&server.url()).unwrap();

    let get_kpar = server
        .mock("GET", "/basic_download_request.kpar")
        .with_status(200)
        .with_header("content-type", "application/zip")
        .with_body(&buf)
        .expect(1)
        .create();

    let project = ReqwestRemoteKparDownloadedProject::new_guess_root(
        Url::parse(&format!("{url}basic_download_request.kpar"))?,
        create_reqwest_client()?,
        Arc::new(Unauthenticated {}),
        None,
    )
    .to_tokio_sync(
        Arc::new(
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
        ),
        CancellationToken::new(),
    );

    let (Some(info), Some(meta)) = project
        .get_project()?
        .and_then(crate::project::ProjectDefinition::into_json)
        .unzip()
    else {
        panic!()
    };

    assert_eq!(info.name, "basic_download_request");
    assert_eq!(meta.created, "2000-01-01T00:00:00Z");

    let mut src = String::new();
    project
        .read_source("test.sysml")?
        .read_to_string(&mut src)?;

    assert_eq!(src, "package Test;");

    get_kpar.assert();

    Ok(())
}

/// Two concurrent `ensure_downloaded_verified` calls on the same project must
/// fan in to a single download.
///
/// Asserts that both futures resolve `Ok(())`, the server saw exactly one
/// kpar fetch, and the downloaded archive parses and exposes the expected
/// project.
#[test]
fn concurrent_downloads_fan_in_to_single_fetch() -> Result<(), Box<dyn std::error::Error>> {
    let kpar_bytes = {
        let mut cursor = std::io::Cursor::new(vec![]);
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .unix_permissions(0o755);
        zip.start_file(".project.json", options)?;
        zip.write_all(br#"{"name":"concurrent","version":"1.0.0"}"#)?;
        zip.start_file(".meta.json", options)?;
        zip.write_all(br#"{"index":{},"created":"2000-01-01T00:00:00Z"}"#)?;
        zip.finish().unwrap();
        cursor.flush()?;
        cursor.into_inner()
    };
    let expected_digest = sha256_lowercase_hex(&kpar_bytes);

    let mut server = mockito::Server::new();
    let url = Url::parse(&server.url())?;

    // `expect(1)` pins the invariant: exactly one request reaches the
    // server, even under racing callers.
    let get_kpar = server
        .mock("GET", "/concurrent.kpar")
        .with_status(200)
        .with_header("content-type", "application/zip")
        .with_body(&kpar_bytes)
        .expect(1)
        .create();

    let project = Arc::new(ReqwestRemoteKparDownloadedProject::new_guess_root(
        Url::parse(&format!("{url}concurrent.kpar"))?,
        create_reqwest_client()?,
        Arc::new(Unauthenticated {}),
        Some(KparMeta {
            size_bytes: NonZeroU64::new(kpar_bytes.len() as u64).unwrap(),
            sha256_hex: digest(&expected_digest),
        }),
    ));

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;

    // Two futures enter `ensure_downloaded_verified` together; the `OnceCell`
    // must fan them into one download.
    let p1 = Arc::clone(&project);
    let p2 = Arc::clone(&project);
    let (r1, r2) = runtime.block_on(futures::future::join(
        p1.ensure_downloaded_verified(),
        p2.ensure_downloaded_verified(),
    ));
    r1?;
    r2?;

    get_kpar.assert();

    // The downloaded archive must parse.
    let Some(definition) = runtime.block_on(project.get_project_async())? else {
        panic!("installed archive failed to expose project");
    };
    assert_eq!(definition.name(), "concurrent");

    Ok(())
}

#[test]
fn expected_size_mismatch_rejects_download() -> Result<(), Box<dyn std::error::Error>> {
    let kpar_bytes = {
        let mut cursor = std::io::Cursor::new(vec![]);
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .unix_permissions(0o755);
        zip.start_file(".project.json", options)?;
        zip.write_all(br#"{"name":"size-mismatch","version":"1.0.0"}"#)?;
        zip.start_file(".meta.json", options)?;
        zip.write_all(br#"{"index":{},"created":"2000-01-01T00:00:00Z"}"#)?;
        zip.finish().unwrap();
        cursor.flush()?;
        cursor.into_inner()
    };
    let expected_digest = sha256_lowercase_hex(&kpar_bytes);
    let wrong_size = NonZeroU64::new(kpar_bytes.len() as u64 - 1).unwrap();

    let mut server = mockito::Server::new();
    let url = Url::parse(&server.url())?;

    let get_kpar = server
        .mock("GET", "/size-mismatch.kpar")
        .with_status(200)
        .with_header("content-type", "application/zip")
        .with_body(&kpar_bytes)
        .expect(1)
        .create();

    let project = ReqwestRemoteKparDownloadedProject::new_guess_root(
        Url::parse(&format!("{url}size-mismatch.kpar"))?,
        create_reqwest_client()?,
        Arc::new(Unauthenticated {}),
        Some(KparMeta {
            size_bytes: wrong_size,
            sha256_hex: digest(&expected_digest),
        }),
    );

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;

    runtime.block_on(async {
        match project.ensure_downloaded_verified().await {
            Err(ReqwestKparDownloadedError::SizeMismatch {
                expected,
                actual,
                url: _,
            }) => {
                assert_eq!(expected, wrong_size.get());
                assert_eq!(actual, kpar_bytes.len() as u64);
            }
            other => panic!("expected SizeMismatch for wrong kpar size, got {other:?}"),
        }
    });

    assert!(
        !project.is_downloaded_and_verified(),
        "size mismatch must not be reported as success"
    );
    get_kpar.assert();

    Ok(())
}

#[test]
fn index_kpar_source_roundtrips_digest_and_size() -> Result<(), Box<dyn std::error::Error>> {
    let index_kpar = "https://example.com/project.kpar";
    let index_kpar_size = NonZeroU64::new(1234).unwrap();
    let index_kpar_digest = "a".repeat(64);

    let project = ReqwestIndexKparDownloadedProject::new(
        Url::parse(index_kpar).unwrap(),
        create_reqwest_client()?,
        Arc::new(Unauthenticated {}),
        index_kpar_size,
        digest(&index_kpar_digest),
    );

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let sources = runtime.block_on(project.sources_async(&ProjectContext::default()))?;

    assert_eq!(
        sources,
        vec![Source::IndexKpar {
            index_kpar: fluent_uri::Iri::parse(index_kpar).unwrap().into(),
            kpar_size: index_kpar_size,
            kpar_digest: digest(&index_kpar_digest),
        }]
    );

    Ok(())
}

/// Userinfo in a remote kpar URL is kept verbatim in the lockfile source.
/// Intended: the URL (password included) is what the user wrote in
/// `.project.json` or `sysand.toml`, which are not secret.
#[test]
fn remote_kpar_sources_keep_userinfo_verbatim() -> Result<(), Box<dyn std::error::Error>> {
    let remote_kpar = "https://user:pass@example.com/project.kpar";
    let kpar_size = NonZeroU64::new(1234).unwrap();
    let kpar_digest = "a".repeat(64);

    let project = ReqwestRemoteKparDownloadedProject::new_guess_root(
        Url::parse(remote_kpar)?,
        create_reqwest_client()?,
        Arc::new(Unauthenticated {}),
        Some(KparMeta {
            size_bytes: kpar_size,
            sha256_hex: digest(&kpar_digest),
        }),
    );

    let sources = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(project.sources_async(&ProjectContext::default()))?;

    assert_eq!(
        sources,
        vec![Source::RemoteKpar {
            remote_kpar: fluent_uri::Iri::parse(remote_kpar).unwrap().into(),
            kpar_size,
            kpar_digest: digest(&kpar_digest),
        }]
    );
    Ok(())
}
