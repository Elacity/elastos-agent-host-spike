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
    assert_eq!(err.to_string(), "cannot open the wrapped Home key");
    assert!(!err.to_string().contains("passphrase"));
    let keychain = Envelope::wrap_named(
        "macos-keychain",
        (PURPOSE, "did:example:home"),
        [5; 16],
        &kek,
        &key,
    )?;
    let keychain_err = keychain
        .open("did:example:home", &Key::new([1; 32]))
        .unwrap_err();
    assert_eq!(keychain_err.to_string(), "cannot open the wrapped Home key");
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

#[cfg(feature = "passphrase-unlock")]
#[test]
fn leftover_pending_envelope_promotes_on_unlock() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    let did = elastos_identity::load_or_create_did(dir)?.1;
    let phrase = Zeroizing::new("twelve chars".to_owned());
    let salt = [5; 16];
    let kek = phrase.clone().derive_passphrase_kek(&salt)?;
    let archive = Key::new([7; 32]);
    let envelope = Envelope::wrap_named("passphrase", (PURPOSE, &did), salt, &kek, &archive)?;
    let plain = recovery_archive_key_path(dir)?;
    fs::create_dir_all(plain.parent().unwrap())?;
    let enc = plain.with_extension("key.enc");
    let pending = pending_envelope_path(&enc);
    write_secret_json_atomic(&pending, &envelope)?;
    HomeKeyVault::unlock_with_kek(dir, phrase)?;
    assert!(HomeKeyVault::archive_key(dir)? == archive);
    assert!(enc.exists() && !pending.exists());
    HomeKeyVault::lock(dir);
    Ok(())
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn leftover_partial_envelope_temp_does_not_block_unlock() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let plain = recovery_archive_key_path(dir)?;
    fs::create_dir_all(plain.parent().unwrap())?;
    let enc = plain.with_extension("key.enc");
    let pending = pending_envelope_path(&enc);
    let partial = enc.with_file_name(".recovery-archive.key.enc.1.2.tmp");
    // The pending name is published atomically. Its unfinished write uses
    // the writer's own temporary name, with a second leading dot.
    let partial_pending = enc.with_file_name("..recovery-archive.key.enc.pending.1.2.tmp");
    fs::write(&partial_pending, b"{")?;
    fs::write(&partial, b"{")?;
    unlock_home(dir)?;
    assert!(HomeKeyVault::is_unlocked(dir));
    assert!(enc.exists() && !pending.exists() && !partial.exists() && !partial_pending.exists());
    HomeKeyVault::lock(dir);
    Ok(())
}

fn pending_keychain_home() -> Result<(tempfile::TempDir, PathBuf)> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    let did = elastos_identity::load_or_create_did(dir)?.1;
    let plain = recovery_archive_key_path(dir)?;
    fs::create_dir_all(plain.parent().unwrap())?;
    let pending = pending_envelope_path(&plain.with_extension("key.enc"));
    let envelope = Envelope::wrap_named(
        "macos-keychain",
        (PURPOSE, &did),
        [5; 16],
        &Key::new([9; 32]),
        &Key::new([7; 32]),
    )?;
    write_secret_json_atomic(&pending, &envelope)?;
    Ok((home, pending))
}

#[test]
fn pending_archive_blocks_plaintext_creation() -> Result<()> {
    let (home, pending) = pending_keychain_home()?;
    let dir = home.path();
    let read = load_or_create_recovery_archive_key(dir);
    assert!(read.is_err_and(|error| error.is::<HomeLockedError>()));
    assert!(pending.exists() && !recovery_archive_key_path(dir)?.exists());
    Ok(())
}

