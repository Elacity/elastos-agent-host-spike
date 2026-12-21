//! Runtime reads a wrapped Home's archive key from its unlocked vault.
//! Explicit wrapping removes the verified plaintext under the directory lock.

use super::*;
use crate::auth_state_files::*;
use crate::home_key_custody::{WrappedHomeKeyEnvelopeV1 as Envelope, *};
use anyhow::{ensure, Result};
use elastos_identity::object_helper_process;
use subtle::ConstantTimeEq;

const PURPOSE: &str = "recovery-archive";

#[cfg(test)]
mod tests;

fn read_legacy(path: &Path) -> Result<Key> {
    let mut file = open_secret_key(path)?;
    ensure!(file.metadata()?.len() == 32, "invalid recovery archive key");
    let mut key = Key::default();
    file.read_exact(&mut *key)?;
    Ok(key)
}

fn legacy_or_new(path: &Path, persist: bool) -> Result<Key> {
    if observe_optional_regular_file_identity(path, PURPOSE)?.is_some() {
        return read_legacy(path);
    }
    ensure!(!object_helper_process(), OBJECT_HELPER_RECOVERY_KEY_REFUSAL);
    let mut key = Key::default();
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut *key);
    if persist {
        write_secret_bytes_atomic(path, key.as_ref())?.context("archive key changed")?;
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

/// Opening a stored archive can only use the key that sealed it.
pub(crate) fn existing_archive_key(dir: &Path) -> Result<Key> {
    let path = recovery_archive_key_path(dir)?;
    let _guard = lock_directory(dir, &path)?;
    if envelope_present(dir, &path.with_extension("key.enc"))? && !object_helper_process() {
        return HomeKeyVault::archive_key(dir);
    }
    if OBJECT_READ.try_with(|_| ()).is_ok() && !path.try_exists()? {
        anyhow::bail!(OBJECT_HELPER_RECOVERY_KEY_REFUSAL);
    }
    read_legacy(&path)
}

pub fn load_or_create_recovery_archive_key(dir: &Path) -> Result<Key> {
    let path = recovery_archive_key_path(dir)?;
    let _guard = lock_directory(dir, &path)?;
    let enc = path.with_extension("key.enc");
    if envelope_present(dir, &enc)? {
        if object_helper_process() {
            return legacy_or_new(&path, false);
        }
        return HomeKeyVault::archive_key(dir);
    }
    legacy_or_new(&path, true)
}

pub(crate) fn finish_wrap(dir: &Path, vault: HomeKeyVault, guard: File) -> Result<()> {
    let path = recovery_archive_key_path(dir)?;
    if observe_optional_regular_file_identity(&path, PURPOSE)?.is_some() {
        verify_archive_key(&path, &vault.archive, &guard, true)?;
    }
    Ok(())
}

pub(crate) fn unlock(
    dir: &Path,
    backend: impl HomeKekBackend,
    wrap_check: Option<&dyn Fn() -> Result<()>>,
    existing_only: bool,
) -> Result<(HomeKeyVault, File)> {
    ensure!(!object_helper_process(), "only Runtime can unlock Home");
    ensure!(
        cfg!(feature = "passphrase-unlock"),
        PASSPHRASE_UNLOCK_DISABLED
    );
    let did = elastos_identity::load_existing_did(dir)?.1;
    let path = recovery_archive_key_path(dir)?;
    let mut guard = lock_directory(dir, &path)?;
    let enc = path.with_extension("key.enc");
    let read_envelope = || -> Result<Option<Envelope>> {
        envelope_present(dir, &enc)?
            .then(|| Envelope::read(&enc, PURPOSE))
            .transpose()
    };
    let mut envelope = read_envelope()?;
    let salt = envelope.as_ref().map_or_else(rand::random, |e| e.salt);
    let kek = backend.derive_passphrase_kek(&salt)?;
    if let Some(check) = wrap_check {
        // Auth reads run outside the directory lock. Re-read the files under
        // that lock before committing a migration or verifying a retry.
        drop(guard);
        check()?;
        guard = lock_directory(dir, &path)?;
        let current = read_envelope()?;
        ensure!(
            current.as_ref().map(|e| e.salt) == envelope.as_ref().map(|e| e.salt),
            "the wrapped recovery key changed"
        );
        envelope = current;
    }
    // Gateway unlock sets existing_only. A missing envelope must not be wrapped
    // or minted on that path. wrap-keys and unlock_with_kek leave it false.
    if existing_only && envelope.is_none() {
        let plaintext = observe_optional_regular_file_identity(&path, PURPOSE)?.is_some();
        anyhow::bail!(if plaintext {
            crate::home_key_custody::PLAINTEXT_PRESENT
        } else {
            crate::home_key_custody::NO_WRAPPED_KEY
        });
    }
    let archive = if let Some(envelope) = envelope {
        envelope.open(&did, &kek)?
    } else {
        let key = if wrap_check.is_some() {
            read_legacy(&path)?
        } else {
            legacy_or_new(&path, false)?
        };
        write_secret_json_atomic(&enc, &Envelope::wrap((PURPOSE, &did), salt, &kek, &key)?)?;
        let verified = Envelope::read(&enc, PURPOSE)?.open(&did, &kek)?;
        ensure!(
            bool::from(key.ct_eq(&*verified)),
            "the saved key differs from the recovery archive key"
        );
        key
    };
    if wrap_check.is_none() && observe_optional_regular_file_identity(&path, PURPOSE)?.is_some() {
        verify_retained_archive_key(&path, &archive)?;
    }
    Ok((
        HomeKeyVault {
            _kek: kek,
            archive,
            unlocked_by: None,
        },
        guard,
    ))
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
    let unlock = |s: &str| HomeKeyVault::unlock_with_kek(dir, zeroize::Zeroizing::new(s.into()));
    let phrase = "twelve chars";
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
    let unlock = |s: &str| HomeKeyVault::unlock_with_kek(dir, zeroize::Zeroizing::new(s.into()));
    unlock("twelve chars")?;
    let original = load_or_create_recovery_archive_key(dir)?;
    assert!(unlock("wrong phrase").is_err());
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
    let pending = unlock(
        dir,
        zeroize::Zeroizing::new(String::from("twelve chars")),
        None,
        false,
    )?;
    let reader = File::open(recovery_archive_key_path(dir)?.parent().unwrap())?;
    assert!(matches!(
        reader.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    drop(pending);
    // The directory stays locked until this pending vault is dropped. A sibling
    // test can fork in that window and inherit the flock until exec, so the
    // release is polled for at most 5s.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match reader.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) => {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                ensure!(
                    !left.is_zero(),
                    "directory lock stayed held for 5s after the pending vault was dropped"
                );
                std::thread::sleep(std::cmp::min(std::time::Duration::from_millis(20), left));
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
        }
    }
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
