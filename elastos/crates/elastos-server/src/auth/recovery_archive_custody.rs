//! Runtime opens the archive key from the unlocked Home vault.
//! Only unlock can migrate a legacy key or create a new wrapped key.

use super::*;
use crate::auth_state_files::*;
use crate::home_key_custody::{WrappedHomeKeyEnvelopeV1 as Envelope, *};
use anyhow::{ensure, Result};
use elastos_identity::object_helper_process;
use subtle::ConstantTimeEq;

const PURPOSE: &str = "recovery-archive";

#[cfg(test)]
mod tests;

fn refuse_replacement_archive_key(dir: &Path) -> Result<()> {
    let Some(state) = load_auth_state_unverified(dir)? else {
        return Ok(());
    };
    ensure!(
        state.principal_root_protections.is_empty(),
        "the wrapped recovery archive key is missing"
    );
    Ok(())
}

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

/// Runtime holds the archive key. The helper never reads Auth.
pub(crate) fn prepare_object_helper_key(_dir: &Path) -> Result<()> {
    Ok(())
}

fn refuse_unmigrated_or_locked(dir: &Path, path: &Path, enc: &Path) -> Result<()> {
    if observe_optional_regular_file_identity(path, PURPOSE)?.is_some() {
        return Err(HomeLockedError.into());
    }
    if observe_optional_regular_file_identity(enc, PURPOSE)?.is_none() {
        if HomeKeyVault::is_unlocked(dir) {
            anyhow::bail!(crate::auth_state_files::RECOVERY_ARCHIVE_KEY_MISSING);
        }
        return Err(HomeLockedError.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::symlink_metadata(enc)?.permissions().mode() & 0o7777;
        ensure!(
            mode == 0o600,
            crate::auth_state_files::RECOVERY_ARCHIVE_KEY_UNSAFE_PERMISSIONS
        );
    }
    Ok(())
}

fn open_unlocked_archive_key(dir: &Path) -> Result<Key> {
    ensure!(!object_helper_process(), OBJECT_HELPER_RECOVERY_KEY_REFUSAL);
    let path = recovery_archive_key_path(dir)?;
    let enc = path.with_extension("key.enc");
    let _guard = lock_directory(dir, &path)?;
    refuse_unmigrated_or_locked(dir, &path, &enc)?;
    HomeKeyVault::wrapped_archive_key(dir, &enc)
}

pub fn load_or_create_recovery_archive_key(dir: &Path) -> Result<Key> {
    open_unlocked_archive_key(dir)
}

/// Open the archive key that already seals a recovery kit. Never creates one.
pub(crate) fn load_existing_recovery_archive_key(dir: &Path) -> Result<Key> {
    open_unlocked_archive_key(dir)
}

pub(crate) fn unlock(dir: &Path, backend: impl HomeKekBackend) -> Result<(HomeKeyVault, File)> {
    ensure!(!object_helper_process(), "only Runtime can unlock Home");
    ensure!(
        cfg!(feature = "passphrase-unlock") || fixture_unlock_allowed(),
        PASSPHRASE_UNLOCK_DISABLED
    );
    let did = elastos_identity::load_existing_did(dir)?.1;
    let path = recovery_archive_key_path(dir)?;
    let guard = lock_directory(dir, &path)?;
    let enc = path.with_extension("key.enc");
    let (kek, archive) = if observe_optional_regular_file_identity(&enc, PURPOSE)?.is_some() {
        let envelope = Envelope::read(&enc, PURPOSE)?;
        let kek = backend.derive_passphrase_kek(&envelope.salt)?;
        let key = envelope.open(&did, &kek)?;
        (kek, key)
    } else {
        ensure!(
            !HomeKeyVault::is_unlocked(dir),
            "the wrapped recovery archive key is missing"
        );
        if observe_optional_regular_file_identity(&path, PURPOSE)?.is_none() {
            refuse_replacement_archive_key(dir)?;
        }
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
    Ok((HomeKeyVault { kek, did, archive }, guard))
}

#[cfg(test)]
fn plant_legacy_key(dir: &Path) -> Result<Key> {
    let path = recovery_archive_key_path(dir)?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    let key = Key::new([7; 32]);
    open_new_secret_file(&path)?.write_all(key.as_ref())?;
    Ok(key)
}

#[cfg(all(test, unix, not(feature = "passphrase-unlock")))]
thread_local! {
    static FIXTURE_UNLOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn fixture_unlock_allowed() -> bool {
    #[cfg(all(test, unix, not(feature = "passphrase-unlock")))]
    {
        FIXTURE_UNLOCK.with(std::cell::Cell::get)
    }
    #[cfg(not(all(test, unix, not(feature = "passphrase-unlock"))))]
    {
        false
    }
}

#[cfg(all(test, unix, not(feature = "passphrase-unlock")))]
struct FixtureKek;

#[cfg(all(test, unix, not(feature = "passphrase-unlock")))]
impl HomeKekBackend for FixtureKek {
    fn derive_passphrase_kek(self, _: &[u8; 16]) -> Result<Key> {
        Ok(Key::new([9; 32]))
    }
}

#[cfg(all(test, unix))]
pub(crate) fn unlock_fixture(dir: &Path) {
    if !HomeKeyVault::is_unlocked(dir) {
        elastos_identity::load_or_create_did(dir).unwrap();
        #[cfg(feature = "passphrase-unlock")]
        HomeKeyVault::unlock_for_test(dir).unwrap();
        #[cfg(not(feature = "passphrase-unlock"))]
        {
            FIXTURE_UNLOCK.with(|flag| flag.set(true));
            let result = HomeKeyVault::unlock_with_kek(dir, FixtureKek);
            FIXTURE_UNLOCK.with(|flag| flag.set(false));
            result.unwrap();
        }
    }
}

#[cfg(test)]
#[test]
fn fresh_locked_home_refuses_archive_attach_without_plaintext() -> Result<()> {
    check_locked_attach(false)
}

#[cfg(test)]
#[test]
fn locked_archive_refuses_attach_without_creating_plaintext() -> anyhow::Result<()> {
    check_locked_attach(true)
}

#[cfg(test)]
fn check_locked_attach(wrapped: bool) -> Result<()> {
    let source = tempfile::tempdir()?;
    let mut protection = store_test_principal_root_protection(source.path(), "person:local:owner");
    let archive = protection.protectors[0].archive.take().unwrap();
    let kit = recovery_kit_from_archive(source.path(), &archive)?;
    let home = tempfile::tempdir()?;
    let plain = recovery_archive_key_path(home.path())?;
    if wrapped {
        std::fs::create_dir_all(plain.parent().unwrap())?;
        write_secret_bytes_atomic(&plain.with_extension("key.enc"), b"{}")?;
    }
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
    assert!(load_existing_recovery_archive_key(dir).is_err_and(|e| e.is::<HomeLockedError>()));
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
    assert!(load_or_create_recovery_archive_key(dir).is_err_and(|e| e.is::<HomeLockedError>()));
    assert!(load_existing_recovery_archive_key(dir).is_err_and(|e| e.is::<HomeLockedError>()));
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
#[test]
fn legacy_only_home_refuses_existing_archive_key_load() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    plant_legacy_key(dir)?;
    assert!(load_or_create_recovery_archive_key(dir).is_err_and(|e| e.is::<HomeLockedError>()));
    assert!(load_existing_recovery_archive_key(dir).is_err_and(|e| e.is::<HomeLockedError>()));
    Ok(())
}

#[cfg(test)]
#[cfg(feature = "passphrase-unlock")]
#[test]
fn restored_plaintext_beside_wrapped_key_keeps_home_locked() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    unlock_fixture(dir);
    let original = load_or_create_recovery_archive_key(dir)?;
    let plain = recovery_archive_key_path(dir)?;
    open_new_secret_file(&plain)?.write_all(&[9; 32])?;
    let error = load_or_create_recovery_archive_key(dir).err().unwrap();
    assert!(error.is::<HomeLockedError>());
    assert!(load_existing_recovery_archive_key(dir).is_err_and(|e| e.is::<HomeLockedError>()));
    assert_ne!(&original[..], &[9; 32]);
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