#[test]
fn pending_archive_refuses_backend_change() -> Result<()> {
    let (home, pending) = pending_keychain_home()?;
    let dir = home.path();
    let before = fs::read(&pending)?;
    let result = unlock_home(dir);
    HomeKeyVault::lock(dir);
    assert_eq!(
        result.unwrap_err().to_string(),
        "Home key backend does not match the envelope"
    );
    assert_eq!(fs::read(pending)?, before);
    assert!(!recovery_archive_key_path(dir)?
        .with_extension("key.enc")
        .exists());
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SealPoint {
    Pending,
    Stored,
    Renamed,
}

thread_local! {
    static INTERRUPT: std::cell::Cell<Option<SealPoint>> = const { std::cell::Cell::new(None) };
    static ITEM: std::cell::RefCell<Option<Key>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn interrupt_next_seal(point: SealPoint) {
    INTERRUPT.set(Some(point));
}

pub(super) fn interrupt_if_requested(point: SealPoint) -> Result<()> {
    if INTERRUPT.get() == Some(point) {
        INTERRUPT.set(None);
        anyhow::bail!(match point {
            SealPoint::Pending => "interrupted after pending envelope write",
            SealPoint::Stored => "interrupted after keychain store",
            SealPoint::Renamed => "interrupted after envelope rename",
        });
    }
    Ok(())
}

// Only the store is simulated. These tests exercise the real directory lock,
// atomic writes, envelope authentication, vault publication and restart.
struct StoredKey;
impl HomeKekBackend for StoredKey {
    fn kek_backend_name(&self) -> &'static str {
        "macos-keychain"
    }
    fn derive_passphrase_kek(self, _: &[u8; 16]) -> Result<Key> {
        panic!("unexpected KDF")
    }
    fn home_kek(self, _: &str, _: &[u8; 16], creating: bool) -> Result<Key> {
        if creating {
            assert!(ITEM.with_borrow(Option::is_none));
            Ok(Key::new([9; 32]))
        } else {
            ITEM.with_borrow(Clone::clone).context("missing test item")
        }
    }
    fn stored_kek(&self, _: &str) -> Result<Option<Key>> {
        Ok(ITEM.with_borrow(Clone::clone))
    }
    fn commit_kek(_: &str, key: &Key) -> Result<()> {
        ITEM.with_borrow_mut(|item| {
            assert!(item.get_or_insert_with(|| key.clone()) == key);
        });
        Ok(())
    }
}

#[test]
fn unlock_uses_the_supplied_keychain_backend() -> Result<()> {
    let (home, pending) = pending_keychain_home()?;
    let dir = home.path();
    fs::rename(
        pending,
        recovery_archive_key_path(dir)?.with_extension("key.enc"),
    )?;
    ITEM.replace(Some(Key::new([9; 32])));
    HomeKeyVault::unlock_with_kek(dir, StoredKey)?;
    assert!(HomeKeyVault::archive_key(dir)? == Key::new([7; 32]));
    HomeKeyVault::lock(dir);
    ITEM.take();
    Ok(())
}

fn check_interrupted_seal(point: SealPoint) -> Result<()> {
    for migrated in [true, false] {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let did = elastos_identity::load_or_create_did(dir)?.1;
        let plain = recovery_archive_key_path(dir)?;
        let enc = plain.with_extension("key.enc");
        let pending = pending_envelope_path(&enc);
        let original = migrated
            .then(|| load_or_create_recovery_archive_key(dir))
            .transpose()?;
        interrupt_next_seal(point);
        let error = HomeKeyVault::unlock_with_kek(dir, StoredKey).unwrap_err();
        assert!(error.to_string().starts_with("interrupted after"));
        assert!(!HomeKeyVault::is_unlocked(dir));
        assert_eq!(pending.exists(), point != SealPoint::Renamed);
        assert_eq!(enc.exists(), point == SealPoint::Renamed);
        let item = ITEM.with_borrow(Clone::clone);
        assert_eq!(item.is_some(), point != SealPoint::Pending);
        let file = if enc.exists() { &enc } else { &pending };
        let staged = fs::read(file)?;
        assert!(load_or_create_recovery_archive_key(dir).is_err_and(|e| e.is::<HomeLockedError>()));
        assert_eq!(plain.exists(), migrated);
        HomeKeyVault::unlock_with_kek(dir, StoredKey)?;
        assert!(!pending.exists() && enc.exists());
        let key = HomeKeyVault::archive_key(dir)?;
        if let Some(kek) = item {
            assert!(staged == fs::read(&enc)?);
            assert!(Envelope::read(&enc, PURPOSE)?.open(&did, &kek)? == key);
        }
        if let Some(original) = original {
            assert!(original == key);
        }
        HomeKeyVault::lock(dir);
        HomeKeyVault::unlock_with_kek(dir, StoredKey)?;
        assert!(HomeKeyVault::archive_key(dir)? == key);
        HomeKeyVault::lock(dir);
        ITEM.take();
    }
    Ok(())
}

#[test]
fn restart_before_item_insert() -> Result<()> {
    check_interrupted_seal(SealPoint::Pending)
}
#[test]
fn restart_after_item_insert_before_rename() -> Result<()> {
    check_interrupted_seal(SealPoint::Stored)
}
#[test]
fn restart_after_rename_before_publication() -> Result<()> {
    check_interrupted_seal(SealPoint::Renamed)
}

#[test]
fn first_seal_reuses_orphan_without_replacing_it() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let original = load_or_create_recovery_archive_key(dir)?;
    ITEM.replace(Some(Key::new([4; 32])));
    HomeKeyVault::unlock_with_kek(dir, StoredKey)?;
    assert!(HomeKeyVault::archive_key(dir)? == original);
    HomeKeyVault::lock(dir);
    assert!(ITEM.take() == Some(Key::new([4; 32])));
    Ok(())
}

