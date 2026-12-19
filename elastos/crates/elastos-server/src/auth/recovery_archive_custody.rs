//! Runtime opens the archive key from the unlocked Home vault.
//! First run uses device custody until the owner sets a passphrase.
//! Only unlock can migrate a legacy key.

use super::*;
use crate::auth_state_files::*;
use crate::home_key_custody::{WrappedHomeKeyEnvelopeV1 as Envelope, *};
use anyhow::{ensure, Result};
use elastos_identity::object_helper_process;
use subtle::ConstantTimeEq;

const PURPOSE: &str = "recovery-archive";

#[cfg(test)]
mod tests;

fn key_for_first_unlock(path: &Path) -> Result<Key> {
    let mut key = Key::default();
    if observe_optional_regular_file_identity(path, PURPOSE)?.is_some() {
        let mut file = open_secret_key(path)?;
        ensure!(file.metadata()?.len() == 32, "invalid recovery archive key");
        file.read_exact(&mut *key)?;
    } else {
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut *key);
    }
    Ok(key)
}

fn lock_directory(dir: &Path, path: &Path) -> Result<File> {
    let parent = path.parent().context("missing archive directory")?;
    ensure_regular_auth_parent(dir, parent)?;
    let file = open_auth_directory(parent)?;
    file.lock()?;
    Ok(file)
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
    ensure!(!object_helper_process(), OBJECT_HELPER_RECOVERY_KEY_REFUSAL);
    let path = recovery_archive_key_path(dir)?;
    let enc = path.with_extension("key.enc");
    let guard = lock_directory(dir, &path)?;
    let wrapped = observe_optional_regular_file_identity(&enc, PURPOSE)?.is_some();
    let has_plain = observe_optional_regular_file_identity(&path, PURPOSE)?.is_some();
    if wrapped {
        match Envelope::read(&enc, PURPOSE) {
            Ok(envelope) if envelope.is_first_run() => {
                envelope.validate_structure()?;
                if has_plain {
                    return Err(HomeLockedError.into());
                }
                drop(guard);
                if let Ok(key) = HomeKeyVault::archive_key(dir) {
                    return Ok(key);
                }
                return HomeKeyVault::ensure_first_run(dir);
            }
            Ok(envelope) => {
                let key = HomeKeyVault::archive_key(dir)?;
                envelope.validate_structure()?;
                return Ok(key);
            }
            Err(error) => {
                HomeKeyVault::archive_key(dir)?;
                return Err(error);
            }
        }
    }
    // The vault is already open, so a missing wrapped key is not a legacy
    // migration and not a first run. A planted plaintext file does not change that.
    if HomeKeyVault::is_unlocked(dir) {
        drop(guard);
        anyhow::bail!("the wrapped recovery archive key is missing");
    }
    if has_plain {
        return HomeKeyVault::archive_key(dir);
    }
    drop(guard);
    HomeKeyVault::ensure_first_run(dir)
}

pub(crate) fn open_first_run(dir: &Path) -> Result<(HomeKeyVault, File)> {
    ensure!(!object_helper_process(), OBJECT_HELPER_RECOVERY_KEY_REFUSAL);
    let device = elastos_identity::load_or_create_device_key(dir)?;
    let (_, did) = elastos_identity::derive_did(&device);
    let kek = first_run_archive_kek(&device);
    drop(device);
    let path = recovery_archive_key_path(dir)?;
    let guard = lock_directory(dir, &path)?;
    if observe_optional_regular_file_identity(&path, PURPOSE)?.is_some() {
        return Err(HomeLockedError.into());
    }
    let enc = path.with_extension("key.enc");
    let archive = if observe_optional_regular_file_identity(&enc, PURPOSE)?.is_some() {
        let envelope = Envelope::read(&enc, PURPOSE)?;
        if !envelope.is_first_run() {
            return Err(HomeLockedError.into());
        }
        envelope.validate_structure()?;
        envelope.open(&did, &kek)?
    } else {
        let key = key_for_first_unlock(&path)?;
        let salt = rand::random();
        write_secret_json_atomic(
            &enc,
            &Envelope::wrap_first_run((PURPOSE, &did), salt, &kek, &key)?,
        )?;
        let verified = Envelope::read(&enc, PURPOSE)?.open(&did, &kek)?;
        ensure!(
            bool::from(key.ct_eq(&*verified)),
            "the saved key differs from the recovery archive key"
        );
        key
    };
    Ok((HomeKeyVault { _kek: kek, archive }, guard))
}

