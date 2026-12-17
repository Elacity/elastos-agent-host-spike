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

#[cfg(test)]
mod tests;
#[cfg(test)]
use tests::SealPoint;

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
    if envelope_present(dir, &enc)?
        || observe_optional_regular_file_identity(&pending_envelope_path(&enc), PURPOSE)?.is_some()
    {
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
        let pending_path = pending_envelope_path(&path);
        let pending = observe_optional_regular_file_identity(&pending_path, PURPOSE)?.is_some();
        let saved = observe_optional_regular_file_identity(&path, PURPOSE)?.is_some();
        ensure!(!(saved && pending), "conflicting Home key envelopes");
        let envelope = if pending { pending_path } else { path };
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

fn pending_envelope_path(enc: &Path) -> PathBuf {
    enc.with_file_name(".recovery-archive.key.enc.pending")
}

// The atomic writer can leave an unfinished write. Only the fixed pending
// name is a transaction. Never interpret a scratch file as an archive key.
fn clean_interrupted_writes(enc: &Path) -> Result<()> {
    for entry in std::fs::read_dir(enc.parent().context("missing archive directory")?)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(suffix) = name
            .strip_prefix(".recovery-archive.key.enc.")
            .or_else(|| name.strip_prefix("..recovery-archive.key.enc.pending."))
        else {
            continue;
        };
        let mut parts = suffix.split('.');
        if parts.next().and_then(|p| p.parse::<u32>().ok()).is_some()
            && parts.next().and_then(|p| p.parse::<u128>().ok()).is_some()
            && parts.next() == Some("tmp")
            && parts.next().is_none()
            && entry.file_type()?.is_file()
        {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn verify_archive(path: &Path, archive: &Key) -> Result<()> {
    if observe_optional_regular_file_identity(path, PURPOSE)?.is_some() {
        verify_retained_archive_key(path, archive)?;
    }
    Ok(())
}

// The Auth directory stays locked from the first read to vault publication.
// Only a missing item permits a fresh seal. A locked Keychain, a different
// backend or a key that cannot open the pending envelope leaves it intact.
fn seal_or_resume<B: HomeKekBackend>(
    path: &Path,
    enc: &Path,
    did: &str,
    backend: B,
    staged: Option<Envelope>,
) -> Result<(Key, Key)> {
    let pending = pending_envelope_path(enc);
    let name = backend.kek_backend_name();
    check_backend(staged.as_ref().map(Envelope::backend_name), name)?;
    let salt = staged.as_ref().map_or_else(rand::random, |e| e.salt);
    // Reuse an orphan from an older first seal. The public insert API stays
    // insert-only, and a retry never replaces an existing key.
    let existing = if name == PLATFORM_BACKEND {
        backend.stored_kek(did)?
    } else {
        None
    };
    let promote = staged.is_some() || name == PLATFORM_BACKEND;
    let (kek, archive) = match (staged, existing) {
        (Some(envelope), stored) if stored.is_some() || name == "passphrase" => {
            let kek = match stored {
                Some(kek) => kek,
                None => envelope_kek(Some(name), backend, did, &salt)?.1,
            };
            let archive = envelope.open(did, &kek)?;
            verify_archive(path, &archive)?;
            (kek, archive)
        }
        (_, existing) => {
            let archive = legacy_or_new(path, false)?;
            let kek = match existing {
                Some(key) => key,
                None => envelope_kek(None, backend, did, &salt)?.1,
            };
            let envelope = Envelope::wrap_named(name, (PURPOSE, did), salt, &kek, &archive)?;
            let target = if name == PLATFORM_BACKEND {
                &pending
            } else {
                enc
            };
            write_secret_bytes_atomic(target, &serde_json::to_vec_pretty(&envelope)?)?
                .context("wrapped archive key changed")?;
            #[cfg(test)]
            if name == PLATFORM_BACKEND {
                tests::interrupt_if_requested(SealPoint::Pending)?;
            }
            (kek, archive)
        }
    };
    if name == PLATFORM_BACKEND {
        B::commit_kek(did, &kek)?;
        #[cfg(test)]
        tests::interrupt_if_requested(SealPoint::Stored)?;
    }
    if promote {
        std::fs::rename(&pending, enc)?;
        sync_parent_directory(enc)?;
        #[cfg(test)]
        tests::interrupt_if_requested(SealPoint::Renamed)?;
    }
    let verified = Envelope::read(enc, PURPOSE)?.open(did, &kek)?;
    ensure!(
        bool::from(archive.ct_eq(&*verified)),
        "the saved key differs from the recovery archive key"
    );
    Ok((kek, verified))
}

pub(crate) fn unlock(
    dir: &Path,
    backend: impl HomeKekBackend,
    prefer_secret_service: bool,
) -> Result<(HomeKeyVault, File)> {
    ensure!(!object_helper_process(), "only Runtime can unlock Home");
    let did = elastos_identity::load_existing_did(dir)?.1;
    let path = recovery_archive_key_path(dir)?;
    let guard = lock_directory(dir, &path)?;
    let enc = path.with_extension("key.enc");
    let saved = envelope_present(dir, &enc)?;
    let envelope = if saved {
        Some(Envelope::read(&enc, PURPOSE)?)
    } else {
        clean_interrupted_writes(&enc)?;
        let pending = pending_envelope_path(&enc);
        observe_optional_regular_file_identity(&pending, PURPOSE)?
            .map(|_| Envelope::read(&pending, PURPOSE))
            .transpose()?
    };
    // Linux selects the desktop store only for a new Home. Saved and pending
    // envelopes always select the same backend, even when the desktop is locked.
    let use_service = prefer_secret_service
        && backend.kek_backend_name() == "passphrase"
        && envelope.as_ref().map_or_else(
            || probe_platform_kek() == PlatformKekAvailability::Available,
            |e| e.backend_name() == PLATFORM_BACKEND,
        );
    let (kek, archive) = match envelope {
        Some(envelope) if saved => {
            let name = Some(envelope.backend_name());
            let (_, kek) = if use_service {
                envelope_kek(name, PlatformKek, &did, &envelope.salt)?
            } else {
                envelope_kek(name, backend, &did, &envelope.salt)?
            };
            let key = envelope.open(&did, &kek)?;
            (kek, key)
        }
        staged if use_service => seal_or_resume(&path, &enc, &did, PlatformKek, staged)?,
        staged => seal_or_resume(&path, &enc, &did, backend, staged)?,
    };
    verify_archive(&path, &archive)?;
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
    let _item = HomeKekItemGuard::arm(dir);
    let plain = super::recovery_archive_key_path(dir)?;
    let enc = plain.with_extension("key.enc");
    let original = load_or_create_recovery_archive_key(dir)?;
    let mut held = File::open(&plain)?;
    let unlock =
        |s: &str| HomeKeyVault::unlock_with_policy(dir, zeroize::Zeroizing::new(s.into()), false);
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
    let _item = HomeKekItemGuard::arm(dir);
    let unlock =
        |s: &str| HomeKeyVault::unlock_with_policy(dir, zeroize::Zeroizing::new(s.into()), false);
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
    let _item = HomeKekItemGuard::arm(dir);
    let pending = unlock(
        dir,
        zeroize::Zeroizing::new(String::from("twelve chars")),
        false,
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
    HomeKeyVault::unlock_with_policy(
        dir,
        zeroize::Zeroizing::new(String::from("twelve chars")),
        false,
    )?;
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

#[cfg(test)]
#[cfg(all(
    feature = "passphrase-unlock",
    target_os = "macos",
    not(elastos_unsupported_os_check)
))]
fn keychain_home() -> Result<(tempfile::TempDir, String)> {
    let home = tempfile::tempdir()?;
    let did = elastos_identity::load_or_create_did(home.path())?.1;
    Ok((home, did))
}

#[cfg(test)]
#[cfg(all(
    feature = "passphrase-unlock",
    target_os = "macos",
    not(elastos_unsupported_os_check)
))]
fn envelope_paths(dir: &Path) -> Result<(std::path::PathBuf, std::path::PathBuf)> {
    let plain = recovery_archive_key_path(dir)?;
    let enc = plain.with_extension("key.enc");
    Ok((enc.clone(), pending_envelope_path(&enc)))
}

