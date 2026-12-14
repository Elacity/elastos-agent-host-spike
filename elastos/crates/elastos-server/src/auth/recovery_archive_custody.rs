use super::*;
use crate::auth_state_files::*;
use crate::home_key_custody::{WrappedHomeKeyEnvelopeV1 as Envelope, *};
use anyhow::{ensure, Result};
use elastos_identity::object_helper_process;
use subtle::ConstantTimeEq;

const PURPOSE: &str = "recovery-archive";

fn legacy_or_new(path: &Path, persist: bool) -> Result<Key> {
    let mut key = Key::default();
    if observe_optional_regular_file_identity(path, PURPOSE)?.is_some() {
        let mut file = open_secret_key(path, false)?;
        ensure!(file.metadata()?.len() == 32, "invalid recovery archive key");
        file.read_exact(&mut *key)?;
        if persist {
            super::set_secret_file_permissions(path)?;
        }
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
    let file = File::open(parent)?;
    if !object_helper_process() {
        file.lock()?;
    }
    Ok(file)
}

pub fn load_or_create_recovery_archive_key(dir: &Path) -> Result<Key> {
    let path = recovery_archive_key_path(dir)?;
    let _guard = lock_directory(dir, &path)?;
    let enc = path.with_extension("key.enc");
    if observe_optional_regular_file_identity(&enc, PURPOSE)?.is_some() {
        return HomeKeyVault::archive_key(dir);
    }
    ensure!(!HomeKeyVault::is_unlocked(dir), "missing envelope");
    legacy_or_new(&path, true)
}

pub(crate) fn unlock(dir: &Path, backend: impl HomeKekBackend) -> Result<HomeKeyVault> {
    ensure!(!object_helper_process());
    let did = elastos_identity::load_existing_did(dir)?.1;
    let path = recovery_archive_key_path(dir)?;
    let _guard = lock_directory(dir, &path)?;
    let enc = path.with_extension("key.enc");
    let (kek, archive) = if observe_optional_regular_file_identity(&enc, PURPOSE)?.is_some() {
        let envelope = Envelope::read(&enc, PURPOSE)?;
        let kek = backend.derive_passphrase_kek(&envelope.salt)?;
        let key = envelope.open(&did, &kek)?;
        (kek, key)
    } else {
        let salt = rand::random();
        let kek = backend.derive_passphrase_kek(&salt)?;
        let key = legacy_or_new(&path, false)?;
        write_secret_json_atomic(&enc, &Envelope::wrap((PURPOSE, &did), salt, &kek, &key)?)?;
        let verified = Envelope::read(&enc, PURPOSE)?.open(&did, &kek)?;
        ensure!(bool::from(key.ct_eq(&*verified)));
        (kek, key)
    };
    if observe_optional_regular_file_identity(&path, PURPOSE)?.is_some() {
        wipe_and_unlink_secret_file(&path, &archive)?;
    }
    Ok(HomeKeyVault { _kek: kek, archive })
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
    unlock(phrase)?;
    assert!(HomeKeyVault::is_unlocked(&dir.join(".")));
    assert!(!plain.exists() && enc.metadata()?.permissions().mode() & 0o777 == 0o600);
    let mut wiped = Key::default();
    held.read_exact(&mut *wiped)?;
    assert!(wiped.iter().all(|b| *b == 0));
    HomeKeyVault::lock(dir);
    write_secret_bytes_atomic(&plain, &[1; 32])?;
    let error = load_or_create_recovery_archive_key(dir).err().unwrap();
    assert!(error.is::<HomeLockedError>());
    assert!(unlock(phrase).is_err() && plain.exists() && enc.exists());
    write_secret_bytes_atomic(&plain, original.as_ref())?;
    assert!(unlock("wrong phrase").is_err() && !HomeKeyVault::is_unlocked(dir));
    unlock(phrase)?;
    assert!(!plain.exists() && original == load_or_create_recovery_archive_key(dir)?);
    HomeKeyVault::lock(dir);
    std::fs::set_permissions(&enc, std::fs::Permissions::from_mode(0o644))?;
    assert!(unlock(phrase).is_err());
    let mut padded = std::fs::read(&enc)?;
    padded.resize(8193, b' ');
    write_secret_bytes_atomic(&enc, &padded)?;
    assert!(unlock(phrase).is_err());
    Ok(())
}
