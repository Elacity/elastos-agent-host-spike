//! Another passphrase for a Home: the route that its page uses, and the two
//! wrapped files after a stop or a failed write at every step.
use super::{
    gateway_router, passkey_authority, passkey_authority_with_name_role_credential,
    test_browser_request, test_state, TestPasskeyAuthority,
};
use crate::api::home_key_store_gateway::CHANGE as YES;
use crate::auth::archive_custody::{load_existing_recovery_archive_key, stop, CHANGE_UNSURE};
use crate::auth_state_files::{write_secret_bytes_atomic, AUTH_STATE_WRITE_HOOKS};
use crate::home_key_custody::{
    HomeKekBackend, HomePassphraseMismatch, Key, WrappedHomeKeyEnvelopeV1 as Envelope,
};
use crate::wallet_key_custody::load_or_create_wallet_storage_key as wallet_key;
use crate::wallet_key_custody::{WALLET_UNREAD, WALLET_WAITS};
use crate::HomeKeyVault;
use axum::body::Body;
use axum::http::StatusCode;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use tower::ServiceExt;
use zeroize::Zeroizing;

const OLD: &str = "test Home passphrase";
const NEW: &str = "another Home passphrase";
const CHANGE: &str = "/api/auth/home/change-passphrase";
const UNLOCK: &str = "/api/auth/home/unlock";
const ARCHIVE: &str = "ElastOS/System/Auth/recovery-archive.key.enc";
const WALLET: &str = "ElastOS/SystemServices/Wallet/wallet-key.enc";
/// Both files for the next passphrase, while a change is not finished.
const RECORD: &str = "ElastOS/System/Auth/home-passphrase-change.enc";

fn phrase(text: &str) -> Zeroizing<String> {
    Zeroizing::new(text.to_owned())
}

/// An open Home with a passphrase and a wallet key, and both keys.
fn home() -> (tempfile::TempDir, PathBuf, (Key, Key)) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    elastos_identity::load_or_create_did(&dir).unwrap();
    HomeKeyVault::unlock_with_kek(&dir, phrase(OLD)).unwrap();
    let keys = (
        HomeKeyVault::archive_key(&dir).unwrap(),
        wallet_key(&dir).unwrap(),
    );
    (temp, dir, keys)
}

fn unlock(dir: &Path, text: &str) -> anyhow::Result<()> {
    HomeKeyVault::unlock_existing(dir, phrase(text), None)
}

fn change(dir: &Path, old: &str, new: &str) -> anyhow::Result<()> {
    HomeKeyVault::set_new_passphrase(dir, Some(phrase(old)), phrase(new), &|| Ok(()))
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.push(path);
        }
    }
    found
}

/// The record of a change that is not finished.
fn waiting(dir: &Path) -> Option<PathBuf> {
    Some(dir.join(RECORD)).filter(|path| path.exists())
}

/// The files of this Home, under any name, that this passphrase opens.
fn opened_by(dir: &Path, text: &str) -> Vec<PathBuf> {
    let did = elastos_identity::load_existing_did(dir).unwrap().1;
    let mut found = files(dir);
    found.retain(|path| {
        ["recovery-archive", "wallet-storage"]
            .iter()
            .filter_map(|purpose| Envelope::read(path, purpose).ok())
            .any(|file| {
                let kek = phrase(text).derive_passphrase_kek(&file.salt).unwrap();
                file.open(&did, &kek).is_ok()
            })
    });
    found.sort();
    found
}

/// After a new start, `opens` opens this Home with both of its keys and nothing
/// else in it, and `refused` opens no file of it.
fn only(dir: &Path, opens: &str, refused: &str, keys: &(Key, Key), when: &str) {
    HomeKeyVault::lock(dir);
    let error = unlock(dir, refused).expect_err(when);
    assert!(error.is::<HomePassphraseMismatch>(), "{when}: {error:#}");
    unlock(dir, opens).expect(when);
    assert!(
        HomeKeyVault::archive_key(dir).unwrap() == keys.0,
        "{when}: the archive key"
    );
    assert!(wallet_key(dir).unwrap() == keys.1, "{when}: the wallet key");
    assert_eq!(
        opened_by(dir, opens),
        [dir.join(ARCHIVE), dir.join(WALLET)],
        "{when}"
    );
    assert_eq!(opened_by(dir, refused), [] as [PathBuf; 0], "{when}");
    HomeKeyVault::lock(dir);
}

