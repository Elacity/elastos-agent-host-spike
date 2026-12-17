use super::*;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use zeroize::Zeroizing;

const PHRASE: &str = "test Home passphrase";

fn unlock_home(dir: &Path) -> Result<()> {
    HomeKeyVault::unlock_with_kek(dir, Zeroizing::new(PHRASE.to_owned()))
}

#[cfg(not(feature = "passphrase-unlock"))]
#[test]
fn passphrase_unlock_refuses_before_derivation_without_zeroize() -> Result<()> {
    struct UnexpectedDerivation;
    impl HomeKekBackend for UnexpectedDerivation {
        fn kek_backend_name(&self) -> &'static str {
            "passphrase"
        }

        fn derive_passphrase_kek(self, _: &[u8; 16]) -> Result<Key> {
            panic!("unlock called the key backend")
        }

        fn home_kek(self, _: &str, salt: &[u8; 16], _: bool) -> Result<Key> {
            self.derive_passphrase_kek(salt)
        }
    }

    let home = tempfile::tempdir()?;
    let dir = home.path();
    let did = elastos_identity::load_or_create_did(dir)?.1;
    let plain = recovery_archive_key_path(dir)?;
    let original = load_or_create_recovery_archive_key(dir)?;
    let error = unlock_home(dir).unwrap_err().to_string();
    assert!(error.contains("passphrase-unlock") && error.contains("zeroize"));
    let enc = plain.with_extension("key.enc");
    assert!(!enc.try_exists()?);
    assert!(Zeroizing::new(PHRASE.to_owned())
        .derive_passphrase_kek(&[0; 16])
        .is_err());

    let envelope = Envelope::wrap((PURPOSE, &did), [5; 16], &Key::new([9; 32]), &original)?;
    write_secret_json_atomic(&enc, &envelope)?;
    assert_eq!(
        HomeKeyVault::unlock_with_kek(dir, UnexpectedDerivation)
            .unwrap_err()
            .to_string(),
        error
    );
    assert!(!HomeKeyVault::is_unlocked(dir));
    assert!(load_or_create_recovery_archive_key(dir).is_err_and(|e| e.is::<HomeLockedError>()));
    verify_retained_archive_key(&plain, &original)?;
    Ok(())
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn repeated_unlock_refuses_missing_envelope_on_fresh_home() -> Result<()> {
    check_missing_envelope(false)
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn repeated_unlock_refuses_missing_envelope_on_migrated_home() -> Result<()> {
    check_missing_envelope(true)
}

#[cfg(feature = "passphrase-unlock")]
fn check_missing_envelope(migrated: bool) -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let _item = HomeKekItemGuard::arm(dir);
    let plain = recovery_archive_key_path(dir)?;
    let enc = plain.with_extension("key.enc");
    if migrated {
        load_or_create_recovery_archive_key(dir)?;
    }
    unlock_home(dir)?;
    let original = HomeKeyVault::archive_key(dir)?;
    fs::remove_file(&enc)?;

    let result = HomeKeyVault::unlock_with_kek(dir, Zeroizing::new("another passphrase".into()));
    assert!(result.is_err(), "accepted repeated unlock");
    assert!(!enc.try_exists()?);
    assert!(HomeKeyVault::archive_key(dir)? == original);
    assert_eq!(plain.try_exists()?, migrated);
    if migrated {
        verify_retained_archive_key(&plain, &original)?;
    }
    HomeKeyVault::lock(dir);
    Ok(())
}

