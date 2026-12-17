//! Runtime reads a wrapped Home's archive key from its unlocked vault.
//! The fenced object-provider reads the existing plaintext key until Unit 9
//! supplies its data key from Runtime. Unit 10 removes the plaintext file.

use super::*;
use crate::auth_state_files::*;
use crate::home_key_custody::{WrappedHomeKeyEnvelopeV1 as Envelope, *};
use anyhow::{ensure, Result};
use elastos_identity::object_helper_process;
use subtle::ConstantTimeEq;

const PURPOSE: &str = "recovery-archive";
const PENDING_ENVELOPE_NAME: &str = ".recovery-archive.key.enc.pending";

#[cfg(test)]
mod tests;

fn legacy_or_new(path: &Path, persist: bool) -> Result<Key> {
    let mut key = Key::default();
    if observe_optional_regular_file_identity(path, PURPOSE)?.is_some() {
        let mut file = open_secret_key(path)?;
        ensure!(file.metadata()?.len() == 32, "invalid recovery archive key");
        file.read_exact(&mut *key)?;
    } else {
        ensure!(!object_helper_process(), OBJECT_HELPER_RECOVERY_KEY_REFUSAL);
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut *key);
        if persist {
            write_secret_bytes_atomic(path, key.as_ref())?.context("archive key changed")?;
        }
    }
    Ok(key)
}

fn lock_directory(dir: &Path, path: &Path) -> Result<File> {
    let parent = path.parent().context("missing archive directory")?;
    ensure_regular_auth_parent(dir, parent)?;
    let file = open_auth_directory(parent)?;
    if !object_helper_process() {
        file.lock()?;
    }
    Ok(file)
}

/// Runtime prepares an existing key before launch. The helper only reads it.
pub(crate) fn prepare_object_helper_key(dir: &Path) -> Result<()> {
    let path = recovery_archive_key_path(dir)?;
    if observe_optional_regular_file_identity(&path, PURPOSE)?.is_some() {
        let _guard = lock_directory(dir, &path)?;
        open_secret_key(&path)?;
    }
    Ok(())
}

// Under the directory lock, only a Home without a live vault can start migration.
fn envelope_present(dir: &Path, enc: &Path) -> Result<bool> {
    let present = observe_optional_regular_file_identity(enc, PURPOSE)?.is_some();
    ensure!(
        present || !HomeKeyVault::is_unlocked(dir),
        "the wrapped recovery archive key is missing"
    );
    Ok(present)
}

pub fn load_or_create_recovery_archive_key(dir: &Path) -> Result<Key> {
    let path = recovery_archive_key_path(dir)?;
    let _guard = lock_directory(dir, &path)?;
    let enc = path.with_extension("key.enc");
    if envelope_present(dir, &enc)? || pending_present(&enc)? {
        if object_helper_process() {
            return legacy_or_new(&path, false);
        }
        return HomeKeyVault::archive_key(dir);
    }
    legacy_or_new(&path, true)
}

#[cfg(all(target_os = "linux", not(elastos_unsupported_os_check)))]
impl HomeKeyVault {
    /// Called by explicit data removal while the installer holds its writer lock.
    pub fn remove_home_kek(dir: &Path) -> Result<()> {
        let path = recovery_archive_key_path(dir)?.with_extension("key.enc");
        let _guard = lock_directory(dir, &path)?;
        let pending = pending_present(&path)?;
        let saved = observe_optional_regular_file_identity(&path, PURPOSE)?.is_some();
        ensure!(!(saved && pending), "conflicting Home key envelopes");
        let envelope = if pending {
            path.with_file_name(PENDING_ENVELOPE_NAME)
        } else {
            path
        };
        let backend = Envelope::read(&envelope, PURPOSE)?;
        ensure!(
            !pending || backend.backend_name() == PLATFORM_BACKEND,
            "invalid pending Home key"
        );
        if backend.backend_name() == PLATFORM_BACKEND {
            let did = elastos_identity::load_existing_did(dir)
                .context("restore the Home identity before removing the Home key")?
                .1;
            crate::home_kek_platform::remove_home_kek(&did)?;
        }
        Ok(())
    }
}

fn pending_present(enc: &Path) -> Result<bool> {
    Ok(
        observe_optional_regular_file_identity(
            &enc.with_file_name(PENDING_ENVELOPE_NAME),
            PURPOSE,
        )?
        .is_some(),
    )
}

