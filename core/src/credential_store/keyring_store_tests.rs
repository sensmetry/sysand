// SPDX-License-Identifier: MIT OR Apache-2.0
// SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

//! Tests of the locked blob store logic against an in-memory backend, so
//! they run headlessly without a real OS keyring.

use camino::Utf8PathBuf;
use camino_tempfile::tempdir;

use std::{assert_matches, time::Duration};

use super::{BlobBackend, LockedBlobStore, lock_path_from_dirs};
use crate::credential_store::test_support::InMemoryBlobBackend;
use crate::credential_store::{CredentialRecord, CredentialScheme, CredentialStoreError};

impl<B: BlobBackend> LockedBlobStore<B> {
    /// Override the bounded lock wait.
    #[must_use]
    fn with_lock_timing(mut self, timeout: Duration, poll_interval: Duration) -> Self {
        self.lock_timeout = timeout;
        self.lock_poll_interval = poll_interval;
        self
    }
}

fn record(key: &str, secret: &str) -> CredentialRecord {
    CredentialRecord {
        key: key.to_owned(),
        globs: vec![format!("{key}**")],
        scheme: CredentialScheme::Bearer,
        secret: secret.to_owned(),
        expires_at: None,
        subject: None,
        token_name: None,
        token_prefix: None,
        validated: Vec::new(),
        extra: serde_json::Map::new(),
    }
}

fn store_at(
    backend: InMemoryBlobBackend,
    dir: &camino_tempfile::Utf8TempDir,
) -> LockedBlobStore<InMemoryBlobBackend> {
    LockedBlobStore::new(backend, dir.path().join("credentials.lock"))
}

#[test]
fn read_modify_write_persists_records() {
    let dir = tempdir().unwrap();
    let backend = InMemoryBlobBackend::default();
    let store = store_at(backend.clone(), &dir);

    assert_eq!(store.list().unwrap(), []);
    store.upsert(record("https://a.example/", "tok-a")).unwrap();
    store.upsert(record("https://b.example/", "tok-b")).unwrap();
    store
        .upsert(record("https://a.example/", "tok-a2"))
        .unwrap();

    // A second store over the same backend sees the same records.
    let other = store_at(backend.clone(), &dir);
    let records = other.list().unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].secret, "tok-a2");

    let store = other;
    assert!(store.remove("https://a.example/").unwrap());
    assert!(!store.remove("https://a.example/").unwrap());
    assert_eq!(store.list().unwrap().len(), 1);
    assert_eq!(store.list().unwrap()[0].key, "https://b.example/");

    // Removing the last record deletes the backend entry outright.
    assert!(store.remove("https://b.example/").unwrap());
    assert_eq!(
        backend.contents(),
        None,
        "empty store must delete the entry"
    );
}

#[test]
fn corrupt_blob_fails_closed_and_is_not_clobbered() {
    let dir = tempdir().unwrap();
    let backend = InMemoryBlobBackend::with_contents("not json at all");
    let store = store_at(backend.clone(), &dir);

    assert_matches!(store.list().unwrap_err(), CredentialStoreError::Unreadable);
    assert_matches!(
        store
            .upsert(record("https://a.example/", "tok"))
            .unwrap_err(),
        CredentialStoreError::Unreadable
    );
    assert_matches!(
        store.remove("https://a.example/").unwrap_err(),
        CredentialStoreError::Unreadable
    );
    assert_eq!(
        backend.contents().as_deref(),
        Some("not json at all"),
        "a failed operation must never overwrite the stored blob"
    );
}

#[test]
fn lock_wait_is_bounded() {
    let dir = tempdir().unwrap();
    let lock_path: Utf8PathBuf = dir.path().join("credentials.lock");
    let store = LockedBlobStore::new(InMemoryBlobBackend::default(), lock_path.clone())
        .with_lock_timing(Duration::from_millis(100), Duration::from_millis(10));

    // Hold the advisory lock on a separate file descriptor; flock and
    // LockFileEx contend per open file description, also in-process.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .unwrap();
    file.try_lock().unwrap();

    let err = store
        .upsert(record("https://a.example/", "tok"))
        .unwrap_err();
    assert_matches!(err, CredentialStoreError::LockTimeout { path: _ });
    file.unlock().unwrap();

    // Once released, the operation succeeds.
    store.upsert(record("https://a.example/", "tok")).unwrap();
}

