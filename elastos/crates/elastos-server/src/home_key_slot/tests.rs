use super::*;
use crate::auth::archive_custody::stop;
use crate::home_key_custody::{HomeKeyVault, HomePassphraseMismatch, StoredKey};
use crate::home_key_store::stand_in::StandIn;
use crate::wallet_key_custody::load_or_create_wallet_storage_key as wallet_key;
use std::os::unix::fs::PermissionsExt;
use zeroize::Zeroizing;

const PHRASE: &str = "test Home passphrase";
const NEXT: &str = "another Home passphrase";

fn phrase(text: &str) -> Zeroizing<String> {
    Zeroizing::new(text.to_owned())
}

/// A Home with a passphrase and a wallet key, open, on a computer with a store.
fn home() -> Result<(tempfile::TempDir, PathBuf, StandIn)> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path().canonicalize()?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    elastos_identity::load_or_create_did(&dir)?;
    HomeKeyVault::unlock_with_kek(&dir, phrase(PHRASE))?;
    wallet_key(&dir)?;
    let store = StandIn::default();
    store.belongs_to(&dir);
    Ok((temp, dir, store))
}

fn turned_on() -> Result<(tempfile::TempDir, PathBuf, StandIn)> {
    let (temp, dir, store) = home()?;
    turn_on(&dir, &typed(&dir, phrase(PHRASE))?)?;
    Ok((temp, dir, store))
}

fn problem(result: Result<Key>) -> Problem {
    let error = result.expect_err("the store opened Home");
    *error.downcast_ref::<Problem>().unwrap_or_else(|| {
        panic!("not a problem of the store: {error:#}");
    })
}

/// Both keys, after Home was closed and opened again with `opener`.
fn reopened(dir: &Path, opener: impl HomeKekBackend) -> Result<(Key, Key)> {
    HomeKeyVault::lock(dir);
    HomeKeyVault::unlock_existing(dir, opener, None)?;
    Ok((HomeKeyVault::archive_key(dir)?, wallet_key(dir)?))
}

fn copy(from: &Path, to: &Path) {
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            std::fs::create_dir(&target).unwrap();
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// The same files in another folder, as a moved or restored Home has them.
fn moved(dir: &Path) -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let to = temp.path().canonicalize().unwrap();
    std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o700)).unwrap();
    copy(dir, &to);
    (temp, to)
}

#[test]
fn the_store_opens_the_same_home_as_the_passphrase() -> Result<()> {
    let (_temp, dir, store) = home()?;
    let keys = reopened(&dir, phrase(PHRASE))?;
    let off = State {
        on: false,
        offered: true,
        problem: None,
    };
    assert_eq!(state(&dir), off);
    assert_eq!(problem(open(&dir)), Problem::Off);
    assert_eq!(store.questions(), 0, "the store was asked for nothing");

    turn_on(&dir, &typed(&dir, phrase(PHRASE))?)?;
    assert_eq!(state(&dir), State { on: true, ..off });
    assert_eq!(store.items().len(), 1);
    assert!(reopened(&dir, StoredKey(open(&dir)?))? == keys);
    assert!(reopened(&dir, phrase(PHRASE))? == keys);

    // Neither of the two keys is on the disk, in any usual form.
    let path = paths(&dir)?.0;
    assert_eq!(path.metadata()?.permissions().mode() & 0o7777, 0o600);
    let text = std::fs::read(&path)?;
    let shown = |bytes: &[u8]| text.windows(bytes.len()).any(|part| part == bytes);
    for key in [&store.keys()[0], &open(&dir)?] {
        use base64::Engine;
        let list = serde_json::to_string(&key[..])?;
        assert!(!shown(&key[..]));
        assert!(!shown(hex::encode(&key[..]).as_bytes()));
        assert!(!shown(list.trim_matches(&['[', ']'][..]).as_bytes()));
        for engine in [
            base64::engine::general_purpose::STANDARD_NO_PAD,
            base64::engine::general_purpose::URL_SAFE_NO_PAD,
        ] {
            assert!(!shown(engine.encode(&key[..]).as_bytes()));
        }
    }
    // Choosing again makes a new key and leaves no old one behind.
    let first = store.items();
    turn_on(&dir, &typed(&dir, phrase(PHRASE))?)?;
    assert_eq!(store.items().len(), 1);
    assert_ne!(store.items(), first);
    assert!(reopened(&dir, StoredKey(open(&dir)?))? == keys);
    HomeKeyVault::lock(&dir);
    Ok(())
}