// The directory lock covers lookup, staging, insert, verification and rename.
// A failed lookup is not absence. Only an explicit miss permits a fresh key.
fn seal_platform(
    path: &Path,
    did: &str,
    existing: Option<Key>,
    insert: impl FnOnce(&Key) -> Result<Key>,
) -> Result<(Key, Key)> {
    let enc = path.with_extension("key.enc");
    let pending = enc.with_file_name(PENDING_ENVELOPE_NAME);
    let staged = if pending_present(&enc)? {
        let envelope = Envelope::read(&pending, PURPOSE)?;
        ensure!(
            envelope.backend_name() == PLATFORM_BACKEND,
            "invalid pending Home key"
        );
        Some(envelope)
    } else {
        None
    };
    let (kek, archive) = match (staged, existing) {
        (Some(envelope), Some(kek)) => {
            let archive = envelope.open(did, &kek)?;
            (kek, archive)
        }
        // With no item the pending key was never committed. Restage from
        // the retained archive, or generate a key for an unused Home.
        (_, stored) => {
            let salt = rand::random();
            let archive = legacy_or_new(path, false)?;
            let fresh = stored.is_none();
            let kek = match stored {
                Some(key) => key, // A previous Runtime inserted before staging.
                None => PlatformKek.home_kek(did, &salt, true)?,
            };
            let envelope =
                Envelope::wrap_named(PLATFORM_BACKEND, (PURPOSE, did), salt, &kek, &archive)?;
            write_secret_json_atomic(&pending, &envelope)?;
            if fresh {
                let saved = insert(&kek)?;
                ensure!(
                    bool::from(kek.ct_eq(&*saved)),
                    "Home key verification failed"
                );
            }
            (kek, archive)
        }
    };
    if observe_optional_regular_file_identity(path, PURPOSE)?.is_some() {
        verify_retained_archive_key(path, &archive)?;
    }
    std::fs::rename(&pending, &enc)?;
    sync_parent_directory(&enc)?;
    let verified = Envelope::read(&enc, PURPOSE)?.open(did, &kek)?;
    ensure!(
        bool::from(archive.ct_eq(&*verified)),
        "the saved key differs from the recovery archive key"
    );
    Ok((kek, verified))
}

pub(crate) fn unlock(
    dir: &Path,
    backend: impl HomeKekBackend,
    probe: fn() -> PlatformKekAvailability,
) -> Result<(HomeKeyVault, File)> {
    ensure!(!object_helper_process(), "only Runtime can unlock Home");
    ensure!(
        cfg!(feature = "passphrase-unlock"),
        PASSPHRASE_UNLOCK_DISABLED
    );
    let did = elastos_identity::load_existing_did(dir)?.1;
    let path = recovery_archive_key_path(dir)?;
    let guard = lock_directory(dir, &path)?;
    let enc = path.with_extension("key.enc");
    let (kek, archive) = if envelope_present(dir, &enc)? {
        let envelope = Envelope::read(&enc, PURPOSE)?;
        let kek = envelope_kek(
            envelope.backend_name(),
            false,
            backend,
            &did,
            &envelope.salt,
        )?;
        let key = envelope.open(&did, &kek)?;
        (kek, key)
    } else if pending_present(&enc)? || sealing_kek_backend(probe()) == PLATFORM_BACKEND {
        let stored = crate::home_kek_platform::existing_platform_kek(&did)?;
        seal_platform(&path, &did, stored, |key| {
            seal_or_unseal_platform_kek(&did, Some(key))
        })?
    } else {
        let salt = rand::random();
        let key = legacy_or_new(&path, false)?;
        let name = "passphrase";
        let kek = envelope_kek(name, true, backend, &did, &salt)?;
        write_secret_json_atomic(
            &enc,
            &Envelope::wrap_named(name, (PURPOSE, &did), salt, &kek, &key)?,
        )?;
        let verified = Envelope::read(&enc, PURPOSE)?.open(&did, &kek)?;
        ensure!(
            bool::from(key.ct_eq(&*verified)),
            "the saved key differs from the recovery archive key"
        );
        (kek, key)
    };
    if observe_optional_regular_file_identity(&path, PURPOSE)?.is_some() {
        verify_retained_archive_key(&path, &archive)?;
    }
    Ok((HomeKeyVault { _kek: kek, archive }, guard))
}

#[cfg(test)]
#[test]
fn locked_archive_refuses_attach_without_creating_plaintext() -> anyhow::Result<()> {
    use super::*;
    let source = tempfile::tempdir()?;
    let mut protection = store_test_principal_root_protection(source.path(), "person:local:owner");
    let archive = protection.protectors[0].archive.take().unwrap();
    let kit = recovery_kit_from_archive(source.path(), &archive)?;
    let home = tempfile::tempdir()?;
    let plain = recovery_archive_key_path(home.path())?;
    std::fs::create_dir_all(plain.parent().unwrap())?;
    write_secret_bytes_atomic(&plain.with_extension("key.enc"), b"{}")?;
    let result = attach_recovery_archive(home.path(), &mut protection, &kit);
    assert!(result.is_err() && !plain.exists());
    Ok(())
}