#[cfg(test)]
#[cfg(all(
    feature = "passphrase-unlock",
    target_os = "macos",
    not(elastos_unsupported_os_check)
))]
#[test]
fn crash_after_pending_envelope_before_keychain_store_still_unlocks() -> Result<()> {
    let (home, did) = keychain_home()?;
    let dir = home.path();
    let _item = HomeKekItemGuard::arm(dir);
    tests::interrupt_next_seal(SealPoint::Pending);
    let error = HomeKeyVault::unlock_with_kek(dir, MacosKeychainKek)
        .unwrap_err()
        .to_string();
    assert_eq!(error, "interrupted after pending envelope write");
    let (enc, pending) = envelope_paths(dir)?;
    assert!(pending.exists() && !enc.exists());
    assert!(crate::home_kek_platform::existing_platform_kek(&did)?.is_none());
    assert!(!HomeKeyVault::is_unlocked(dir));
    HomeKeyVault::unlock_with_kek(dir, MacosKeychainKek)?;
    assert!(enc.exists() && !pending.exists() && HomeKeyVault::is_unlocked(dir));
    let text = std::fs::read_to_string(&enc)?;
    assert!(text.contains("macos-keychain"));
    assert!(!text.contains("passphrase"));
    assert!(crate::home_kek_platform::existing_platform_kek(&did)?.is_some());
    HomeKeyVault::lock(dir);
    Ok(())
}