/// The same files in another folder: what a disk holds after a power cut, or a
/// backup.
fn copied(dir: &Path) -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let to = temp.path().canonicalize().unwrap();
    std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o700)).unwrap();
    for file in files(dir) {
        let target = to.join(file.strip_prefix(dir).unwrap());
        for folder in target.ancestors().skip(1).take_while(|part| *part != to) {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        std::fs::copy(file, target).unwrap();
    }
    (temp, to)
}

/// A power cut after each write. One of the two passphrases opens the whole
/// Home then, and the other one nothing.
#[test]
fn a_stop_after_any_write_leaves_one_passphrase_for_both_keys() {
    for (step, opens, refused) in [
        ("change recorded", OLD, NEW),
        ("archive rewrapped", NEW, OLD),
        ("wallet rewrapped", NEW, OLD),
        ("", NEW, OLD),
    ] {
        let (_temp, dir, keys) = home();
        let from = dir.clone();
        let ended = std::thread::spawn(move || {
            stop::at(step);
            change(&from, OLD, NEW)
        })
        .join();
        assert_eq!(ended.is_err(), !step.is_empty(), "{step}");
        let (_disk, after) = copied(&dir);
        assert_eq!(
            waiting(&after).is_some(),
            !step.is_empty(),
            "{step}: the test stops between the two files"
        );
        only(&after, opens, refused, &keys, step);
        assert_eq!(waiting(&after), None, "{step}");
        // And the Home that was left like this gets another passphrase.
        unlock(&after, opens).unwrap();
        change(&after, opens, "the third Home passphrase").unwrap();
        only(&after, "the third Home passphrase", opens, &keys, step);
        only(&after, "the third Home passphrase", refused, &keys, step);
    }
}

/// Only the file that this very change wrote takes the wallet's place, and only
/// with the key that the wallet has.
#[test]
fn another_key_never_takes_the_wallets_place() {
    let (_temp, dir, _keys) = home();
    let from = dir.clone();
    let stopped = std::thread::spawn(move || {
        stop::at("archive rewrapped");
        change(&from, OLD, NEW)
    });
    assert!(stopped.join().is_err());
    let (_disk, after) = copied(&dir);
    let before = std::fs::read(after.join(WALLET)).unwrap();
    let record = waiting(&after).unwrap();
    let mut change: Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    let kept: Envelope = serde_json::from_value(change["wallet"].clone()).unwrap();
    let salt = kept.salt;
    let did = elastos_identity::load_existing_did(&after).unwrap().1;
    let kek = phrase(NEW).derive_passphrase_kek(&salt).unwrap();
    let id = ("wallet-storage", did.as_str());
    let other = Envelope::wrap(id, salt, &kek, &Key::new([3; 32])).unwrap();
    change["wallet"] = serde_json::to_value(&other).unwrap();
    write_secret_bytes_atomic(&record, change.to_string().as_bytes()).unwrap();
    unlock(&after, NEW).unwrap();
    assert!(wallet_key(&after).is_err());
    assert_eq!(std::fs::read(after.join(WALLET)).unwrap(), before);
    assert!(record.exists());
    HomeKeyVault::lock(&after);
}

/// The disk fails at the `times` next writes of this file, after they are done.
fn fail_at(path: PathBuf, times: usize) {
    let mut hooks = AUTH_STATE_WRITE_HOOKS
        .get_or_init(Default::default)
        .lock()
        .unwrap();
    let again = path.clone();
    let hook = move |_: &Path| {
        if times > 1 {
            fail_at(again, times - 1);
        }
        Err(anyhow::anyhow!("the disk failed"))
    };
    hooks.insert(path, Box::new(hook));
}

#[test]
fn a_failed_write_leaves_the_old_passphrase_and_an_open_home() {
    for file in [RECORD, ARCHIVE] {
        let (_temp, dir, keys) = home();
        fail_at(dir.join(file), 1);
        let failed = change(&dir, OLD, NEW).unwrap_err().to_string();
        assert!(failed.starts_with("the disk failed"), "{failed}");
        assert_eq!(waiting(&dir), None, "{file}");
        assert_eq!(opened_by(&dir, NEW), [] as [PathBuf; 0], "{file}");
        // The open Home goes on with what it has.
        assert!(load_existing_recovery_archive_key(&dir).unwrap() == keys.0);
        assert!(wallet_key(&dir).unwrap() == keys.1, "{file}");
        only(&dir, OLD, NEW, &keys, file);
    }
    // When the wallet's own file fails last, the change is made, and the next
    // unlock writes it.
    let (_temp, dir, keys) = home();
    fail_at(dir.join(WALLET), 1);
    change(&dir, OLD, NEW).unwrap();
    assert!(waiting(&dir).is_some());
    only(&dir, NEW, OLD, &keys, WALLET);
    assert_eq!(waiting(&dir), None);
    // The way back fails too. Home cannot say which file the disk keeps, so it
    // keeps the wallet key under both until an unlock has shown it.
    let (_temp, dir, keys) = home();
    let (_new, new) = copied(&dir);
    unlock(&new, OLD).unwrap();
    fail_at(dir.join(ARCHIVE), 2);
    let failed = change(&dir, OLD, NEW).unwrap_err();
    assert_eq!(failed.to_string(), CHANGE_UNSURE);
    assert!(waiting(&dir).is_some());
    only(&dir, OLD, NEW, &keys, "after two failures");
    HomeKeyVault::lock(&new);
}