#[cfg(test)]
#[cfg(feature = "passphrase-unlock")]
#[test]
fn archive_migration_and_crash_recovery() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;

    let plain = super::recovery_archive_key_path(dir)?;
    let enc = plain.with_extension("key.enc");
    let original = load_or_create_recovery_archive_key(dir)?;
    let mut held = File::open(&plain)?;
    let unlock = |s: &str| {
        HomeKeyVault::unlock_with_probe(dir, zeroize::Zeroizing::new(s.into()), || {
            PlatformKekAvailability::Unavailable
        })
    };
    let phrase = "twelve chars";
    assert!(zeroize::Zeroizing::new("ééééééééééé".to_owned())
        .derive_passphrase_kek(&[0; 16])
        .is_err());
    assert!(unlock("ééééééééééé").is_err());
    // Before rename only a partial temporary file can survive. After rename
    // the envelope is complete, even if verification and publication never run.
    std::fs::write(
        enc.with_file_name(".recovery-archive.key.enc.1.2.tmp"),
        b"{",
    )?;
    AUTH_STATE_WRITE_HOOKS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .insert(
            plain.canonicalize()?.with_extension("key.enc"),
            Box::new(|_| anyhow::bail!("interrupted after rename")),
        );
    assert_eq!(
        unlock(phrase).unwrap_err().to_string(),
        "interrupted after rename"
    );
    assert!(enc.exists() && !HomeKeyVault::is_unlocked(dir));
    unlock(phrase)?;
    assert!(HomeKeyVault::is_unlocked(&dir.join(".")));
    assert!(plain.exists() && enc.metadata()?.permissions().mode() & 0o777 == 0o600);
    let mut retained = Key::default();
    held.read_exact(&mut *retained)?;
    assert!(retained == original);
    write_secret_bytes_atomic(&plain, &[1; 32])?;
    assert!(load_or_create_recovery_archive_key(dir)? == original);
    HomeKeyVault::lock(dir);
    let error = load_or_create_recovery_archive_key(dir).err().unwrap();
    assert!(error.is::<HomeLockedError>());
    assert!(unlock(phrase).is_err() && plain.exists() && enc.exists());
    write_secret_bytes_atomic(&plain, original.as_ref())?;
    assert!(unlock("wrong phrase").is_err() && !HomeKeyVault::is_unlocked(dir));
    unlock(phrase)?;
    assert!(plain.exists() && original == load_or_create_recovery_archive_key(dir)?);
    HomeKeyVault::lock(dir);
    std::fs::set_permissions(&enc, std::fs::Permissions::from_mode(0o644))?;
    assert!(unlock(phrase).is_err());
    let mut padded = std::fs::read(&enc)?;
    padded.resize(8193, b' ');
    write_secret_bytes_atomic(&enc, &padded)?;
    assert!(unlock(phrase).is_err());
    Ok(())
}

#[cfg(test)]
#[cfg(feature = "passphrase-unlock")]
#[test]
fn wrong_passphrase_keeps_the_unlocked_vault() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;

    HomeKeyVault::unlock_with_probe(dir, zeroize::Zeroizing::new("twelve chars".into()), || {
        PlatformKekAvailability::Unavailable
    })?;
    let original = load_or_create_recovery_archive_key(dir)?;
    let wrong = HomeKeyVault::unlock_with_probe(
        dir,
        zeroize::Zeroizing::new("wrong phrase".into()),
        || panic!("probed a passphrase Home"),
    );
    assert!(wrong.is_err());
    assert!(HomeKeyVault::is_unlocked(dir));
    assert!(load_or_create_recovery_archive_key(dir)? == original);
    HomeKeyVault::lock(dir);
    Ok(())
}

#[cfg(test)]
#[cfg(feature = "passphrase-unlock")]
#[test]
fn pending_vault_keeps_directory_locked_until_publication() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let _item = HomeKekItemGuard::arm(dir);
    let pending = unlock(
        dir,
        zeroize::Zeroizing::new(String::from("twelve chars")),
        probe_platform_kek,
    )?;
    let reader = File::open(recovery_archive_key_path(dir)?.parent().unwrap())?;
    assert!(matches!(
        reader.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    drop(pending);
    reader.try_lock()?;
    Ok(())
}

#[cfg(test)]
#[cfg(feature = "passphrase-unlock")]
#[test]
fn object_helper_reads_retained_archive_key() -> Result<()> {
    use std::os::unix::process::CommandExt;
    const FIXTURE: &str = "TEST_ARCHIVE_HELPER_HOME";
    if let Some(path) = std::env::var_os(FIXTURE) {
        assert!(object_helper_process());
        let dir = Path::new(&path);
        let mut expected = Key::default();
        File::open(recovery_archive_key_path(dir)?)?.read_exact(&mut *expected)?;
        assert!(load_or_create_recovery_archive_key(dir)? == expected);
        return Ok(());
    }
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let _item = HomeKekItemGuard::arm(dir);
    load_or_create_recovery_archive_key(dir)?;
    HomeKeyVault::unlock_with_kek(dir, zeroize::Zeroizing::new(String::from("twelve chars")))?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .arg0("object-provider")
        .env("ELASTOS_OBJECT_HELPER", "1")
        .env(FIXTURE, dir)
        .arg("object_helper_reads_retained_archive_key")
        .status()?;
    HomeKeyVault::lock(dir);
    assert!(status.success());
    Ok(())
}