#[cfg(test)]
#[cfg(all(
    feature = "passphrase-unlock",
    target_os = "macos",
    not(elastos_unsupported_os_check)
))]
#[test]
fn crash_after_keychain_store_before_envelope_rename_still_unlocks() -> Result<()> {
    let (home, did) = keychain_home()?;
    let dir = home.path();
    let _item = HomeKekItemGuard::arm(dir);
    tests::interrupt_next_seal(SealPoint::Stored);
    let error = HomeKeyVault::unlock_with_kek(dir, MacosKeychainKek)
        .unwrap_err()
        .to_string();
    assert_eq!(error, "interrupted after keychain store");
    let (enc, pending) = envelope_paths(dir)?;
    assert!(pending.exists() && !enc.exists());
    assert!(crate::home_kek_platform::existing_platform_kek(&did)?.is_some());
    assert!(!HomeKeyVault::is_unlocked(dir));
    HomeKeyVault::unlock_with_kek(dir, MacosKeychainKek)?;
    assert!(enc.exists() && !pending.exists() && HomeKeyVault::is_unlocked(dir));
    let envelope = Envelope::read(&enc, PURPOSE)?;
    let archive = HomeKeyVault::archive_key(dir)?;
    let kek = crate::home_kek_platform::existing_platform_kek(&did)?.unwrap();
    assert!(envelope.open(&did, &kek)? == archive);
    HomeKeyVault::lock(dir);
    Ok(())
}

#[cfg(test)]
#[cfg(all(
    feature = "passphrase-unlock",
    target_os = "macos",
    not(elastos_unsupported_os_check)
))]
#[test]
fn orphan_keychain_item_without_envelope_still_unlocks() -> Result<()> {
    let (home, did) = keychain_home()?;
    let dir = home.path();
    let _item = HomeKekItemGuard::arm(dir);
    let mut key = Key::default();
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut *key);
    seal_or_unseal_platform_kek(&did, Some(&key))?;
    let (enc, pending) = envelope_paths(dir)?;
    assert!(!enc.exists() && !pending.exists());
    HomeKeyVault::unlock_with_kek(dir, MacosKeychainKek)?;
    let envelope = Envelope::read(&enc, PURPOSE)?;
    assert_eq!(envelope.backend_name(), "macos-keychain");
    let archive = HomeKeyVault::archive_key(dir)?;
    assert!(envelope.open(&did, &key)? == archive);
    HomeKeyVault::lock(dir);
    let wrong = HomeKeyVault::unlock_with_kek(dir, zeroize::Zeroizing::new("twelve chars".into()));
    assert!(wrong.is_err() && !HomeKeyVault::is_unlocked(dir));
    Ok(())
}