/// Whatever the store does, the passphrase opens Home, and nothing about the
/// choice is lost while the store is away.
#[test]
fn a_store_that_does_not_help_never_keeps_the_owner_out() -> Result<()> {
    let (_temp, dir, store) = turned_on()?;
    let keys = reopened(&dir, phrase(PHRASE))?;
    for trouble in [
        Trouble::Locked,
        Trouble::Absent,
        Trouble::Silent,
        Trouble::Gone,
    ] {
        store.trouble(Some(trouble));
        let told = Problem::Store(trouble);
        assert_eq!(problem(open(&dir)), told);
        assert!(state(&dir).on);
        assert_eq!(state(&dir).problem, Some(told));
        assert!(reopened(&dir, phrase(PHRASE))? == keys);
        renew(&dir, &HomeKeyVault::passphrase_kek(&dir)?);
        // The owner still reads why, until the store opens Home again.
        assert_eq!(state(&dir).problem, Some(told));
        store.trouble(None);
        assert!(reopened(&dir, StoredKey(open(&dir)?))? == keys);
        assert_eq!(state(&dir).problem, None);
    }
    assert_eq!(store.items().len(), 1);
    HomeKeyVault::lock(&dir);
    Ok(())
}

#[test]
fn after_an_update_one_passphrase_makes_the_store_work_again() -> Result<()> {
    let (_temp, dir, store) = turned_on()?;
    let keys = reopened(&dir, phrase(PHRASE))?;
    let before = store.items();
    store.program_was_updated();
    assert_eq!(problem(open(&dir)), Problem::Store(Trouble::Refused));
    assert!(reopened(&dir, phrase(PHRASE))? == keys);
    renew(&dir, &HomeKeyVault::passphrase_kek(&dir)?);
    assert_eq!(state(&dir).problem, None);
    assert!(reopened(&dir, StoredKey(open(&dir)?))? == keys);
    // The entry of the older program is gone, not one more for each update.
    assert_eq!(store.items().len(), 1);
    assert_ne!(store.items(), before);
    // A key that the store garbled is replaced in the same way.
    store.garble(true);
    assert_eq!(problem(open(&dir)), Problem::Unfit);
    store.garble(false);
    renew(&dir, &HomeKeyVault::passphrase_kek(&dir)?);
    assert!(reopened(&dir, StoredKey(open(&dir)?))? == keys);
    assert_eq!(store.items().len(), 1);
    HomeKeyVault::lock(&dir);
    Ok(())
}

/// Another computer has another store. The passphrase opens Home there, and the
/// owner chooses again. The computer it came from is not touched.
#[test]
fn a_moved_home_opens_with_its_passphrase_and_waits_for_a_new_choice() -> Result<()> {
    let (_temp, dir, old_store) = turned_on()?;
    let keys = reopened(&dir, phrase(PHRASE))?;
    let (_there, to) = moved(&dir);
    let new_store = StandIn::default();
    new_store.belongs_to(&to);
    assert_eq!(problem(open(&to)), Problem::Store(Trouble::Gone));
    assert!(reopened(&to, phrase(PHRASE))? == keys);
    renew(&to, &HomeKeyVault::passphrase_kek(&to)?);
    assert!(new_store.items().is_empty(), "nobody chose the store here");
    assert_eq!(
        state(&to).problem,
        Some(Problem::Store(Trouble::Gone)),
        "the owner reads what to do"
    );
    turn_on(&to, &typed(&to, phrase(PHRASE))?)?;
    assert!(reopened(&to, StoredKey(open(&to)?))? == keys);
    assert_eq!(old_store.items().len(), 1);
    assert!(reopened(&dir, StoredKey(open(&dir)?))? == keys);

    // The same with a computer whose store is of another kind.
    let Found::On(mut slot) = find(&to) else {
        panic!("it was on");
    };
    slot.store = "some-other-store".into();
    write_secret_json_atomic(&paths(&to)?.0, &slot)?;
    let asked = new_store.questions();
    assert_eq!(problem(open(&to)), Problem::Store(Trouble::Gone));
    renew(&to, &HomeKeyVault::passphrase_kek(&to)?);
    assert!(!turn_off(&to)?);
    assert_eq!(new_store.questions(), asked, "it is not this store's key");
    assert!(reopened(&to, phrase(PHRASE))? == keys);

    // A copy on the same computer works from the same key.
    let (_beside, twin) = moved(&dir);
    old_store.belongs_to(&twin);
    assert!(reopened(&twin, StoredKey(open(&twin)?))? == keys);
    for dir in [&dir, &to, &twin] {
        HomeKeyVault::lock(dir);
    }
    Ok(())
}

