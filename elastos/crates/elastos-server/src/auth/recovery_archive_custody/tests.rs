use super::*;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{symlink, PermissionsExt};
use zeroize::Zeroizing;

const PHRASE: &str = "test Home passphrase";

#[cfg(feature = "passphrase-unlock")]
#[test]
fn cancelled_wrap_skips_derivation_and_file_creation() -> Result<()> {
    struct UnexpectedDerivation;
    impl HomeKekBackend for UnexpectedDerivation {
        fn derive_passphrase_kek(self, _: &[u8; 16]) -> Result<Key> {
            anyhow::bail!("cancelled request reached key derivation")
        }
    }
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let cancel = CancellationFlag::new();
    cancel.cancel();
    let error = HomeKeyVault::wrap_keys(dir, UnexpectedDerivation, Some(&cancel)).unwrap_err();
    assert_eq!(error.to_string(), "Home unlock was cancelled");
    assert_no_archive_key_files(dir)?;
    assert!(!HomeKeyVault::is_unlocked(dir));
    Ok(())
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn cancelled_wrap_preserves_fresh_legacy_and_interrupted_files() -> Result<()> {
    struct CancelDuringDerivation(CancellationFlag);
    impl HomeKekBackend for CancelDuringDerivation {
        fn derive_passphrase_kek(self, salt: &[u8; 16]) -> Result<Key> {
            let key = Zeroizing::new(PHRASE.to_owned()).derive_passphrase_kek(salt)?;
            self.0.cancel();
            Ok(key)
        }
    }
    for (legacy, interrupted) in [(false, false), (true, false), (true, true)] {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        elastos_identity::load_or_create_did(dir)?;
        let plain = recovery_archive_key_path(dir)?;
        let enc = plain.with_extension("key.enc");
        if legacy {
            plant_legacy_key(dir)?;
        }
        if interrupted {
            unlock_home(dir)?;
            HomeKeyVault::lock(dir);
            plant_legacy_key(dir)?;
        }
        let saved = interrupted.then(|| fs::read(&enc)).transpose()?;
        let cancel = CancellationFlag::new();
        let backend = CancelDuringDerivation(cancel.clone());
        let error = HomeKeyVault::wrap_keys(dir, backend, Some(&cancel)).unwrap_err();
        assert_eq!(error.to_string(), "Home unlock was cancelled");
        assert!(!HomeKeyVault::is_unlocked(dir));
        assert_eq!(enc.try_exists()?, interrupted);
        if let Some(bytes) = saved {
            assert_eq!(fs::read(&enc)?, bytes);
        }
        assert_eq!(plain.try_exists()?, legacy);
        if legacy {
            assert_eq!(fs::read(&plain)?, [7; 32]);
        }
        unlock_home(dir)?;
        assert!(enc.is_file() && !plain.try_exists()?);
        HomeKeyVault::lock(dir);
    }
    Ok(())
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn unlocked_home_with_plaintext_in_place_of_envelope_reports_conflict() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    unlock_home(dir)?;
    let plain = recovery_archive_key_path(dir)?;
    fs::remove_file(plain.with_extension("key.enc"))?;
    plant_legacy_key(dir)?;
    let status = || {
        crate::api::gateway_local_control::home_security_command(
            dir.to_owned(),
            "status".into(),
            Zeroizing::new(Vec::new()),
            None,
        )
    };
    assert_eq!(
        status(),
        Err((
            axum::http::StatusCode::CONFLICT,
            RECOVERY_ARCHIVE_KEY_MISSING.into()
        ))
    );
    for error in [
        load_existing_recovery_archive_key(dir).unwrap_err(),
        load_or_create_recovery_archive_key(dir).unwrap_err(),
    ] {
        assert!(error.is::<CustodyError>());
        assert_eq!(error.to_string(), RECOVERY_ARCHIVE_KEY_MISSING);
    }
    assert!(HomeKeyVault::is_unlocked(dir));
    HomeKeyVault::lock(dir);
    // This Home shows no sign that its passphrase was ever used.
    assert_eq!(status(), Ok(true));
    assert_eq!(fs::read(plain)?, [7; 32]);
    Ok(())
}

fn unlock_home(dir: &Path) -> Result<()> {
    HomeKeyVault::unlock_with_kek(dir, Zeroizing::new(PHRASE.to_owned()))
}

#[cfg(feature = "passphrase-unlock")]
fn inspect_during_transition(mutation: fn(&Path) -> &'static std::sync::Mutex<()>) -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    unlock_home(dir)?;
    let (tx, rx) = std::sync::mpsc::channel();
    // The timeout returns the transition lock before joining a blocked reader.
    let result = std::thread::scope(|scope| {
        let (start, ready) = std::sync::mpsc::channel();
        scope.spawn(move || {
            ready.recv().unwrap();
            let _mutation = mutation(dir).lock().unwrap();
            let _ = tx.send(load_existing_recovery_archive_key(dir));
        });
        HomeKeyVault::run_startup(dir, StartupTask::PublishedCids, move |_| {
            start.send(())?;
            rx.recv_timeout(std::time::Duration::from_secs(3))??;
            Ok(())
        })
    });
    HomeKeyVault::lock(dir);
    result
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn auth_mutation_inspects_archive_during_home_transition() -> Result<()> {
    inspect_during_transition(auth_state_mutation_lock)
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn object_mutation_inspects_archive_during_home_transition() -> Result<()> {
    inspect_during_transition(principal_root_object_mutation_lock)
}

#[cfg(not(feature = "passphrase-unlock"))]
#[test]
fn passphrase_unlock_refuses_before_derivation_without_zeroize() -> Result<()> {
    struct UnexpectedDerivation;
    impl HomeKekBackend for UnexpectedDerivation {
        fn derive_passphrase_kek(self, _: &[u8; 16]) -> Result<Key> {
            panic!("unlock called the key backend")
        }
    }

    let home = tempfile::tempdir()?;
    let dir = home.path();
    let did = elastos_identity::load_or_create_did(dir)?.1;
    let plain = recovery_archive_key_path(dir)?;
    let original = plant_legacy_key(dir)?;
    let error = unlock_home(dir).unwrap_err().to_string();
    assert_eq!(error, PASSPHRASE_UNLOCK_DISABLED);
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
    assert_eq!(fs::read(&plain)?, &original[..]);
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
    let plain = recovery_archive_key_path(dir)?;
    let enc = plain.with_extension("key.enc");
    if migrated {
        plant_legacy_key(dir)?;
    }
    unlock_home(dir)?;
    let original = HomeKeyVault::archive_key(dir)?;
    fs::remove_file(&enc)?;

    let result = HomeKeyVault::unlock_with_kek(dir, Zeroizing::new("another passphrase".into()));
    assert!(result.is_err(), "accepted repeated unlock");
    assert!(!enc.try_exists()?);
    assert!(HomeKeyVault::archive_key(dir)? == original);
    assert!(!plain.try_exists()?);
    HomeKeyVault::lock(dir);
    Ok(())
}

/// The wrapped key is gone after the passphrase was in use, with nothing in its
/// place or with an old key from a backup. Home refuses, names the file and
/// writes nothing. When the file is back, the same key opens.
#[cfg(feature = "passphrase-unlock")]
#[test]
fn a_home_that_had_a_passphrase_never_goes_on_without_its_key() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    unlock_home(dir)?;
    let original = HomeKeyVault::archive_key(dir)?;
    crate::wallet_key_custody::load_or_create_wallet_storage_key(dir)?;
    let plain = recovery_archive_key_path(dir)?;
    let enc = plain.with_extension("key.enc");
    let saved = fs::read(&enc)?;
    HomeKeyVault::lock(dir);
    fs::remove_file(&enc)?;
    for old_key in [false, true] {
        if old_key {
            plant_legacy_key(dir)?;
        }
        for error in [
            HomeKeyVault::inspect(dir).err().unwrap(),
            unlock_home(dir).unwrap_err(),
            load_or_create_recovery_archive_key(dir).unwrap_err(),
            load_existing_recovery_archive_key(dir).unwrap_err(),
            crate::auth::reads::locked_for_an_update(dir).unwrap_err(),
        ] {
            assert_eq!(error.to_string(), KEY_LOST, "old key: {old_key}");
        }
        assert!(crate::home_key_custody::apps_locked(dir));
        assert!(!enc.try_exists()?);
        assert_eq!(plain.try_exists()?, old_key);
    }
    fs::remove_file(&plain)?;
    write_secret_bytes_atomic(&enc, &saved)?;
    unlock_home(dir)?;
    assert!(HomeKeyVault::archive_key(dir)? == original);
    HomeKeyVault::lock(dir);
    Ok(())
}

/// Newer rows push the ones about the passphrase out of the audit record, and
/// there is no wallet key that could tell. The Home still knows. One that never
/// had a passphrase starts as new.
#[cfg(feature = "passphrase-unlock")]
#[test]
fn a_passphrase_is_not_forgotten_with_the_audit_rows_about_it() -> Result<()> {
    use crate::home_key_custody::{apps_locked, record_home_audit};
    for had_passphrase in [false, true] {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        elastos_identity::load_or_create_did(dir)?;
        if had_passphrase {
            unlock_home(dir)?;
            record_home_audit(dir, "auth.home.unlocked", None, "unlocked", "ok")?;
            HomeKeyVault::lock(dir);
            fs::remove_file(recovery_archive_key_path(dir)?.with_extension("key.enc"))?;
        }
        for _ in 0..crate::auth::AUDIT_RETENTION_LIMIT {
            record_home_audit(dir, "auth.session.refreshed", None, "later", "ok")?;
        }
        let state = crate::auth::load_auth_state(dir)?;
        let about = |row: &elastos_runtime::auth::RuntimeAuditEventV1| {
            row.event_type.starts_with("auth.home.")
        };
        assert!(!state.audit.iter().any(about));
        assert_eq!(key_lost(dir)?, had_passphrase);
        assert_eq!(apps_locked(dir), had_passphrase);
        match HomeKeyVault::inspect(dir) {
            Ok(HomeKeyState::FreshUninitialized) => assert!(!had_passphrase),
            Ok(_) => panic!("neither new nor refused"),
            Err(error) => {
                assert_eq!(error.to_string(), KEY_LOST);
                assert!(had_passphrase);
            }
        }
    }
    Ok(())
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn locked_unlock_refuses_missing_envelope_when_recovery_archives_exist() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    unlock_home(dir)?;
    let original = HomeKeyVault::archive_key(dir)?;
    let protection = store_test_principal_root_protection(dir, "person:local:owner");
    let archive = protection.protectors[0].archive.clone().unwrap();
    let kit = recovery_kit_from_archive(dir, &archive)?;
    let plain = recovery_archive_key_path(dir)?;
    let enc = plain.with_extension("key.enc");
    let saved = fs::read(&enc)?;
    HomeKeyVault::lock(dir);
    fs::remove_file(&enc)?;

    let error = unlock_home(dir).unwrap_err().to_string();
    assert_eq!(error, "the wrapped recovery archive key is missing");
    assert!(!enc.try_exists()?);
    assert!(!plain.try_exists()?);
    assert!(!HomeKeyVault::is_unlocked(dir));

    write_secret_bytes_atomic(&enc, &saved)?;
    unlock_home(dir)?;
    assert!(HomeKeyVault::archive_key(dir)? == original);
    assert_eq!(recovery_kit_from_archive(dir, &archive)?.kit_id, kit.kit_id);
    HomeKeyVault::lock(dir);
    Ok(())
}

#[test]
fn secret_key_owner_must_match_for_both_files() -> Result<()> {
    let home = tempfile::tempdir()?;
    let uid = nix::unistd::Uid::effective().as_raw();
    for name in ["recovery-archive.key", "recovery-archive.key.enc"] {
        let path = home.path().join(name);
        open_new_secret_file(&path)?.write_all(&[7; 32])?;
        let metadata = open_secret_key(&path)?.metadata()?;
        check_secret_key_metadata(&metadata, uid)?;
        // Exercise a foreign owner without changing the process credentials.
        assert_eq!(
            check_secret_key_metadata(&metadata, uid ^ 1)
                .unwrap_err()
                .to_string(),
            "another user owns the key file"
        );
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
    open_new_secret_file(&key)?.write_all(&[7; 32])?;
    assert!(open_auth_directory(&key).is_err());
    assert!(remove_verified_archive_key(&alias.join("recovery-archive.key"), &[7; 32]).is_err());
    Ok(())
}

#[test]
fn secret_key_requires_exact_private_mode() -> Result<()> {
    let home = tempfile::tempdir()?;
    let path = home.path().join("recovery-archive.key");
    open_new_secret_file(&path)?.write_all(&[7; 32])?;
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
    let plain = recovery_archive_key_path(dir)?;
    let enc = plain.with_extension("key.enc");
    let original = plant_legacy_key(dir)?;
    let held = fs::File::open(&plain)?;
    let loosen = || held.set_permissions(fs::Permissions::from_mode(0o644));
    let mode = || held.metadata().unwrap().permissions().mode() & 0o7777;
    loosen()?;
    crate::library::object_helper_init_extra(dir, "test")?;
    assert!(load_or_create_recovery_archive_key(dir)? == original);
    assert_eq!(mode(), 0o644);
    fs::set_permissions(&plain, fs::Permissions::from_mode(0o640))?;
    assert!(unlock_home(dir).is_err());
    assert!(!enc.exists() && !HomeKeyVault::is_unlocked(dir));
    loosen()?;
    crate::gateway_cmd::verify_ready_after_prepare(dir)?;
    assert!(matches!(
        HomeKeyVault::inspect(dir)?,
        HomeKeyState::NoPassphrase(_)
    ));
    unlock_home(dir)?;
    assert_eq!(mode(), 0o600);
    assert!(load_or_create_recovery_archive_key(dir)? == original);
    assert!(enc.exists() && !plain.exists());
    HomeKeyVault::lock(dir);
    Ok(())
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn an_older_home_starts_until_its_keys_are_wrapped() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let plain = recovery_archive_key_path(dir)?;
    let original = plant_legacy_key(dir)?;
    fs::set_permissions(&plain, fs::Permissions::from_mode(0o644))?;
    crate::gateway_cmd::verify_ready_after_prepare(dir)?;
    assert!(matches!(
        HomeKeyVault::inspect(dir)?,
        HomeKeyState::NoPassphrase(_)
    ));
    assert!(load_or_create_recovery_archive_key(dir)? == original);
    fs::set_permissions(&plain, fs::Permissions::from_mode(0o640))?;
    let error = crate::gateway_cmd::verify_ready_after_prepare(dir)
        .expect_err("loose key permissions must refuse startup");
    assert!(
        error
            .to_string()
            .contains(crate::auth_state_files::RECOVERY_ARCHIVE_KEY_UNSAFE_PERMISSIONS),
        "{error}"
    );
    fs::set_permissions(&plain, fs::Permissions::from_mode(0o644))?;
    unlock_home(dir)?;
    assert_eq!(
        fs::metadata(plain.with_extension("key.enc"))?
            .permissions()
            .mode()
            & 0o7777,
        0o600
    );
    assert!(load_or_create_recovery_archive_key(dir)? == original);
    assert!(!plain.exists());
    HomeKeyVault::lock(dir);
    Ok(())
}

/// The update guide ends with moving the copy of the data folder away, or
/// deleting it: a passphrase set later does not close what was copied before.
#[cfg(feature = "passphrase-unlock")]
#[test]
fn a_copy_from_before_the_passphrase_opens_without_it() -> Result<()> {
    use elastos_common::test_process::TestCommand as _;
    let place = tempfile::tempdir()?;
    let [home, copy] = ["elastos", "elastos-2.0.2"].map(|name| place.path().join(name));
    fs::create_dir(&home)?;
    fs::set_permissions(&home, fs::Permissions::from_mode(0o700))?;
    let person = "person:local:owner";
    let protection = store_test_principal_root_protection(&home, person);
    let root = &protection.localhost_root;
    let uri = format!("{root}/Documents/private.txt");
    let file = |dir: &Path| rooted_localhost_fs_path(dir, &uri).unwrap();
    write_principal_root_object(&home, person, root, &uri, &file(&home), b"my file")?;
    // An updated Home still has the key file that it had before.
    let plain = recovery_archive_key_path(&home)?;
    let key = HomeKeyVault::archive_key(&home)?;
    HomeKeyVault::lock(&home);
    fs::remove_file(plain.with_extension("key.enc"))?;
    open_new_secret_file(&plain)?.write_all(key.as_ref())?;

    let copied = std::process::Command::new("cp")
        .arg("-Rp")
        .args([&home, &copy])
        .test_status()?;
    assert!(copied.success());
    unlock_home(&home)?;
    HomeKeyVault::lock(&home);

    let read = |dir: &Path| read_principal_root_object(dir, person, root, &uri, &file(dir));
    assert!(read(&home).is_err());
    assert!(!HomeKeyVault::is_unlocked(&copy));
    assert_eq!(read(&copy)?, b"my file");
    Ok(())
}

#[test]
fn refuse_linked_secret_keys() -> Result<()> {
    let home = tempfile::tempdir()?;
    let path = home.path().join("recovery-archive.key");
    let alias = home.path().join("alias");
    open_new_secret_file(&path)?.write_all(&[7; 32])?;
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
    let plain = recovery_archive_key_path(dir)?;
    fs::create_dir_all(plain.parent().unwrap())?;
    let key = b"0123456789abcdef0123456789abcdef";
    open_new_secret_file(&plain)?.write_all(key)?;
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
    assert!(json["kek_backend"] == "passphrase");
    assert!(json["kdf_params"] == "argon2id:v=19,m=19456,t=2,p=1,len=32");
    assert!(json["key_fingerprint"] == hex::encode(Sha256::digest(key)));
    assert_eq!(json["salt"].as_array().unwrap().len(), 16);
    assert_eq!(json["nonce"].as_array().unwrap().len(), 12);
    let ciphertext = b64_url_decode(json["ciphertext"].as_str().unwrap())?;
    assert_eq!(ciphertext.len(), 48);
    assert!(!ciphertext.windows(key.len()).any(|part| part == key));
    Ok(())
}

#[test]
fn recovery_kit_open_refuses_without_creating_plaintext_key() -> Result<()> {
    let source = tempfile::tempdir()?;
    let mut protection = store_test_principal_root_protection(source.path(), "person:local:owner");
    let archive = protection.protectors[0].archive.take().unwrap();
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let plain = recovery_archive_key_path(dir)?;
    std::fs::create_dir_all(plain.parent().unwrap())?;
    assert!(!plain.exists());
    let error = recovery_kit_from_archive(dir, &archive).unwrap_err();
    assert!(error.is::<HomeLockedError>(), "{error}");
    assert!(
        !error
            .to_string()
            .contains(OBJECT_HELPER_RECOVERY_KEY_REFUSAL),
        "{error}"
    );
    assert!(
        !plain.exists(),
        "opening a recovery kit must not create recovery-archive.key"
    );
    assert!(load_or_create_recovery_archive_key(dir).is_err());
    assert!(load_existing_recovery_archive_key(dir).is_err());
    assert!(!plain.exists());
    super::assert_no_archive_key_files(dir)?;
    Ok(())
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn replaced_envelope_refuses_the_cached_archive_key() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    let did = elastos_identity::load_or_create_did(dir)?.1;
    unlock_home(dir)?;
    let original = load_or_create_recovery_archive_key(dir)?;
    let enc = recovery_archive_key_path(dir)?.with_extension("key.enc");
    let saved = fs::read(&enc)?;
    let salt = Envelope::read(&enc, PURPOSE)?.salt;
    let kek = Zeroizing::new(PHRASE.to_owned()).derive_passphrase_kek(&salt)?;
    let other = Envelope::wrap((PURPOSE, &did), salt, &kek, &Key::new([3; 32]))?;
    write_secret_json_atomic(&enc, &other)?;
    let created = load_or_create_recovery_archive_key(dir).unwrap_err();
    let existing = load_existing_recovery_archive_key(dir).unwrap_err();
    assert_eq!(
        created.to_string(),
        "the wrapped recovery archive key does not match the open Home key"
    );
    assert_eq!(existing.to_string(), created.to_string());
    fs::write(&enc, &saved)?;
    fs::set_permissions(&enc, fs::Permissions::from_mode(0o600))?;
    assert!(load_or_create_recovery_archive_key(dir)? == original);
    assert!(load_existing_recovery_archive_key(dir)? == original);
    HomeKeyVault::lock(dir);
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
    let plain = recovery_archive_key_path(dir)?;
    unlock_home(dir)?;
    assert!(!plain.exists());
    attach_recovery_archive(dir, &mut protection, &kit)?;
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
    use elastos_common::test_process::TestCommand as _;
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
        assert_eq!(error, OBJECT_HELPER_RECOVERY_KEY_REFUSAL);
        assert_eq!(key.metadata()?.permissions().mode() & 0o7777, 0o644);
        return Ok(());
    }
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    plant_legacy_key(dir)?;
    unlock_home(dir)?;
    HomeKeyVault::lock(dir);
    let plain = recovery_archive_key_path(dir)?;
    fs::write(&plain, [7; 32])?;
    fs::set_permissions(plain, fs::Permissions::from_mode(0o644))?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .arg0("object-provider")
        .env("ELASTOS_OBJECT_HELPER", "1")
        .env(FIXTURE, dir)
        .arg("object_helper_refuses_vault_unlock_and_public_raw_key")
        .test_status()?;
    assert!(status.success());
    Ok(())
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn inspect_matches_status_readiness_and_loaders_across_the_custody_matrix() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    assert!(matches!(
        HomeKeyVault::inspect(dir)?,
        HomeKeyState::FreshUninitialized
    ));
    assert!(load_or_create_recovery_archive_key(dir).is_err());
    assert!(load_existing_recovery_archive_key(dir).is_err());

    unlock_home(dir)?;
    assert!(matches!(
        HomeKeyVault::inspect(dir)?,
        HomeKeyState::Unlocked(_)
    ));
    load_or_create_recovery_archive_key(dir)?;
    load_existing_recovery_archive_key(dir)?;
    HomeKeyVault::lock(dir);
    assert!(matches!(
        HomeKeyVault::inspect(dir)?,
        HomeKeyState::LockedWrapped(_)
    ));
    assert!(load_or_create_recovery_archive_key(dir).is_err());
    crate::gateway_cmd::verify_ready_after_prepare(dir)?;
    assert_eq!(
        crate::api::gateway_local_control::home_security_command(
            dir.to_owned(),
            "status".into(),
            zeroize::Zeroizing::new(Vec::new()),
            None,
        ),
        Ok(false)
    );

    let enc = recovery_archive_key_path(dir)?.with_extension("key.enc");
    fs::set_permissions(&enc, fs::Permissions::from_mode(0o644))?;
    assert!(HomeKeyVault::inspect(dir).is_err());
    fs::set_permissions(&enc, fs::Permissions::from_mode(0o1600))?;
    if fs::symlink_metadata(&enc)?.permissions().mode() & 0o7777 == 0o1600 {
        assert!(HomeKeyVault::inspect(dir).is_err());
    }
    fs::set_permissions(&enc, fs::Permissions::from_mode(0o600))?;
    let saved_bytes = fs::read(&enc)?;
    unlock_home(dir)?;
    let other = tempfile::tempdir()?;
    elastos_identity::load_or_create_did(other.path())?;
    unlock_home(other.path())?;
    fs::copy(
        recovery_archive_key_path(other.path())?.with_extension("key.enc"),
        &enc,
    )?;
    fs::set_permissions(&enc, fs::Permissions::from_mode(0o600))?;
    HomeKeyVault::lock(other.path());
    assert!(HomeKeyVault::inspect(dir).is_err());
    fs::write(&enc, &saved_bytes)?;
    fs::set_permissions(&enc, fs::Permissions::from_mode(0o600))?;
    HomeKeyVault::lock(dir);
    let saved = dir.join("saved.enc");
    fs::rename(&enc, &saved)?;
    symlink(&saved, &enc)?;
    assert!(HomeKeyVault::inspect(dir).is_err());
    fs::remove_file(&enc)?;
    fs::rename(&saved, &enc)?;
    fs::set_permissions(&enc, fs::Permissions::from_mode(0o600))?;

    let original = fs::read(&enc)?;
    fs::write(&enc, b"{")?;
    fs::set_permissions(&enc, fs::Permissions::from_mode(0o600))?;
    assert!(HomeKeyVault::inspect(dir).is_err());
    fs::write(&enc, &original)?;
    fs::set_permissions(&enc, fs::Permissions::from_mode(0o600))?;

    HomeKeyVault::lock(dir);
    fs::remove_file(&enc)?;
    plant_legacy_key(dir)?;
    assert!(matches!(
        HomeKeyVault::inspect(dir)?,
        HomeKeyState::NoPassphrase(_)
    ));
    load_existing_recovery_archive_key(dir)?;
    Ok(())
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn repeated_unlock_refuses_a_replaced_envelope_and_keeps_the_cached_key() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    let did = elastos_identity::load_or_create_did(dir)?.1;
    unlock_home(dir)?;
    let original = load_or_create_recovery_archive_key(dir)?;
    let enc = recovery_archive_key_path(dir)?.with_extension("key.enc");
    let salt = Envelope::read(&enc, PURPOSE)?.salt;
    let kek = Zeroizing::new(PHRASE.to_owned()).derive_passphrase_kek(&salt)?;
    let other = Envelope::wrap((PURPOSE, &did), salt, &kek, &Key::new([3; 32]))?;
    write_secret_json_atomic(&enc, &other)?;
    for error in [
        load_or_create_recovery_archive_key(dir).unwrap_err(),
        load_existing_recovery_archive_key(dir).unwrap_err(),
    ] {
        assert_eq!(
            error.to_string(),
            "the wrapped recovery archive key does not match the open Home key"
        );
    }
    let error = HomeKeyVault::unlock_existing(dir, Zeroizing::new(PHRASE.to_owned()), None)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("does not match the open Home key"),
        "{error}"
    );
    assert!(HomeKeyVault::is_unlocked(dir));
    assert!(HomeKeyVault::archive_key(dir)? == original);
    HomeKeyVault::lock(dir);
    Ok(())
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn inspect_agrees_with_status_readiness_loaders_and_object_line() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let principal = "person:local:owner";
    let protection = crate::auth::store_test_principal_root_protection(dir, principal);
    let enc = recovery_archive_key_path(dir)?.with_extension("key.enc");
    let list = serde_json::json!({
        "op": "list",
        "principal_id": principal,
        "uri": protection.localhost_root,
    });

    let status = |dir: &Path| {
        crate::api::gateway_local_control::home_security_command(
            dir.to_owned(),
            "status".into(),
            Zeroizing::new(Vec::new()),
            None,
        )
    };
    let list_reply = |dir: &Path| crate::library::test_object_request(dir, &list);

    HomeKeyVault::lock(dir);
    let saved_start = fs::read(&enc)?;
    fs::remove_file(&enc)?;
    assert!(HomeKeyVault::inspect(dir).is_err());
    assert!(status(dir).is_err());
    assert!(crate::gateway_cmd::verify_ready_after_prepare(dir).is_err());
    assert_archive_loaders_refuse(dir)?;
    let missing = list_reply(dir);
    assert_eq!(missing["status"], "ok", "{missing}");
    fs::write(&enc, &saved_start)?;
    fs::set_permissions(&enc, fs::Permissions::from_mode(0o600))?;

    unlock_home(dir)?;
    assert!(matches!(
        HomeKeyVault::inspect(dir)?,
        HomeKeyState::Unlocked(_)
    ));
    assert_eq!(status(dir), Ok(true));
    crate::gateway_cmd::verify_ready_after_prepare(dir)?;
    load_or_create_recovery_archive_key(dir)?;
    load_existing_recovery_archive_key(dir)?;
    HomeKeyVault::lock(dir);
    assert!(matches!(
        HomeKeyVault::inspect(dir)?,
        HomeKeyState::LockedWrapped(_)
    ));
    assert_eq!(status(dir), Ok(false));
    crate::gateway_cmd::verify_ready_after_prepare(dir)?;
    assert_archive_loaders_refuse(dir)?;
    assert_eq!(list_reply(dir)["status"], "ok");

    fs::set_permissions(&enc, fs::Permissions::from_mode(0o644))?;
    let locked_loader = load_or_create_recovery_archive_key(dir).unwrap_err();
    assert!(
        !locked_loader.is::<HomeLockedError>(),
        "locked loaders must inspect custody, got {locked_loader}"
    );
    assert!(HomeKeyVault::inspect(dir).is_err());
    assert!(status(dir).is_err());
    assert!(crate::gateway_cmd::verify_ready_after_prepare(dir).is_err());
    assert_archive_loaders_refuse(dir)?;
    assert_eq!(list_reply(dir)["status"], "error");
    fs::set_permissions(&enc, fs::Permissions::from_mode(0o600))?;

    let saved = fs::read(&enc)?;
    fs::write(&enc, b"{")?;
    fs::set_permissions(&enc, fs::Permissions::from_mode(0o600))?;
    assert!(HomeKeyVault::inspect(dir).is_err());
    assert!(status(dir).is_err());
    assert!(crate::gateway_cmd::verify_ready_after_prepare(dir).is_err());
    assert_archive_loaders_refuse(dir)?;
    assert_eq!(list_reply(dir)["status"], "error");
    fs::write(&enc, &saved)?;
    fs::set_permissions(&enc, fs::Permissions::from_mode(0o600))?;

    let moved = dir.join("saved.enc");
    fs::rename(&enc, &moved)?;
    symlink(&moved, &enc)?;
    assert!(HomeKeyVault::inspect(dir).is_err());
    assert!(status(dir).is_err());
    assert!(crate::gateway_cmd::verify_ready_after_prepare(dir).is_err());
    assert_archive_loaders_refuse(dir)?;
    assert_eq!(list_reply(dir)["status"], "error");
    fs::remove_file(&enc)?;
    fs::rename(&moved, &enc)?;
    fs::set_permissions(&enc, fs::Permissions::from_mode(0o600))?;

    unlock_home(dir)?;
    let other = tempfile::tempdir()?;
    elastos_identity::load_or_create_did(other.path())?;
    unlock_home(other.path())?;
    fs::copy(
        recovery_archive_key_path(other.path())?.with_extension("key.enc"),
        &enc,
    )?;
    fs::set_permissions(&enc, fs::Permissions::from_mode(0o600))?;
    HomeKeyVault::lock(other.path());
    assert!(HomeKeyVault::inspect(dir).is_err());
    assert!(status(dir).is_err());
    assert!(crate::gateway_cmd::verify_ready_after_prepare(dir).is_err());
    assert!(load_or_create_recovery_archive_key(dir).is_err());
    fs::write(&enc, &saved)?;
    fs::set_permissions(&enc, fs::Permissions::from_mode(0o600))?;
    HomeKeyVault::lock(dir);
    Ok(())
}

#[test]
fn legacy_inspection_matches_migration_without_repairing_permissions() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let plain = recovery_archive_key_path(dir)?;
    ensure_regular_auth_parent(dir, plain.parent().unwrap())?;
    plant_legacy_key(dir)?;
    let alias = dir.join("second name");
    let status = || crate::api::home_lock_gateway::home_lock_status(dir);
    let ready = || crate::auth::reads::configured_principal_roots_ready(dir, |_| Ok(vec![]));
    for mode in [0o600, 0o644] {
        fs::set_permissions(&plain, fs::Permissions::from_mode(mode))?;
        assert!(status()?.legacy_plaintext_keys_present);
        #[cfg(feature = "passphrase-unlock")]
        ready()?;
        fs::hard_link(&plain, &alias)?;
        for refused in [
            status().err(),
            ready().err(),
            HomeKeyVault::inspect(dir).err(),
            open_secret_key(&plain).err(),
        ] {
            let error = refused.expect("a recovery key with two names must be refused");
            assert_eq!(
                error.root_cause().to_string(),
                "the key must be a regular file with one link"
            );
        }
        assert!(!plain.with_extension("key.enc").try_exists()?);
        fs::remove_file(&alias)?;
        assert_eq!(plain.metadata()?.permissions().mode() & 0o7777, mode);
        assert_eq!(fs::read(&plain)?, [7; 32]);
    }
    Ok(())
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn changed_owner_refuses_migration_before_any_key_write() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let original = plant_legacy_key(dir)?;
    let plain = recovery_archive_key_path(dir)?;
    fs::set_permissions(&plain, fs::Permissions::from_mode(0o644))?;
    let checked = std::cell::Cell::new(false);
    let result = crate::home_key_custody::wrap(dir, Zeroizing::new(PHRASE.to_owned()), || {
        Ok(if checked.replace(true) {
            "second"
        } else {
            "first"
        }
        .to_owned())
    });
    assert_eq!(result.unwrap_err().to_string(), "Home owner changed");
    assert_eq!(fs::read(&plain)?, original.as_ref());
    assert_eq!(fs::metadata(&plain)?.permissions().mode() & 0o7777, 0o644);
    assert!(!plain.with_extension("key.enc").try_exists()?);
    assert!(!HomeKeyVault::is_unlocked(dir));
    Ok(())
}

#[test]
fn envelope_accepts_8192_bytes_and_refuses_one_more() -> Result<()> {
    let home = tempfile::tempdir()?;
    let path = home.path().join("recovery-archive.key.enc");
    let kek = Key::new([3; 32]);
    let archive = Key::new([5; 32]);
    let did = "did:example:owner";
    let wrapped = Envelope::wrap((PURPOSE, did), [1; 16], &kek, &archive)?;
    let mut bytes = serde_json::to_vec(&wrapped)?;
    bytes.resize(8192, b' ');
    write_secret_bytes_atomic(&path, &bytes)?;
    assert_eq!(Envelope::read(&path, PURPOSE)?.open(did, &kek)?, archive);
    bytes.push(b' ');
    write_secret_bytes_atomic(&path, &bytes)?;
    let error = Envelope::read(&path, PURPOSE).err().expect("oversized key");
    assert_eq!(error.to_string(), "the wrapped key file is too large");
    Ok(())
}