pub(crate) fn unlock(dir: &Path, backend: impl HomeKekBackend) -> Result<(HomeKeyVault, File)> {
    ensure!(!object_helper_process(), "only Runtime can unlock Home");
    ensure!(
        cfg!(feature = "passphrase-unlock"),
        PASSPHRASE_UNLOCK_DISABLED
    );
    let device = elastos_identity::load_existing_device_key(dir)?;
    let (_, did) = elastos_identity::derive_did(&device);
    let path = recovery_archive_key_path(dir)?;
    let guard = lock_directory(dir, &path)?;
    let enc = path.with_extension("key.enc");
    let (kek, archive) = if envelope_present(dir, &enc)? {
        let envelope = Envelope::read(&enc, PURPOSE)?;
        if envelope.is_first_run() {
            rewrap_first_run(
                &did,
                &enc,
                &path,
                envelope,
                &first_run_archive_kek(&device),
                backend,
            )?
        } else {
            let kek = backend.derive_passphrase_kek(&envelope.salt)?;
            let key = envelope.open(&did, &kek)?;
            (kek, key)
        }
    } else {
        let salt = rand::random();
        let kek = backend.derive_passphrase_kek(&salt)?;
        let key = key_for_first_unlock(&path)?;
        write_secret_json_atomic(&enc, &Envelope::wrap((PURPOSE, &did), salt, &kek, &key)?)?;
        let verified = Envelope::read(&enc, PURPOSE)?.open(&did, &kek)?;
        ensure!(
            bool::from(key.ct_eq(&*verified)),
            "the saved key differs from the recovery archive key"
        );
        (kek, key)
    };
    if observe_optional_regular_file_identity(&path, PURPOSE)?.is_some() {
        remove_verified_archive_key(&path, &archive)?;
    }
    Ok((HomeKeyVault { _kek: kek, archive }, guard))
}

fn ensure_plaintext_matches_archive(path: &Path, archive: &Key) -> Result<()> {
    if observe_optional_regular_file_identity(path, PURPOSE)?.is_none() {
        return Ok(());
    }
    let mut file = open_secret_key(path)?;
    ensure!(file.metadata()?.len() == 32, "invalid recovery archive key");
    let mut bytes = Key::default();
    file.read_exact(&mut *bytes)?;
    ensure!(bool::from(archive.ct_eq(&*bytes)), "archive keys differ");
    Ok(())
}

fn rewrap_first_run(
    did: &str,
    enc: &Path,
    plain: &Path,
    envelope: Envelope,
    first_run_kek: &Key,
    backend: impl HomeKekBackend,
) -> Result<(Key, Key)> {
    let archive = envelope.open(did, first_run_kek)?;
    ensure_plaintext_matches_archive(plain, &archive)?;
    let salt = rand::random();
    let kek = backend.derive_passphrase_kek(&salt)?;
    let wrapped = Envelope::wrap((PURPOSE, did), salt, &kek, &archive)?;
    let checked = wrapped.open(did, &kek)?;
    ensure!(
        bool::from(archive.ct_eq(&*checked)),
        "the saved key differs from the recovery archive key"
    );
    write_secret_json_atomic(enc, &wrapped)?;
    let verified = Envelope::read(enc, PURPOSE)?.open(did, &kek)?;
    ensure!(
        bool::from(archive.ct_eq(&*verified)),
        "the saved key differs from the recovery archive key"
    );
    if observe_optional_regular_file_identity(plain, PURPOSE)?.is_some() {
        remove_verified_archive_key(plain, &archive)?;
    }
    Ok((kek, archive))
}

#[cfg(test)]
#[cfg(feature = "passphrase-unlock")]
#[test]
fn installed_home_unlock_opens_archive_without_plaintext() -> Result<()> {
    let (mut protection, kit) = crate::api::auth_gateway::unarchived_test_kit()?;
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let plain = recovery_archive_key_path(dir)?;
    attach_recovery_archive(dir, &mut protection, &kit)?;
    assert!(!plain.try_exists()?);
    assert!(plain.with_extension("key.enc").is_file());
    let key = load_or_create_recovery_archive_key(dir)?;
    HomeKeyVault::lock(dir);
    assert_eq!(load_or_create_recovery_archive_key(dir)?, key);
    let phrase = zeroize::Zeroizing::new("twelve chars".into());
    HomeKeyVault::unlock_home(dir, phrase)?;
    assert!(HomeKeyVault::is_unlocked(dir));
    assert!(!plain.try_exists()?);
    let saved = std::fs::read(plain.with_extension("key.enc"))?;
    let json: serde_json::Value = serde_json::from_slice(&saved)?;
    assert_eq!(json["kek_backend"], "passphrase");
    assert_eq!(load_or_create_recovery_archive_key(dir)?, key);
    HomeKeyVault::lock(dir);
    assert!(
        load_or_create_recovery_archive_key(dir).is_err_and(|error| error.is::<HomeLockedError>())
    );
    HomeKeyVault::unlock_home(dir, zeroize::Zeroizing::new("twelve chars".into()))?;
    assert_eq!(load_or_create_recovery_archive_key(dir)?, key);
    assert!(protection.protectors[0].archive.is_some());
    assert!(!plain.try_exists()?);
    Ok(())
}