#[test]
fn secret_key_owner_must_match_for_both_files() -> Result<()> {
    let home = tempfile::tempdir()?;
    let uid = nix::unistd::Uid::effective().as_raw();
    for name in ["recovery-archive.key", "recovery-archive.key.enc"] {
        let path = home.path().join(name);
        write_secret_bytes_atomic(&path, &[7; 32])?;
        let metadata = open_secret_key(&path)?.metadata()?;
        check_secret_key_metadata(&metadata, uid)?;
        // Exercise a foreign owner without changing the process credentials.
        assert!(check_secret_key_metadata(&metadata, uid ^ 1).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
        assert!(check_secret_key_metadata(&path.metadata()?, uid ^ 1).is_err());
    }
    Ok(())
}

#[test]
fn key_directory_must_be_a_real_directory() -> Result<()> {
    let home = tempfile::tempdir()?;
    let path = home.path().join("Auth");
    let alias = home.path().join("alias");
    fs::create_dir(&path)?;
    open_auth_directory(&path)?;
    symlink(&path, &alias)?;
    assert!(open_auth_directory(&alias).is_err());
    let key = path.join("recovery-archive.key");
    write_secret_bytes_atomic(&key, &[7; 32])?;
    assert!(open_auth_directory(&key).is_err());
    assert!(verify_retained_archive_key(&alias.join("recovery-archive.key"), &[7; 32]).is_err());
    Ok(())
}

#[test]
fn secret_key_requires_exact_private_mode() -> Result<()> {
    let home = tempfile::tempdir()?;
    let path = home.path().join("recovery-archive.key");
    write_secret_bytes_atomic(&path, &[7; 32])?;
    open_secret_key(&path)?;
    for mode in [0o640, 0o400, 0o700, 0o1600] {
        fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
        let error = open_secret_key(&path).unwrap_err().to_string();
        assert!(error.contains(&path.display().to_string()) && error.contains("0600"));
    }
    Ok(())
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn repair_legacy_mode_before_and_after_wrapping() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let _item = HomeKekItemGuard::arm(dir);
    let plain = recovery_archive_key_path(dir)?;
    let enc = plain.with_extension("key.enc");
    let original = load_or_create_recovery_archive_key(dir)?;
    let held = fs::File::open(&plain)?;
    let loosen = || held.set_permissions(fs::Permissions::from_mode(0o644));
    let mode = || held.metadata().unwrap().permissions().mode() & 0o7777;
    loosen()?;
    crate::library::object_helper_init_extra(dir, "test")?;
    assert_eq!(mode(), 0o600);
    loosen()?;
    assert!(load_or_create_recovery_archive_key(dir)? == original);
    assert_eq!(mode(), 0o600);
    fs::set_permissions(&plain, fs::Permissions::from_mode(0o640))?;
    assert!(unlock_home(dir).is_err());
    assert!(!enc.exists() && !HomeKeyVault::is_unlocked(dir));
    assert!(load_or_create_recovery_archive_key(dir).is_err());
    loosen()?;
    unlock_home(dir)?;
    assert_eq!(mode(), 0o600);
    HomeKeyVault::lock(dir);
    loosen()?;
    verify_retained_archive_key(&plain, &original)?;
    assert_eq!(mode(), 0o600);
    fs::set_permissions(&plain, fs::Permissions::from_mode(0o640))?;
    assert!(verify_retained_archive_key(&plain, &original).is_err());
    assert!(unlock_home(dir).is_err());
    assert!(enc.exists() && !HomeKeyVault::is_unlocked(dir));
    Ok(())
}

#[test]
fn refuse_linked_secret_keys() -> Result<()> {
    let home = tempfile::tempdir()?;
    let path = home.path().join("recovery-archive.key");
    let alias = home.path().join("alias");
    write_secret_bytes_atomic(&path, &[7; 32])?;
    fs::hard_link(&path, &alias)?;
    assert!(open_secret_key(&path).is_err());
    fs::remove_file(&alias)?;
    open_secret_key(&path)?;
    symlink(&path, &alias)?;
    assert!(open_secret_key(&alias).is_err());
    Ok(())
}

#[test]
fn wrapped_key_authenticates_the_home_did() -> Result<()> {
    let key = Key::new([7; 32]);
    let kek = Key::new([9; 32]);
    let envelope = Envelope::wrap((PURPOSE, "did:example:home"), [5; 16], &kek, &key)?;
    assert!(envelope.open("did:example:home", &kek)? == key);
    let err = envelope.open("did:example:other", &kek).err().unwrap();
    assert_eq!(
        err.to_string(),
        "wrong Home passphrase or corrupted wrapped key"
    );
    Ok(())
}

#[test]
fn envelope_rejects_each_changed_header_and_fingerprint() -> Result<()> {
    let home = tempfile::tempdir()?;
    let path = home.path().join("recovery-archive.key.enc");
    let key = Key::new([7; 32]);
    let kek = Key::new([9; 32]);
    let did = "did:example:home";
    let envelope = Envelope::wrap((PURPOSE, did), [5; 16], &kek, &key)?;
    let original = serde_json::to_value(envelope)?;
    write_secret_json_atomic(&path, &original)?;
    assert!(Envelope::read(&path, PURPOSE)?.open(did, &kek)? == key);
    for (field, value) in [
        ("schema", "elastos.home.wrapped-key/v2"),
        ("key_purpose", "other-purpose"),
        ("kek_backend", "other-backend"),
        ("kdf_params", "argon2id:v=19,m=19456,t=1,p=1,len=32"),
    ] {
        let mut changed = original.clone();
        changed[field] = value.into();
        write_secret_json_atomic(&path, &changed)?;
        assert!(Envelope::read(&path, PURPOSE).is_err(), "accepted {field}");
    }
    let mut changed = original;
    changed["key_fingerprint"] = "00".repeat(32).into();
    write_secret_json_atomic(&path, &changed)?;
    assert!(Envelope::read(&path, PURPOSE)?.open(did, &kek).is_err());
    Ok(())
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn saved_envelope_contains_only_the_wrapped_key_and_metadata() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let _item = HomeKekItemGuard::arm(dir);
    let plain = recovery_archive_key_path(dir)?;
    fs::create_dir_all(plain.parent().unwrap())?;
    let key = b"0123456789abcdef0123456789abcdef";
    write_secret_bytes_atomic(&plain, key)?;
    unlock_home(dir)?;
    HomeKeyVault::lock(dir);
    let bytes = fs::read(plain.with_extension("key.enc"))?;
    let text = std::str::from_utf8(&bytes)?;
    assert!(!text.contains(PHRASE));
    assert!(!text.contains(std::str::from_utf8(key)?));
    assert!(!text.contains(&hex::encode(key)) && !text.contains(&b64_url(key)));
    let json: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(json.as_object().unwrap().len(), 8);
    assert!(json["schema"] == "elastos.home.wrapped-key/v1");
    assert!(json["key_purpose"] == "recovery-archive");
    if json["kek_backend"] == sealing_kek_backend(PlatformKekAvailability::Available) {
        assert!(json["kdf_params"].is_null());
    } else {
        assert!(json["kek_backend"] == "passphrase");
        assert!(json["kdf_params"] == "argon2id:v=19,m=19456,t=2,p=1,len=32");
    }
    assert!(json["key_fingerprint"] == hex::encode(Sha256::digest(key)));
    assert_eq!(json["salt"].as_array().unwrap().len(), 16);
    assert_eq!(json["nonce"].as_array().unwrap().len(), 12);
    let ciphertext = b64_url_decode(json["ciphertext"].as_str().unwrap())?;
    assert_eq!(ciphertext.len(), 48);
    assert!(!ciphertext.windows(key.len()).any(|part| part == key));
    Ok(())
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn unlocked_attach_uses_the_envelope_and_refuses_its_removal() -> Result<()> {
    let source = tempfile::tempdir()?;
    let mut protection = store_test_principal_root_protection(source.path(), "person:local:owner");
    let archive = protection.protectors[0].archive.take().unwrap();
    let kit = recovery_kit_from_archive(source.path(), &archive)?;
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let _item = HomeKekItemGuard::arm(dir);
    let plain = recovery_archive_key_path(dir)?;
    unlock_home(dir)?;
    assert!(!plain.exists());
    assert!(!attach_recovery_archive(dir, &mut protection, &kit)?);
    let attached = protection.protectors[0].archive.as_ref().unwrap();
    recovery_kit_from_archive(dir, attached)?;
    assert!(!plain.exists());
    fs::remove_file(plain.with_extension("key.enc"))?;
    assert!(HomeKeyVault::is_unlocked(dir));
    assert!(load_or_create_recovery_archive_key(dir).is_err());
    assert!(!plain.exists());
    HomeKeyVault::lock(dir);
    Ok(())
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn object_helper_refuses_vault_unlock_and_public_raw_key() -> Result<()> {
    use std::os::unix::process::CommandExt;
    const FIXTURE: &str = "TEST_ARCHIVE_HELPER_REFUSAL_HOME";
    if let Some(path) = std::env::var_os(FIXTURE) {
        let dir = Path::new(&path);
        assert!(object_helper_process());
        assert_eq!(
            unlock_home(dir).unwrap_err().to_string(),
            "only Runtime can unlock Home"
        );
        assert!(!HomeKeyVault::is_unlocked(dir));
        let error = load_or_create_recovery_archive_key(dir)
            .unwrap_err()
            .to_string();
        let key = recovery_archive_key_path(dir)?;
        assert!(error.contains(&key.display().to_string()) && error.contains("0600"));
        assert_eq!(key.metadata()?.permissions().mode() & 0o7777, 0o644);
        return Ok(());
    }
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let _item = HomeKekItemGuard::arm(dir);
    load_or_create_recovery_archive_key(dir)?;
    unlock_home(dir)?;
    HomeKeyVault::lock(dir);
    let plain = recovery_archive_key_path(dir)?;
    fs::set_permissions(plain, fs::Permissions::from_mode(0o644))?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .arg0("object-provider")
        .env("ELASTOS_OBJECT_HELPER", "1")
        .env(FIXTURE, dir)
        .arg("object_helper_refuses_vault_unlock_and_public_raw_key")
        .status()?;
    assert!(status.success());
    Ok(())
}

#[test]
fn pending_platform_envelope_blocks_plaintext_creation() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    let plain = recovery_archive_key_path(dir)?;
    fs::create_dir_all(plain.parent().unwrap())?;
    write_secret_bytes_atomic(
        &plain.with_file_name(".recovery-archive.key.enc.pending"),
        b"{}",
    )?;
    assert!(load_or_create_recovery_archive_key(dir).is_err());
    assert!(!plain.exists());
    Ok(())
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn platform_seal_restarts_at_each_commit_boundary() -> Result<()> {
    for migrate in [false, true] {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let did = elastos_identity::load_or_create_did(dir)?.1;
        let plain = recovery_archive_key_path(dir)?;
        let enc = plain.with_extension("key.enc");
        let pending = enc.with_file_name(PENDING_ENVELOPE_NAME);
        fs::create_dir_all(plain.parent().unwrap())?;
        let retained = migrate
            .then(|| load_or_create_recovery_archive_key(dir))
            .transpose()?;

        // A partial atomic write never becomes the pending envelope.
        fs::write(
            enc.with_file_name("..recovery-archive.key.enc.pending.1.2.tmp"),
            b"{",
        )?;
        let stopped = seal_platform(&plain, &did, None, |kek| {
            Envelope::read(&pending, PURPOSE)?.open(&did, kek)?;
            anyhow::bail!("before insert")
        });
        assert_eq!(stopped.unwrap_err().to_string(), "before insert");
        assert!(pending.exists() && !enc.exists());
        assert!(load_or_create_recovery_archive_key(dir).is_err());
        assert_eq!(plain.exists(), migrate);

        // A successful insert followed by a failed rename leaves both halves.
        let mut item = None;
        let failed = seal_platform(&plain, &did, None, |kek| {
            item = Some(kek.clone());
            fs::create_dir(&enc)?;
            Ok(kek.clone())
        });
        assert!(failed.unwrap_err().is::<std::io::Error>());
        fs::remove_dir(&enc)?;
        let kek = item.unwrap();
        let expected = Envelope::read(&pending, PURPOSE)?.open(&did, &kek)?;
        if let Some(original) = retained {
            assert!(expected == original);
        }
        let bytes = fs::read(&pending)?;
        let retry = |key| seal_platform(&plain, &did, Some(key), |_| panic!("duplicate insert"));
        assert!(retry(Key::default()).is_err());
        assert_eq!(fs::read(&pending)?, bytes);
        let (saved, archive) = retry(kek.clone())?;
        assert!(saved == kek && archive == expected);
        assert!(!pending.exists() && fs::read(&enc)? == bytes);

        // Restart after rename but before publication. Only the final file
        // and the stored key are needed, and no availability probe runs.
        assert!(!HomeKeyVault::is_unlocked(dir));
        HomeKeyVault::unlock_with_probe(
            dir,
            StandInBackend {
                name: PLATFORM_BACKEND,
                kek,
            },
            || panic!("probed a stored backend"),
        )?;
        assert!(load_or_create_recovery_archive_key(dir)? == expected);
        HomeKeyVault::lock(dir);
    }
    Ok(())
}

#[test]
fn platform_seal_reuses_an_orphan_item() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    let did = elastos_identity::load_or_create_did(dir)?.1;
    let plain = recovery_archive_key_path(dir)?;
    let original = load_or_create_recovery_archive_key(dir)?;
    let item = Key::new([7; 32]);
    let (kek, archive) = seal_platform(&plain, &did, Some(item.clone()), |_| {
        panic!("duplicate insert")
    })?;
    assert!(item == kek && archive == original);
    Ok(())
}