#[test]
fn pending_authentication_error_preserves_both_files() -> Result<()> {
    let (home, pending) = pending_keychain_home()?;
    let dir = home.path();
    let plain = recovery_archive_key_path(dir)?;
    write_secret_bytes_atomic(&plain, &[8; 32])?;
    let before = fs::read(&pending)?;
    for id in [4, 9] {
        ITEM.replace(Some(Key::new([id; 32])));
        assert!(HomeKeyVault::unlock_with_kek(dir, StoredKey).is_err());
        assert!(!HomeKeyVault::is_unlocked(dir) && !plain.with_extension("key.enc").exists());
        assert!(fs::read(&pending)? == before && fs::read(&plain)? == [8; 32]);
    }
    ITEM.take();
    Ok(())
}

fn protected_home_with_encrypted_object(dir: &Path) -> Result<()> {
    elastos_identity::load_or_create_did(dir)?;
    let id = "person:local:pending-startup";
    let root = store_test_principal_root_protection(dir, id).localhost_root;
    let uri = format!("{root}/Documents/secret.md");
    let path = rooted_localhost_fs_path(dir, &uri).unwrap();
    write_principal_root_object(dir, id, &root, &uri, &path, b"protected")?;
    Ok(())
}

fn check_interrupted_seal_starts_protected_home(point: SealPoint) -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    protected_home_with_encrypted_object(dir)?;
    interrupt_next_seal(point);
    let error = HomeKeyVault::unlock_with_kek(dir, StoredKey).unwrap_err();
    assert!(error.to_string().starts_with("interrupted after"));
    let enc = recovery_archive_key_path(dir)?.with_extension("key.enc");
    let pending = pending_envelope_path(&enc);
    assert!(pending.exists() && !enc.exists());
    assert!(!HomeKeyVault::is_unlocked(dir));
    assert!(crate::auth::reads::archive_key_state(dir)?.locked);
    crate::gateway_cmd::verify_ready_after_prepare(dir)?;
    assert!(pending.exists() && !enc.exists() && !HomeKeyVault::is_unlocked(dir));
    ITEM.take();
    Ok(())
}

#[test]
fn pending_seal_lets_protected_home_start_locked() -> Result<()> {
    check_interrupted_seal_starts_protected_home(SealPoint::Pending)
}

#[test]
fn stored_seal_lets_protected_home_start_locked() -> Result<()> {
    check_interrupted_seal_starts_protected_home(SealPoint::Stored)
}

#[test]
fn pending_envelope_symlink_refuses_protected_home_startup() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    protected_home_with_encrypted_object(dir)?;
    interrupt_next_seal(SealPoint::Pending);
    assert!(HomeKeyVault::unlock_with_kek(dir, StoredKey).is_err());
    let pending = pending_envelope_path(&recovery_archive_key_path(dir)?.with_extension("key.enc"));
    let target = dir.join("pending-envelope");
    fs::rename(&pending, &target)?;
    symlink(&target, &pending)?;
    let error = crate::gateway_cmd::verify_ready_after_prepare(dir).unwrap_err();
    assert!(
        format!("{error:#}").contains("wrapped recovery key must be a regular non-symlink file"),
        "{error:#}"
    );
    ITEM.take();
    Ok(())
}