#[cfg(test)]
#[cfg(feature = "passphrase-unlock")]
#[test]
fn installed_home_unlock_migrates_legacy_plaintext_key() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let original = plant_legacy_key(dir)?;
    let plain = recovery_archive_key_path(dir)?;
    HomeKeyVault::unlock_home(dir, zeroize::Zeroizing::new("twelve chars".into()))?;
    assert!(!plain.try_exists()?);
    assert!(plain.with_extension("key.enc").is_file());
    assert!(load_or_create_recovery_archive_key(dir)? == original);
    Ok(())
}

#[cfg(test)]
#[cfg(not(feature = "passphrase-unlock"))]
#[test]
fn fixture_archive_opens_without_passphrase_feature() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    let protection = crate::auth::store_test_principal_root_protection(dir, "person:local:fixture");
    let plain = recovery_archive_key_path(dir)?;
    assert!(!plain.try_exists()?);
    assert!(plain.with_extension("key.enc").is_file());
    let opened = load_or_create_recovery_archive_key(dir)?;
    let kit = crate::auth::recovery_kit_from_archive(
        dir,
        protection.protectors[0].archive.as_ref().unwrap(),
    )?;
    assert_eq!(kit.principal_id, "person:local:fixture");
    assert!(opened.len() == 32);
    Ok(())
}

#[cfg(test)]
#[test]
fn fresh_home_attaches_archive_without_plaintext() -> Result<()> {
    let (mut protection, kit) = crate::api::auth_gateway::unarchived_test_kit()?;
    let home = tempfile::tempdir()?;
    let plain = recovery_archive_key_path(home.path())?;
    attach_recovery_archive(home.path(), &mut protection, &kit)?;
    assert!(!plain.try_exists()?);
    assert!(plain.with_extension("key.enc").is_file());
    assert!(write_secret_bytes_atomic(&plain, &[7; 32]).is_err());
    assert!(protection.protectors[0].archive.is_some());
    Ok(())
}