#[test]
fn a_new_passphrase_opens_the_same_keys_and_the_old_one_nothing() -> Result<()> {
    let (_temp, dir, _store) = turned_on()?;
    let keys = reopened(&dir, phrase(PHRASE))?;
    let old = open(&dir)?;
    let wrong = Some(phrase("not the passphrase"));
    let refused = HomeKeyVault::change_passphrase(&dir, wrong, phrase(NEXT), &|| Ok(()));
    assert!(refused.is_err_and(|error| error.is::<HomePassphraseMismatch>()));
    let nobody = || Err(anyhow!("the owner left"));
    let refused =
        HomeKeyVault::change_passphrase(&dir, Some(phrase(PHRASE)), phrase(NEXT), &nobody);
    assert_eq!(refused.unwrap_err().to_string(), "the owner left");
    assert!(reopened(&dir, phrase(PHRASE))? == keys);

    let new =
        HomeKeyVault::change_passphrase(&dir, Some(phrase(PHRASE)), phrase(NEXT), &|| Ok(()))?;
    // Home stays open and works with the same keys.
    assert!(HomeKeyVault::archive_key(&dir)? == keys.0);
    assert!(crate::auth::archive_custody::load_existing_recovery_archive_key(&dir)? == keys.0);
    assert!(wallet_key(&dir)? == keys.1);
    // Until the store has the new key, it says so and opens nothing.
    assert_eq!(state(&dir).problem, Some(Problem::Stale));
    assert_eq!(problem(open(&dir)), Problem::Stale);
    renew(&dir, &new);
    assert_eq!(state(&dir).problem, None);
    assert!(open(&dir)? != old);
    assert!(reopened(&dir, StoredKey(open(&dir)?))? == keys);
    assert!(reopened(&dir, phrase(NEXT))? == keys);
    HomeKeyVault::lock(&dir);
    for opener in [
        HomeKeyVault::unlock_existing(&dir, phrase(PHRASE), None),
        HomeKeyVault::unlock_existing(&dir, StoredKey(old), None),
    ] {
        assert!(opener.is_err_and(|error| error.is::<HomePassphraseMismatch>()));
    }
    // A forgotten passphrase: whoever asks has checked the owner, and Home is
    // open. A closed Home changes nothing for anybody.
    let nothing = None::<Zeroizing<String>>;
    assert!(HomeKeyVault::change_passphrase(&dir, nothing, phrase(PHRASE), &|| Ok(())).is_err());
    HomeKeyVault::unlock_existing(&dir, StoredKey(open(&dir)?), None)?;
    let nothing = None::<Zeroizing<String>>;
    HomeKeyVault::change_passphrase(&dir, nothing, phrase(PHRASE), &|| Ok(()))?;
    assert!(reopened(&dir, phrase(PHRASE))? == keys);
    HomeKeyVault::lock(&dir);
    Ok(())
}