#[test]
fn lock_path_prefers_state_then_data_local_then_home() {
    // Pure precedence check: no process-env mutation. The session-scoped
    // XDG_RUNTIME_DIR is deliberately not a candidate (two same-user
    // processes with different environments must lock the same file).
    let state = Some(std::path::PathBuf::from("/xdg/state"));
    let data_local = Some(std::path::PathBuf::from("/xdg/data-local"));
    let home = Some(std::path::PathBuf::from("/home/user"));

    assert_eq!(
        lock_path_from_dirs(state, data_local.clone(), home.clone()).unwrap(),
        Utf8PathBuf::from("/xdg/state/sysand/credentials.lock")
    );
    assert_eq!(
        lock_path_from_dirs(None, data_local, home.clone()).unwrap(),
        Utf8PathBuf::from("/xdg/data-local/sysand/credentials.lock")
    );
    assert_eq!(
        lock_path_from_dirs(None, None, home).unwrap(),
        Utf8PathBuf::from("/home/user/.sysand/credentials.lock")
    );
    assert_matches!(
        lock_path_from_dirs(None, None, None).unwrap_err(),
        CredentialStoreError::NoLockDir
    );
}

#[test]
fn shared_lock_lets_reads_through_but_blocks_writes() {
    let dir = tempdir().unwrap();
    let lock_path: Utf8PathBuf = dir.path().join("credentials.lock");
    let store = LockedBlobStore::new(InMemoryBlobBackend::default(), lock_path.clone())
        .with_lock_timing(Duration::from_millis(100), Duration::from_millis(10));
    store.upsert(record("https://a.example/", "tok")).unwrap();

    // Hold a shared lock on a separate file descriptor, like a concurrent
    // `list` would.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .unwrap();
    file.try_lock_shared().unwrap();

    // Reads take the shared lock and proceed alongside another reader...
    assert_eq!(store.list().unwrap().len(), 1);
    // ...while read-modify-write needs the exclusive lock and times out.
    let err = store
        .upsert(record("https://b.example/", "tok"))
        .unwrap_err();
    assert_matches!(err, CredentialStoreError::LockTimeout { path: _ });
    file.unlock().unwrap();
}

#[test]
fn exclusive_lock_blocks_reads() {
    let dir = tempdir().unwrap();
    let lock_path: Utf8PathBuf = dir.path().join("credentials.lock");
    let store = LockedBlobStore::new(InMemoryBlobBackend::default(), lock_path.clone())
        .with_lock_timing(Duration::from_millis(100), Duration::from_millis(10));

    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .unwrap();
    file.try_lock().unwrap();

    // A writer holds the exclusive lock: the shared read must wait it out
    // (bounded), never read a half-written store.
    let err = store.list().unwrap_err();
    assert_matches!(err, CredentialStoreError::LockTimeout { path: _ });
    file.unlock().unwrap();
    assert_eq!(store.list().unwrap(), []);
}

#[cfg(all(
    feature = "keyring",
    not(all(target_os = "linux", target_env = "musl"))
))]
#[test]
fn map_keyring_error_covers_the_taxonomy() {
    use super::map_keyring_error;

    // `PlatformFailure` (for example no Secret Service daemon) means "no
    // usable backend": callers may fall back to `SYSAND_CRED_*`.
    assert_matches!(
        map_keyring_error(keyring::Error::PlatformFailure("no daemon".into())),
        CredentialStoreError::BackendAbsent { source: _ }
    );
    // A present-but-locked/denied backend must be surfaced.
    assert_matches!(
        map_keyring_error(keyring::Error::NoStorageAccess("locked".into())),
        CredentialStoreError::BackendDenied { source: _ }
    );
    // The platform size backstop maps to the same error as the size gate.
    assert_matches!(
        map_keyring_error(keyring::Error::TooLong("secret".to_owned(), 2560)),
        CredentialStoreError::BlobTooLarge
    );
    // Corrupt or ambiguous entries read as an unreadable store.
    assert_matches!(
        map_keyring_error(keyring::Error::BadEncoding(vec![0xff])),
        CredentialStoreError::Unreadable
    );
    assert_matches!(
        map_keyring_error(keyring::Error::Ambiguous(Vec::new())),
        CredentialStoreError::Unreadable
    );
    // Anything else is surfaced as a denied backend, never a fallback.
    assert_matches!(
        map_keyring_error(keyring::Error::NoDefaultStore),
        CredentialStoreError::BackendDenied { source: _ }
    );
}

#[test]
fn concurrent_writers_do_not_lose_records() {
    let dir = tempdir().unwrap();
    let backend = InMemoryBlobBackend::default();
    let lock_path: Utf8PathBuf = dir.path().join("credentials.lock");

    // 4 writers x 2 records: enough to lose an update without the lock,
    // while the final blob stays under the Windows UTF-16 size cap, which
    // is enforced on every write there (8 short records is ~900 of the
    // 1280 allowed UTF-16 units).
    let handles: Vec<_> = (0..4)
        .map(|writer| {
            let backend = backend.clone();
            let lock_path = lock_path.clone();
            std::thread::spawn(move || {
                let store = LockedBlobStore::new(backend, lock_path);
                for i in 0..2 {
                    store
                        .upsert(record(&format!("https://w{writer}.example/{i}/"), "tok"))
                        .unwrap();
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }

    let store = store_at(backend, &dir);
    assert_eq!(store.list().unwrap().len(), 8);
}
