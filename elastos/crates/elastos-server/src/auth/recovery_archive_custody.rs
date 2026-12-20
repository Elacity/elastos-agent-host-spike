//! Runtime opens the archive key from the unlocked Home vault.
//! Only unlock can migrate a legacy key or create a new wrapped key.

use super::*;
use crate::auth_state_files::*;
use crate::home_key_custody::{
    CustodyError, EnvelopeSummary, HomeKekBackend, HomeKeyState, HomeKeyVault, HomeLockedError,
    WrappedHomeKeyEnvelopeV1 as Envelope, *,
};
use anyhow::{ensure, Result};
use elastos_identity::object_helper_process;
use std::fs::File;
use std::path::Path;

const PURPOSE: &str = "recovery-archive";

#[cfg(test)]
mod tests;

fn custody(message: impl Into<String>) -> anyhow::Error {
    CustodyError(message.into()).into()
}

fn protections_exist(dir: &Path) -> Result<bool> {
    match crate::auth::reads::verify_ready(dir) {
        Ok(verified) => Ok(!verified.protections().is_empty()),
        Err(error) => Err(custody(error.to_string())),
    }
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

fn file_mode(path: &Path) -> Result<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Ok(std::fs::symlink_metadata(path)?.permissions().mode())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(0)
    }
}

fn observe_key_file(path: &Path, purpose: &str) -> Result<bool> {
    match observe_optional_regular_file_identity(path, purpose) {
        Ok(Some(_)) => {
            let mode = file_mode(path)?;
            if crate::auth_state_files::is_exact_private_file_mode(mode) {
                return Ok(true);
            }
            // Legacy plaintext keys may still be 0644. Startup stays locked so
            // wrap-keys can restore 0600. Every other mode stays a custody error.
            if purpose == PURPOSE && mode & 0o7777 == 0o644 {
                return Ok(true);
            }
            Err(custody(
                crate::auth_state_files::RECOVERY_ARCHIVE_KEY_UNSAFE_PERMISSIONS,
            ))
        }
        Ok(None) => Ok(false),
        Err(error) => Err(custody(error.to_string())),
    }
}

/// Caller holds `LOCKS`. This function takes the Auth directory flock.
pub(crate) fn inspect_locked(dir: &Path) -> Result<HomeKeyState> {
    ensure!(!object_helper_process(), OBJECT_HELPER_RECOVERY_KEY_REFUSAL);
    let path = recovery_archive_key_path(dir)?;
    let enc = path.with_extension("key.enc");
    let protections = protections_exist(dir)?;
    let _guard = if path.parent().is_some_and(Path::exists) {
        Some(lock_directory(dir, &path)?)
    } else {
        None
    };
    let plain = if path.parent().is_some_and(Path::exists) {
        observe_key_file(&path, PURPOSE)?
    } else {
        false
    };
    let wrapped = if path.parent().is_some_and(Path::exists) {
        observe_key_file(&enc, "wrapped recovery key")?
    } else {
        false
    };
    if wrapped {
        let envelope = Envelope::read(&enc, PURPOSE).map_err(|error| custody(error.to_string()))?;
        envelope
            .validate_structure()
            .map_err(|error| custody(error.to_string()))?;
        if HomeKeyVault::is_unlocked(dir) {
            if plain {
                return Err(custody(
                    crate::auth_state_files::RECOVERY_ARCHIVE_KEY_PLAINTEXT_BESIDE_ENVELOPE,
                ));
            }
            let key = HomeKeyVault::wrapped_archive_key(dir, &enc)?;
            return Ok(HomeKeyState::Unlocked(key));
        }
        // Locked Home with both files is interrupted migration. Startup stays
        // locked; unlock opens the envelope and finishes the unlink.
        return Ok(HomeKeyState::LockedWrapped(EnvelopeSummary { path: enc }));
    }
    if plain {
        if HomeKeyVault::is_unlocked(dir) {
            return Err(HomeLockedError.into());
        }
        return Ok(HomeKeyState::LockedLegacyNeedsWrap);
    }
    if protections {
        return Err(custody(
            crate::auth_state_files::RECOVERY_ARCHIVE_KEY_MISSING,
        ));
    }
    if HomeKeyVault::is_unlocked(dir) {
        return Err(custody(
            crate::auth_state_files::RECOVERY_ARCHIVE_KEY_MISSING,
        ));
    }
    Ok(HomeKeyState::FreshUninitialized)
}