/// An older stopped write left a copy that the old passphrase opens.
#[test]
fn no_copy_that_home_kept_opens_with_the_old_passphrase() {
    let (_temp, dir, keys) = home();
    for file in [ARCHIVE, WALLET] {
        let path = dir.join(file);
        let name = path.file_name().unwrap().to_str().unwrap();
        let left = path.with_file_name(format!(".{name}.4242.17.tmp"));
        write_secret_bytes_atomic(&left, &std::fs::read(&path).unwrap()).unwrap();
    }
    assert_eq!(opened_by(&dir, OLD).len(), 4);
    let (_kept, backup) = copied(&dir);
    change(&dir, OLD, NEW).unwrap();
    assert_eq!(opened_by(&dir, OLD), [] as [PathBuf; 0]);
    only(&dir, NEW, OLD, &keys, "after the change");
    // A backup from before is another Home folder. Its passphrase stays.
    only(&backup, OLD, NEW, &keys, "the backup");
}

#[test]
fn the_wallet_key_has_to_be_ready_for_the_change() {
    let (_temp, dir, keys) = home();
    let before = std::fs::read(dir.join(ARCHIVE)).unwrap();
    let plain = dir.join(WALLET).with_file_name("wallet-key.hex");
    std::fs::write(&plain, hex::encode(&keys.1[..])).unwrap();
    std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o600)).unwrap();
    let refused = change(&dir, OLD, NEW).unwrap_err().to_string();
    assert_eq!(refused, WALLET_WAITS);
    std::fs::remove_file(&plain).unwrap();
    let good = std::fs::read(dir.join(WALLET)).unwrap();
    let mut bad: Value = serde_json::from_slice(&good).unwrap();
    bad["nonce"] = json!(vec![1u8; 12]);
    std::fs::write(dir.join(WALLET), bad.to_string()).unwrap();
    let refused = change(&dir, OLD, NEW).unwrap_err().to_string();
    assert_eq!(refused, WALLET_UNREAD);
    std::fs::write(dir.join(WALLET), good).unwrap();
    assert_eq!(std::fs::read(dir.join(ARCHIVE)).unwrap(), before);
    only(&dir, OLD, NEW, &keys, "after two refusals");
}

/// One keyboard writes "å" as one character and another one as two.
#[test]
fn both_passphrases_are_known_from_every_keyboard() {
    let (whole, split) = (
        "på Åland är det fint",
        "pa\u{30a} A\u{30a}land a\u{308}r det fint",
    );
    let (_temp, dir, keys) = home();
    change(&dir, OLD, split).unwrap();
    only(&dir, whole, OLD, &keys, "typed in one piece");
    unlock(&dir, split).unwrap();
    let same = change(&dir, whole, split).unwrap_err().to_string();
    assert!(same.contains("has now"), "{same}");
    change(&dir, split, NEW).unwrap();
    only(&dir, NEW, whole, &keys, "changed again");
}