/// The passphrase changed while the store was away. The next passphrase that
/// opens Home brings the store up to date.
#[test]
fn a_store_that_missed_the_new_passphrase_gets_it_later() -> Result<()> {
    let (_temp, dir, store) = turned_on()?;
    let keys = reopened(&dir, phrase(PHRASE))?;
    store.trouble(Some(Trouble::Locked));
    let new =
        HomeKeyVault::change_passphrase(&dir, Some(phrase(PHRASE)), phrase(NEXT), &|| Ok(()))?;
    renew(&dir, &new);
    assert_eq!(state(&dir).problem, Some(Problem::Store(Trouble::Locked)));
    store.trouble(None);
    assert_eq!(problem(open(&dir)), Problem::Stale);
    assert!(reopened(&dir, phrase(NEXT))? == keys);
    renew(&dir, &HomeKeyVault::passphrase_kek(&dir)?);
    assert!(reopened(&dir, StoredKey(open(&dir)?))? == keys);
    assert_eq!(store.items().len(), 1);
    HomeKeyVault::lock(&dir);
    Ok(())
}

/// A power cut at any write. The disk then opens with one of the two
/// passphrases, and always as a whole.
#[test]
fn a_stop_at_any_write_of_a_new_passphrase_leaves_one_that_opens_everything() -> Result<()> {
    for (step, opens, refuses) in [
        ("change recorded", PHRASE, NEXT),
        ("archive rewrapped", NEXT, PHRASE),
        ("wallet rewrapped", NEXT, PHRASE),
        ("", NEXT, PHRASE),
    ] {
        let (_temp, dir, store) = turned_on()?;
        let keys = reopened(&dir, phrase(PHRASE))?;
        let from = dir.clone();
        let ended = std::thread::spawn(move || {
            stop::at(step);
            HomeKeyVault::change_passphrase(&from, Some(phrase(PHRASE)), phrase(NEXT), &|| Ok(()))
        })
        .join();
        assert_eq!(ended.is_err(), !step.is_empty(), "{step}");
        // The next start reads the disk as it is.
        let (_next, after) = moved(&dir);
        store.belongs_to(&after);
        let record = paths(&after)?
            .0
            .with_file_name("home-passphrase-change.enc");
        assert_eq!(record.exists(), !step.is_empty(), "{step}");
        assert!(
            HomeKeyVault::unlock_existing(&after, phrase(refuses), None).is_err(),
            "{step}"
        );
        assert!(reopened(&after, phrase(opens))? == keys, "{step}");
        assert!(!record.exists(), "{step}");
        // And once more, now that nothing is left to finish.
        assert!(reopened(&after, phrase(opens))? == keys, "{step}");
        renew(&after, &HomeKeyVault::passphrase_kek(&after)?);
        assert!(reopened(&after, StoredKey(open(&after)?))? == keys);
        HomeKeyVault::lock(&after);
    }
    Ok(())
}

fn fail_at(path: &Path) {
    crate::auth_state_files::AUTH_STATE_WRITE_HOOKS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .insert(
            path.to_owned(),
            Box::new(|_| Err(anyhow!("the disk failed"))),
        );
}

#[test]
fn a_failed_write_changes_nothing() -> Result<()> {
    let (_temp, dir, store) = turned_on()?;
    let keys = reopened(&dir, phrase(PHRASE))?;
    let (slot, archive) = paths(&dir)?;
    let record = slot.with_file_name("home-passphrase-change.enc");
    for path in [&record, &archive] {
        fail_at(path);
        let failed =
            HomeKeyVault::change_passphrase(&dir, Some(phrase(PHRASE)), phrase(NEXT), &|| Ok(()));
        assert_eq!(failed.unwrap_err().to_string(), "the disk failed");
        assert!(!record.exists());
        // The open Home did not notice, and the old passphrase opens it.
        assert!(HomeKeyVault::archive_key(&dir)? == keys.0);
        assert!(reopened(&dir, phrase(PHRASE))? == keys);
        assert!(reopened(&dir, StoredKey(open(&dir)?))? == keys);
    }
    // Choosing the store again fails, so the earlier choice goes on.
    let before = store.items();
    fail_at(&slot);
    let failed = turn_on(&dir, &typed(&dir, phrase(PHRASE))?);
    assert_eq!(failed.unwrap_err().to_string(), "the disk failed");
    assert_eq!(store.items(), before);
    assert!(reopened(&dir, StoredKey(open(&dir)?))? == keys);
    // The first choice fails, so there is none.
    turn_off(&dir)?;
    fail_at(&slot);
    assert!(turn_on(&dir, &typed(&dir, phrase(PHRASE))?).is_err());
    assert!(!slot.exists() && store.items().is_empty());
    assert!(!state(&dir).on);
    HomeKeyVault::lock(&dir);
    Ok(())
}