fn open_unlocked_archive_key(dir: &Path) -> Result<Key> {
    ensure!(!object_helper_process(), OBJECT_HELPER_RECOVERY_KEY_REFUSAL);
    match HomeKeyVault::inspect(dir)? {
        HomeKeyState::Unlocked(key) => Ok(key),
        HomeKeyState::FreshUninitialized
        | HomeKeyState::LockedWrapped(_)
        | HomeKeyState::LockedLegacyNeedsWrap => Err(HomeLockedError.into()),
    }
}

pub(crate) fn load_or_create_recovery_archive_key(dir: &Path) -> Result<Key> {
    open_unlocked_archive_key(dir)
}

/// Open the archive key that already seals a recovery kit. Never creates one.
pub(crate) fn load_existing_recovery_archive_key(dir: &Path) -> Result<Key> {
    open_unlocked_archive_key(dir)
}

pub(crate) fn lock_archive_directory(dir: &Path) -> Option<File> {
    let path = recovery_archive_key_path(dir).ok()?;
    if path.parent().is_some_and(Path::exists) {
        lock_directory(dir, &path).ok()
    } else {
        None
    }
}

pub(crate) fn unlock(
    dir: &Path,
    backend: impl HomeKekBackend,
    wrap: bool,
) -> Result<(HomeKeyVault, File)> {
    ensure!(!object_helper_process(), "only Runtime can unlock Home");
    ensure!(
        crate::home_key_custody::passphrase_unlock_compiled() || fixture_unlock_allowed(),
        PASSPHRASE_UNLOCK_DISABLED
    );
    let did = elastos_identity::load_existing_did(dir)?.1;
    let path = recovery_archive_key_path(dir)?;
    let enc = path.with_extension("key.enc");
    if wrap {
        let parent_ready = path.parent().is_some_and(Path::exists);
        let wrapped_peek =
            parent_ready && observe_optional_regular_file_identity(&enc, PURPOSE)?.is_some();
        let legacy_peek =
            parent_ready && observe_optional_regular_file_identity(&path, PURPOSE)?.is_some();
        if !wrapped_peek {
            ensure!(
                !HomeKeyVault::is_unlocked(dir),
                "the wrapped recovery archive key is missing"
            );
            if !legacy_peek {
                let verified = crate::auth::reads::verify_ready(dir)?;
                ensure!(
                    verified.protections().is_empty(),
                    "the wrapped recovery archive key is missing"
                );
            }
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let guard = lock_directory(dir, &path)?;
    let wrapped = observe_optional_regular_file_identity(&enc, PURPOSE)?.is_some();
    let legacy = observe_optional_regular_file_identity(&path, PURPOSE)?.is_some();
    let (kek, archive) = if wrapped {
        if legacy {
            // Crash recovery: matching plaintext may remain beside the envelope.
        }
        let envelope = Envelope::read(&enc, PURPOSE)?;
        let kek = backend.derive_passphrase_kek(&envelope.salt)?;
        let key = envelope.open(&did, &kek)?;
        if HomeKeyVault::is_unlocked(dir) {
            HomeKeyVault::cached_archive_matches(dir, &key)?;
        }
        (kek, key)
    } else if wrap {
        ensure!(
            !HomeKeyVault::is_unlocked(dir),
            "the wrapped recovery archive key is missing"
        );
        if !legacy {
            let verified = crate::auth::reads::verify_ready(dir)?;
            ensure!(
                verified.protections().is_empty(),
                "the wrapped recovery archive key is missing"
            );
        }
        let salt = rand::random();
        let kek = backend.derive_passphrase_kek(&salt)?;
        let key = key_for_first_unlock(&path)?;
        write_secret_json_atomic(&enc, &Envelope::wrap((PURPOSE, &did), salt, &kek, &key)?)?;
        let verified = Envelope::read(&enc, PURPOSE)?.open(&did, &kek)?;
        ensure!(
            key.ct_eq(&verified),
            "the saved key differs from the recovery archive key"
        );
        (kek, key)
    } else {
        anyhow::bail!("Home unlock needs an existing wrapped archive key");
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
pub(crate) fn assert_no_archive_key_files(dir: &Path) -> Result<()> {
    let plain = recovery_archive_key_path(dir)?;
    assert!(!plain.try_exists()?);
    assert!(!plain.with_extension("key.enc").try_exists()?);
    Ok(())
}

#[cfg(test)]
pub(crate) fn assert_archive_loaders_refuse(dir: &Path) -> Result<()> {
    assert!(load_or_create_recovery_archive_key(dir).is_err());
    assert!(load_existing_recovery_archive_key(dir).is_err());
    match HomeKeyVault::inspect(dir) {
        Ok(HomeKeyState::Unlocked(_)) => {
            panic!("inspect reported an unlocked Home while loaders refused")
        }
        Ok(
            HomeKeyState::FreshUninitialized
            | HomeKeyState::LockedWrapped(_)
            | HomeKeyState::LockedLegacyNeedsWrap,
        )
        | Err(_) => {}
    }
    Ok(())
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
    if wrapped {
        assert!(!plain.try_exists()?);
    } else {
        assert_no_archive_key_files(home.path())?;
    }
    assert!(write_secret_bytes_atomic(&plain, &[7; 32]).is_err());
    let error = result.unwrap_err();
    if wrapped {
        assert!(
            !error.is::<HomeLockedError>(),
            "an invalid envelope is a custody error, got {error}"
        );
    } else {
        assert!(error.is::<HomeLockedError>(), "{error}");
    }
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
    assert!(enc.exists() && plain.exists() && !HomeKeyVault::is_unlocked(dir));
    crate::gateway_cmd::verify_ready_after_prepare(dir)?;
    assert!(matches!(
        HomeKeyVault::inspect(dir)?,
        crate::home_key_custody::HomeKeyState::LockedWrapped(_)
    ));
    unlock(phrase)?;
    assert!(HomeKeyVault::is_unlocked(&dir.join(".")));
    assert!(!plain.exists() && enc.metadata()?.permissions().mode() & 0o7777 == 0o600);
    let mut retained = Key::default();
    held.read_exact(&mut *retained)?;
    assert!(retained == Key::default());
    open_new_secret_file(&plain)?.write_all(&[1; 32])?;
    let restored = load_or_create_recovery_archive_key(dir).unwrap_err();
    assert!(
        restored
            .to_string()
            .contains(crate::auth_state_files::RECOVERY_ARCHIVE_KEY_PLAINTEXT_BESIDE_ENVELOPE),
        "{restored}"
    );
    assert!(load_existing_recovery_archive_key(dir)
        .unwrap_err()
        .to_string()
        .contains(crate::auth_state_files::RECOVERY_ARCHIVE_KEY_PLAINTEXT_BESIDE_ENVELOPE));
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
    assert_archive_loaders_refuse(dir)?;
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
    assert!(
        error
            .to_string()
            .contains(crate::auth_state_files::RECOVERY_ARCHIVE_KEY_PLAINTEXT_BESIDE_ENVELOPE),
        "{error}"
    );
    assert!(load_existing_recovery_archive_key(dir)
        .unwrap_err()
        .to_string()
        .contains(crate::auth_state_files::RECOVERY_ARCHIVE_KEY_PLAINTEXT_BESIDE_ENVELOPE));
    assert!(HomeKeyVault::inspect(dir).is_err());
    assert_archive_loaders_refuse(dir)?;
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
    let pending = unlock(
        dir,
        zeroize::Zeroizing::new(String::from("twelve chars")),
        true,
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