#[cfg(test)]
#[test]
fn fresh_locked_home_refuses_archive_attach_without_plaintext() -> anyhow::Result<()> {
    let (mut protection, kit) = crate::api::auth_gateway::unarchived_test_kit()?;
    let home = tempfile::tempdir()?;
    let plain = recovery_archive_key_path(home.path())?;
    std::fs::create_dir_all(plain.parent().unwrap())?;
    write_secret_bytes_atomic(&plain.with_extension("key.enc"), b"{}")?;
    let result = attach_recovery_archive(home.path(), &mut protection, &kit);
    assert!(!plain.try_exists()?);
    assert!(write_secret_bytes_atomic(&plain, &[7; 32]).is_err());
    assert!(result.is_err_and(|e| e.is::<HomeLockedError>()));
    assert!(protection.protectors[0].archive.is_none());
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
    let original = plant_legacy_key(dir)?;
    assert!(load_or_create_recovery_archive_key(dir).is_err_and(|e| e.is::<HomeLockedError>()));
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
    assert!(!plain.exists() && enc.metadata()?.permissions().mode() & 0o777 == 0o600);
    let mut retained = Key::default();
    held.read_exact(&mut *retained)?;
    assert!(retained == Key::default());
    open_new_secret_file(&plain)?.write_all(&[1; 32])?;
    assert!(load_or_create_recovery_archive_key(dir)? == original);
    HomeKeyVault::lock(dir);
    let error = load_or_create_recovery_archive_key(dir).err().unwrap();
    assert!(error.is::<HomeLockedError>());
    assert!(unlock(phrase).is_err() && plain.exists() && enc.exists());
    std::fs::write(&plain, &original[..])?;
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

#[cfg(test)]
#[cfg(feature = "passphrase-unlock")]
#[test]
fn unlocked_home_refuses_planted_legacy_key_when_wrapped_key_is_missing() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    HomeKeyVault::unlock_home(dir, zeroize::Zeroizing::new("twelve chars".into()))?;
    assert!(HomeKeyVault::is_unlocked(dir));
    let plain = recovery_archive_key_path(dir)?;
    let enc = plain.with_extension("key.enc");
    assert!(enc.is_file());
    std::fs::remove_file(&enc)?;
    open_new_secret_file(&plain)?.write_all(&[9; 32])?;
    let error = load_or_create_recovery_archive_key(dir)
        .expect_err("a planted legacy key must not open an unlocked Home");
    assert!(
        error
            .to_string()
            .contains("the wrapped recovery archive key is missing"),
        "{error:?}"
    );
    assert!(HomeKeyVault::is_unlocked(dir));
    assert!(plain.is_file() && !enc.exists());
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
    let pending = unlock(dir, zeroize::Zeroizing::new(String::from("twelve chars")))?;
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
fn plant_legacy_key(dir: &Path) -> Result<Key> {
    let path = recovery_archive_key_path(dir)?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    let key = Key::new([7; 32]);
    open_new_secret_file(&path)?.write_all(key.as_ref())?;
    Ok(key)
}

#[cfg(all(test, not(feature = "passphrase-unlock")))]
fn install_wrapped_fixture(dir: &Path) -> Result<()> {
    let did = elastos_identity::load_existing_did(dir)?.1;
    let path = recovery_archive_key_path(dir)?;
    let guard = lock_directory(dir, &path)?;
    let enc = path.with_extension("key.enc");
    let kek = Key::new([4; 32]);
    let key = if observe_optional_regular_file_identity(&enc, PURPOSE)?.is_some() {
        Envelope::read(&enc, PURPOSE)?.open(&did, &kek)?
    } else {
        let key = key_for_first_unlock(&path)?;
        let salt = [5u8; 16];
        write_secret_json_atomic(&enc, &Envelope::wrap((PURPOSE, &did), salt, &kek, &key)?)?;
        let verified = Envelope::read(&enc, PURPOSE)?.open(&did, &kek)?;
        ensure!(
            bool::from(key.ct_eq(&*verified)),
            "the saved key differs from the recovery archive key"
        );
        key
    };
    drop(guard);
    HomeKeyVault::install_for_test(dir, kek, key)
}

#[cfg(test)]
pub(crate) fn unlock_fixture(dir: &Path) {
    if !HomeKeyVault::is_unlocked(dir) {
        elastos_identity::load_or_create_did(dir).unwrap();
        #[cfg(feature = "passphrase-unlock")]
        HomeKeyVault::unlock_for_test(dir).unwrap();
        #[cfg(not(feature = "passphrase-unlock"))]
        install_wrapped_fixture(dir).unwrap();
    }
}

#[cfg(test)]
#[cfg(feature = "passphrase-unlock")]
#[test]
fn object_helper_refuses_legacy_archive_key() -> Result<()> {
    use std::os::unix::process::CommandExt;
    const FIXTURE: &str = "TEST_ARCHIVE_HELPER_HOME";
    if let Some(path) = std::env::var_os(FIXTURE) {
        assert!(object_helper_process());
        let dir = Path::new(&path);
        assert!(load_or_create_recovery_archive_key(dir).is_err());
        assert!(open_secret_key(&recovery_archive_key_path(dir)?).is_err());
        return Ok(());
    }
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    plant_legacy_key(dir)?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .arg0("object-provider")
        .env("ELASTOS_OBJECT_HELPER", "1")
        .env(FIXTURE, dir)
        .arg("object_helper_refuses_legacy_archive_key")
        .status()?;
    HomeKeyVault::lock(dir);
    assert!(status.success());
    Ok(())
}

#[cfg(test)]
#[test]
fn open_first_run_returns_home_locked_for_a_passphrase_envelope() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let device = elastos_identity::load_or_create_device_key(dir)?;
    let (_, did) = elastos_identity::derive_did(&device);
    let path = recovery_archive_key_path(dir)?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    write_secret_json_atomic(
        &path.with_extension("key.enc"),
        &Envelope::wrap(
            (PURPOSE, &did),
            [1; 16],
            &Key::new([3; 32]),
            &Key::new([9; 32]),
        )?,
    )?;
    let direct = match open_first_run(dir) {
        Err(error) => error,
        Ok(_) => panic!("a passphrase wrap is not a first-run key"),
    };
    assert!(direct.is::<HomeLockedError>(), "{direct:?}");
    let through_ensure = match HomeKeyVault::ensure_first_run(dir) {
        Err(error) => error,
        Ok(_) => panic!("ensure_first_run sees the same wrap"),
    };
    assert!(through_ensure.is::<HomeLockedError>(), "{through_ensure:?}");
    let response = crate::library::provider_error_from_for_test(&through_ensure);
    assert_eq!(response["code"], "home_locked");
    assert_eq!(response["message"], "home_locked");

    let fresh = tempfile::tempdir()?;
    elastos_identity::load_or_create_did(fresh.path())?;
    let (vault, guard) = open_first_run(fresh.path())?;
    drop(guard);
    assert_eq!(vault.archive.len(), 32);
    let enc = recovery_archive_key_path(fresh.path())?.with_extension("key.enc");
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(enc)?)?;
    assert_eq!(saved["kek_backend"], "first-run");
    Ok(())
}