#[test]
fn turned_off_means_only_the_passphrase() -> Result<()> {
    let (_temp, dir, store) = turned_on()?;
    let keys = reopened(&dir, phrase(PHRASE))?;
    let (_kept, backup) = moved(&dir);
    store.belongs_to(&backup);
    assert!(!turn_off(&dir)?);
    assert!(store.items().is_empty());
    assert!(!paths(&dir)?.0.exists());
    assert_eq!(problem(open(&dir)), Problem::Off);
    assert!(!turn_off(&dir)?, "twice is no error");
    assert!(reopened(&dir, phrase(PHRASE))? == keys);
    // An older copy of the folder has the file. The store no longer has its key.
    assert_eq!(problem(open(&backup)), Problem::Store(Trouble::Gone));
    assert!(reopened(&backup, phrase(PHRASE))? == keys);

    // A store that is locked now keeps its entry, and that opens nothing.
    turn_on(&dir, &typed(&dir, phrase(PHRASE))?)?;
    store.trouble(Some(Trouble::Locked));
    let (_gone, deleted) = moved(&dir);
    store.belongs_to(&deleted);
    assert_eq!(forget(&deleted).unwrap_err().to_string(), LEFT_BEHIND);
    assert!(turn_off(&dir)?);
    store.trouble(None);
    assert_eq!(store.items().len(), 1);
    assert_eq!(problem(open(&dir)), Problem::Off);
    HomeKeyVault::lock(&dir);
    HomeKeyVault::lock(&backup);
    Ok(())
}

#[test]
fn a_changed_or_foreign_file_opens_nothing() -> Result<()> {
    let (_temp, dir, store) = turned_on()?;
    let path = paths(&dir)?.0;
    let good = std::fs::read(&path)?;
    let put = |bytes: &[u8]| crate::auth_state_files::write_secret_bytes_atomic(&path, bytes);
    let value: serde_json::Value = serde_json::from_slice(&good)?;
    for (field, other, expected) in [
        ("schema", serde_json::json!("other"), Problem::Unreadable),
        (
            "store",
            serde_json::json!("x"),
            Problem::Store(Trouble::Gone),
        ),
        ("item", serde_json::json!("../x"), Problem::Unreadable),
        (
            "item",
            serde_json::json!("0".repeat(32)),
            Problem::Store(Trouble::Gone),
        ),
        ("salt", serde_json::json!(vec![7u8; 16]), Problem::Stale),
        ("nonce", serde_json::json!(vec![7u8; 12]), Problem::Unfit),
        (
            "ciphertext",
            serde_json::json!("A".repeat(64)),
            Problem::Unfit,
        ),
        ("ciphertext", serde_json::json!("A"), Problem::Unreadable),
        ("more", serde_json::json!(1), Problem::Unreadable),
    ] {
        let mut changed = value.clone();
        changed[field] = other;
        put(&serde_json::to_vec(&changed)?)?;
        assert_eq!(problem(open(&dir)), expected, "{field}");
        assert!(state(&dir).on);
    }
    for bad in [&b""[..], b"{", &[b' '; 5000]] {
        put(bad)?;
        assert_eq!(problem(open(&dir)), Problem::Unreadable);
    }
    put(&good)?;
    open(&dir)?;
    // Others could read or replace a file like this, so it does not count.
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))?;
    assert_eq!(problem(open(&dir)), Problem::Unreadable);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    let aside = dir.join("aside");
    std::fs::rename(&path, &aside)?;
    std::os::unix::fs::symlink(&aside, &path)?;
    assert_eq!(problem(open(&dir)), Problem::Unreadable);
    // Turning it off removes the link and nothing behind it.
    assert!(!turn_off(&dir)?);
    assert!(std::fs::symlink_metadata(&path).is_err() && aside.exists());

    // The file of another Home on the same computer opens only that one.
    let (_other, other, _) = turned_on()?;
    store.belongs_to(&other);
    turn_on(&other, &typed(&other, phrase(PHRASE))?)?;
    put(&std::fs::read(paths(&other)?.0)?)?;
    assert!(matches!(
        problem(open(&dir)),
        Problem::Stale | Problem::Unfit
    ));
    HomeKeyVault::lock(&dir);
    HomeKeyVault::lock(&other);
    Ok(())
}