async fn post(dir: &Path, uri: &str, token: Option<&str>, body: Value) -> (StatusCode, String) {
    let mut request = test_browser_request("localhost:61180", "http://localhost:61180")
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(token) = token {
        request = request.header("x-elastos-home-token", token);
    }
    let response = gateway_router(test_state(dir))
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    assert_eq!(response.headers()["cache-control"], "no-store");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

/// What the passkey of this owner confirms on Home's own page.
fn yes(dir: &Path, owner: &TestPasskeyAuthority, operation: &str) -> String {
    let home = super::HOME_CAPSULE_ID;
    super::issue_passkey_step_up_token_for_test(dir, &owner.home_token, home, operation, &json!({}))
        .unwrap()
}

fn asks(old: &str, new: &str, yes: &str) -> Value {
    json!({ "passphrase": old, "new_passphrase": new, "step_up_token": yes })
}

fn rows(dir: &Path, event: &str) -> usize {
    crate::auth::verify_auth_audit_chain_ready(dir).unwrap();
    let state = crate::auth::load_auth_state(dir).unwrap();
    state.audit.iter().filter(|r| r.event_type == event).count()
}

#[tokio::test]
async fn an_owner_changes_the_passphrase_and_nobody_is_sent_away() {
    let (_temp, dir, keys) = home();
    let owner = passkey_authority(&dir);
    let other = passkey_authority_with_name_role_credential(
        &dir,
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "second-owner-passphrase",
    );
    let token = Some(owner.home_token.as_str());
    let body = asks(OLD, NEW, &yes(&dir, &owner, YES));
    let (status, text) = post(&dir, CHANGE, token, body).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let state: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(state["locked"], false);
    assert_eq!(rows(&dir, "auth.home.passphrase_changed"), 1);
    assert_eq!(rows(&dir, "auth.home.locked"), 0);
    // Home stays open, for this page and for the other owner's.
    assert!(load_existing_recovery_archive_key(&dir).unwrap() == keys.0);
    for person in [&owner, &other] {
        let now = crate::auth::now_ts();
        crate::auth::load_active_session_grant(&dir, &person.session_id, now).unwrap();
    }
    // The next lock is the same for everybody.
    let lock = "/api/auth/home/lock";
    let (status, _) = post(&dir, lock, token, json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let other = Some(other.home_token.as_str());
    let (status, _) = post(&dir, UNLOCK, other, json!({ "passphrase": OLD })).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, text) = post(&dir, UNLOCK, other, json!({ "passphrase": NEW })).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    only(&dir, NEW, OLD, &keys, "after the change");
}

/// The passkey is asked first, and its yes is used up only by a change.
#[tokio::test]
async fn it_takes_the_passkey_and_the_old_passphrase() {
    let (_temp, dir, keys) = home();
    let owner = passkey_authority(&dir);
    let token = Some(owner.home_token.as_str());
    let guess = "not the passphrase";
    let good = yes(&dir, &owner, YES);
    // Without a yes for exactly this nobody learns whether a passphrase is right.
    let other = yes(&dir, &owner, "home.something.else");
    let (status, with_old) = post(&dir, CHANGE, token, asks(OLD, NEW, &other)).await;
    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
    let (status, with_guess) = post(&dir, CHANGE, token, asks(guess, NEW, "")).await;
    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
    assert_eq!(with_old, with_guess);
    let (status, text) = post(&dir, CHANGE, token, asks(guess, NEW, &good)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{text}");
    assert_eq!(rows(&dir, "auth.home.passphrase_changed"), 0);
    let (status, text) = post(&dir, CHANGE, token, asks(OLD, NEW, &good)).await;
    assert_eq!(status, StatusCode::OK, "the same yes: {text}");
    only(&dir, NEW, OLD, &keys, "after the change");
    unlock(&dir, NEW).unwrap();
    // Four tries in a minute, together with those at the lock.
    for uri in [CHANGE, UNLOCK] {
        let (status, text) = post(&dir, uri, token, asks(NEW, OLD, &good)).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{uri}: {text}");
    }
    HomeKeyVault::lock(&dir);
}

#[tokio::test]
async fn a_yes_works_once_and_not_for_a_locked_home_or_a_short_passphrase() {
    let (_temp, dir, keys) = home();
    let owner = passkey_authority(&dir);
    let token = Some(owner.home_token.as_str());
    let good = yes(&dir, &owner, YES);
    let (status, text) = post(&dir, CHANGE, token, asks(OLD, "too short", &good)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
    HomeKeyVault::lock(&dir);
    let (status, text) = post(&dir, CHANGE, token, asks(OLD, NEW, &good)).await;
    assert_eq!(status, StatusCode::LOCKED, "{text}");
    unlock(&dir, OLD).unwrap();
    let (status, text) = post(&dir, CHANGE, token, asks(OLD, NEW, &good)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text) = post(&dir, CHANGE, token, asks(NEW, OLD, &good)).await;
    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{text}");
    only(&dir, NEW, OLD, &keys, "after one yes");
}

/// A guest, a person who signed in with a wallet and a page without a sign-in
/// take no try away from the owner.
#[tokio::test]
async fn only_an_owner_with_a_passkey_changes_it() {
    let (_temp, dir, keys) = home();
    let owner = passkey_authority(&dir);
    let guest = passkey_authority_with_name_role_credential(
        &dir,
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
        "guest-passphrase",
    );
    let now = crate::auth::now_ts();
    let grant = crate::auth::load_active_session_grant(&dir, &owner.session_id, now).unwrap();
    let wallet = crate::auth::wallet_signin::tests::enabled_session_for_actor(&dir, &grant);
    let wallet = super::issue_home_launch_token_for_auth_grant(&dir, "home", &wallet).unwrap();
    let good = yes(&dir, &owner, YES);
    for token in [None, Some(&*guest.home_token), Some(&*wallet)] {
        for _ in 0..5 {
            let (status, text) = post(&dir, CHANGE, token, asks(OLD, NEW, &good)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{text}");
        }
    }
    let token = Some(owner.home_token.as_str());
    let (status, text) = post(&dir, CHANGE, token, asks(OLD, NEW, &good)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    only(&dir, NEW, OLD, &keys, "changed by the owner");
}

/// The page reads that Home could not write, and Home goes on as it was. When
/// Home cannot say which passphrase counts, it locks itself and says so.
#[tokio::test]
async fn the_owner_reads_what_a_failed_disk_left() {
    let (_temp, dir, keys) = home();
    let owner = passkey_authority(&dir);
    let token = Some(owner.home_token.as_str());
    fail_at(dir.join(ARCHIVE), 1);
    let body = asks(OLD, NEW, &yes(&dir, &owner, YES));
    let (status, text) = post(&dir, CHANGE, token, body).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(text.contains("still opens it"), "{text}");
    assert!(HomeKeyVault::is_unlocked(&dir));
    fail_at(dir.join(ARCHIVE), 2);
    let body = asks(OLD, NEW, &yes(&dir, &owner, YES));
    let (status, text) = post(&dir, CHANGE, token, body).await;
    assert_eq!((status, &*text), (StatusCode::CONFLICT, CHANGE_UNSURE));
    assert!(!HomeKeyVault::is_unlocked(&dir));
    assert_eq!(rows(&dir, "auth.home.passphrase_changed"), 0);
    only(&dir, OLD, NEW, &keys, "after two failures");
}

/// ElastOS 3.0 kept the wallet's next file beside the one in use, under a name
/// made from Home's own new file. An update can come between the two.
#[test]
fn a_change_that_the_version_before_left_half_done_is_finished() {
    let (_temp, dir, keys) = home();
    let (_old, before) = copied(&dir);
    change(&dir, OLD, NEW).unwrap();
    HomeKeyVault::lock(&dir);
    // Home's own file is the new one already, and the wallet's waits.
    std::fs::copy(dir.join(ARCHIVE), before.join(ARCHIVE)).unwrap();
    let archive = Envelope::read(&dir.join(ARCHIVE), "recovery-archive").unwrap();
    let digest = <sha2::Sha256 as sha2::Digest>::digest(serde_json::to_vec(&archive).unwrap());
    let name = format!("wallet-key.{}.enc", hex::encode(&digest[..16]));
    let next = before.join(WALLET).with_file_name(name);
    std::fs::copy(dir.join(WALLET), &next).unwrap();
    only(&before, NEW, OLD, &keys, "left by the version before");
    assert!(!next.exists());
}

/// The place of a person in a household has their passphrase too, and so have the
/// note behind their paper and the file of their space. Home alone would leave
/// all of them with the old one. The yes of the passkey is not used up.
#[tokio::test]
async fn a_home_in_a_household_keeps_the_passphrase_of_its_place() {
    const HOUSEHOLD: &str = "ELASTOS_HOME_OF_ONE_PERSON";
    if std::env::var_os(HOUSEHOLD).is_none() {
        // Every test of this program has the same settings, so this one has its own.
        let name = std::thread::current().name().unwrap().to_owned();
        let alone = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name])
            .env(HOUSEHOLD, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&alone.stdout);
        assert!(alone.status.success(), "{said}");
        assert!(said.contains("1 passed"), "{said}");
        return;
    }
    let (_temp, dir, keys) = home();
    let owner = passkey_authority(&dir);
    let token = Some(owner.home_token.as_str());
    let replace = {
        let home = super::HOME_CAPSULE_ID;
        let what = crate::api::home_key_store_gateway::REPLACE;
        let intent = crate::api::home_key_store_gateway::replace_intent();
        super::issue_passkey_step_up_token_for_test(&dir, &owner.home_token, home, what, &intent)
            .unwrap()
    };
    let forgotten = json!({ "new_passphrase": NEW, "step_up_token": replace });
    for body in [asks(OLD, NEW, &yes(&dir, &owner, YES)), forgotten] {
        let (status, text) = post(&dir, CHANGE, token, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{text}");
        assert!(text.contains("household"), "{text}");
    }
    assert_eq!(rows(&dir, "auth.home.passphrase_changed"), 0);
    only(&dir, OLD, NEW, &keys, "in a household");
}