#[test]
fn a_key_that_does_not_open_home_is_never_kept() -> Result<()> {
    let (_temp, dir, store) = home()?;
    assert!(typed(&dir, phrase("not the passphrase"))
        .is_err_and(|error| error.is::<HomePassphraseMismatch>()));
    assert!(turn_on(&dir, &Key::new([3; 32])).is_err());
    assert_eq!(store.questions(), 0);
    assert!(!paths(&dir)?.0.exists());
    // Renewing is for a store that the owner chose.
    renew(&dir, &HomeKeyVault::passphrase_kek(&dir)?);
    assert_eq!(store.questions(), 0);
    HomeKeyVault::lock(&dir);
    Ok(())
}

/// A readable key from before the passphrase waits for its own move first.
#[test]
fn a_new_passphrase_waits_for_keys_that_have_not_moved() -> Result<()> {
    let (_temp, dir, _store) = home()?;
    let keys = reopened(&dir, phrase(PHRASE))?;
    let archive = paths(&dir)?.1;
    let change = || {
        HomeKeyVault::change_passphrase(&dir, Some(phrase(PHRASE)), phrase(NEXT), &|| Ok(()))
            .unwrap_err()
            .to_string()
    };
    let before = std::fs::read(&archive)?;
    let wallet = dir.join("ElastOS/SystemServices/Wallet/wallet-key.hex");
    std::fs::write(&wallet, hex::encode(&keys.1[..]))?;
    std::fs::set_permissions(&wallet, std::fs::Permissions::from_mode(0o600))?;
    assert_eq!(change(), crate::wallet_key_custody::WALLET_WAITS);
    std::fs::remove_file(&wallet)?;
    // The wallet's own file fits another passphrase. Changing Home's would
    // leave it further behind.
    let wrapped = wallet.with_file_name("wallet-key.enc");
    let good = std::fs::read(&wrapped)?;
    let mut bad: serde_json::Value = serde_json::from_slice(&good)?;
    bad["nonce"] = serde_json::json!(vec![1u8; 12]);
    std::fs::write(&wrapped, serde_json::to_vec(&bad)?)?;
    assert_eq!(change(), crate::wallet_key_custody::WALLET_UNREAD);
    std::fs::write(&wrapped, good)?;
    assert!(std::fs::read(&archive)? == before);
    assert!(reopened(&dir, phrase(PHRASE))? == keys);
    HomeKeyVault::lock(&dir);
    Ok(())
}

/// Home's own file changed and the wallet's could not be written. The wallet
/// goes on, the next change waits for it, and nothing is lost in between.
#[test]
fn a_wallet_file_that_lags_behind_catches_up() -> Result<()> {
    let (_temp, dir, _store) = home()?;
    let keys = reopened(&dir, phrase(PHRASE))?;
    let wallet = dir.join("ElastOS/SystemServices/Wallet/wallet-key.enc");
    let record = paths(&dir)?.0.with_file_name("home-passphrase-change.enc");
    fail_at(&wallet);
    HomeKeyVault::change_passphrase(&dir, Some(phrase(PHRASE)), phrase(NEXT), &|| Ok(()))?;
    assert!(record.exists());
    HomeKeyVault::change_passphrase(&dir, Some(phrase(NEXT)), phrase(PHRASE), &|| Ok(()))?;
    assert!(!record.exists());
    assert!(reopened(&dir, phrase(PHRASE))? == keys);
    fail_at(&wallet);
    HomeKeyVault::change_passphrase(&dir, Some(phrase(PHRASE)), phrase(NEXT), &|| Ok(()))?;
    assert!(record.exists());
    assert!(reopened(&dir, phrase(NEXT))? == keys);
    assert!(!record.exists());
    HomeKeyVault::lock(&dir);
    Ok(())
}
