//! A server whose owner lets it open by itself: the choice, the start, and
//! every state in which it stays locked instead.
use super::{
    gateway_router, passkey_authority, passkey_authority_with_name_role_credential,
    test_browser_request, test_state, TestPasskeyAuthority,
};
use crate::api::home_key_store_gateway::OPEN_ITSELF;
use crate::auth::archive_custody::stop;
use crate::home_opens_itself::{is_on, key_path, open_at_start, why_locked};
use crate::wallet_key_custody::load_or_create_wallet_storage_key as wallet_key;
use crate::HomeKeyVault;
use axum::body::Body;
use axum::http::StatusCode;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use tower::ServiceExt;
use zeroize::Zeroizing;

const PHRASE: &str = "test Home passphrase";
const NEXT: &str = "another Home passphrase";
const ON: &str = "/api/auth/home/open-by-itself";
const OFF: &str = "/api/auth/home/stay-locked";
const HALF: &str = "ElastOS/System/Auth/opens-by-itself.enc";

fn phrase(text: &str) -> Zeroizing<String> {
    Zeroizing::new(text.to_owned())
}

/// An open Home with a passphrase and a wallet key, in a folder of its own.
fn home() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap().join("elastos");
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    elastos_identity::load_or_create_did(&dir).unwrap();
    HomeKeyVault::unlock_with_kek(&dir, phrase(PHRASE)).unwrap();
    wallet_key(&dir).unwrap();
    (temp, dir)
}

async fn send(
    dir: &Path,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Value,
) -> (StatusCode, String) {
    let mut request = test_browser_request("localhost:61180", "http://localhost:61180")
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(token) = token {
        request = request.header("x-elastos-home-token", token);
    }
    let response = gateway_router(test_state(dir))
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

fn yes(dir: &Path, owner: &TestPasskeyAuthority) -> String {
    let home = super::HOME_CAPSULE_ID;
    super::issue_passkey_step_up_token_for_test(
        dir,
        &owner.home_token,
        home,
        OPEN_ITSELF,
        &json!({}),
    )
    .unwrap()
}

fn asks(passphrase: &str, yes: &str) -> Value {
    json!({ "passphrase": passphrase, "step_up_token": yes })
}

async fn turn_on(dir: &Path, owner: &TestPasskeyAuthority) {
    let body = asks(PHRASE, &yes(dir, owner));
    let (status, text) = send(dir, "POST", ON, Some(&owner.home_token), body).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let told: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(told["opens_by_itself"], true);
}

async fn status(dir: &Path) -> Value {
    let (_, text) = send(dir, "GET", "/api/auth/home/lock-status", None, json!({})).await;
    serde_json::from_str(&text).unwrap()
}

fn rows(dir: &Path, event: &str) -> usize {
    crate::auth::verify_auth_audit_chain_ready(dir).unwrap();
    let state = crate::auth::load_auth_state(dir).unwrap();
    state.audit.iter().filter(|r| r.event_type == event).count()
}

/// The program ends and starts again: its memory is empty.
async fn restart(dir: &Path) {
    HomeKeyVault::lock(dir);
    open_at_start(dir.to_owned(), None).await;
}

#[tokio::test]
async fn it_is_off_until_the_owner_chooses_it_and_then_home_opens_at_its_start() {
    let (_temp, dir) = home();
    let owner = passkey_authority(&dir);
    assert!(status(&dir).await.get("opens_by_itself").is_none());
    restart(&dir).await;
    assert!(!HomeKeyVault::is_unlocked(&dir), "nobody chose it");
    assert_eq!(why_locked(&dir), None);
    HomeKeyVault::unlock_with_kek(&dir, phrase(PHRASE)).unwrap();
    let archive = HomeKeyVault::archive_key(&dir).unwrap();
    turn_on(&dir, &owner).await;
    assert_eq!(rows(&dir, "auth.home.opens_by_itself"), 1);
    restart(&dir).await;
    assert!(HomeKeyVault::is_unlocked(&dir));
    assert!(HomeKeyVault::archive_key(&dir).unwrap() == archive);
    assert_eq!(
        rows(&dir, "auth.home.unlocked"),
        1,
        "the record says that it opened"
    );
    assert_eq!(status(&dir).await["locked"], false);
    // The owner turns it off, and the next start waits for the passphrase.
    let token = Some(owner.home_token.as_str());
    let (code, text) = send(&dir, "POST", OFF, token, json!({})).await;
    assert_eq!(code, StatusCode::OK, "{text}");
    assert!(!is_on(&dir) && !dir.join(HALF).exists());
    assert!(!key_path(&dir).unwrap().parent().unwrap().exists());
    assert_eq!(rows(&dir, "auth.home.opens_by_itself"), 2);
    restart(&dir).await;
    assert!(!HomeKeyVault::is_unlocked(&dir));
    HomeKeyVault::unlock_existing(&dir, phrase(PHRASE), None).unwrap();
    HomeKeyVault::lock(&dir);
}

/// No half opens anything, and a copy of Home's folder has only one.
#[tokio::test]
async fn a_copy_of_the_folder_still_needs_the_passphrase() {
    let (_temp, dir) = home();
    let owner = passkey_authority(&dir);
    turn_on(&dir, &owner).await;
    let key = std::fs::read(key_path(&dir).unwrap()).unwrap();
    assert!(!key_path(&dir).unwrap().starts_with(&dir));
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&key_path(&dir).unwrap()), 0o600);
    assert_eq!(mode(key_path(&dir).unwrap().parent().unwrap()), 0o700);
    let kek = HomeKeyVault::passphrase_kek(&dir).unwrap();
    for secret in [&key[..], &kek[..]] {
        let found = crate::home_secrets::tests::readable(&dir, secret);
        assert_eq!(found, [] as [PathBuf; 0]);
    }
    let (_copy, copy) = crate::home_secrets::tests::copied(&dir);
    open_at_start(copy.clone(), None).await;
    assert!(!HomeKeyVault::is_unlocked(&copy));
    let why = why_locked(&copy).unwrap();
    assert!(why.contains("missing or damaged"), "{why}");
    // Its owner opens it with the passphrase, and the lonely half goes.
    crate::home_secrets::tests::unlock(&copy, PHRASE);
    assert!(!copy.join(HALF).exists());
    HomeKeyVault::lock(&copy);
    HomeKeyVault::lock(&dir);
}

/// The purpose of the choice: nobody has to stay signed in. The owner can still
/// lock Home, and then it stays locked until somebody unlocks it.
#[tokio::test]
async fn it_stays_open_without_a_person_and_locks_when_the_owner_says_so() {
    let (_temp, dir) = home();
    let owner = passkey_authority(&dir);
    turn_on(&dir, &owner).await;
    let token = Some(owner.home_token.as_str());
    let (code, text) = send(
        &dir,
        "POST",
        "/api/auth/sessions/sign-out",
        token,
        json!({}),
    )
    .await;
    assert!(code.is_success(), "{text}");
    assert!(
        HomeKeyVault::is_unlocked(&dir),
        "a sign-out closes no server"
    );
    crate::wallet_key_custody::lock_if_idle(&dir, None, None)
        .await
        .unwrap();
    assert!(
        HomeKeyVault::is_unlocked(&dir),
        "nor does the time without a person"
    );
    restart(&dir).await;
    crate::wallet_key_custody::lock_if_idle(&dir, None, None)
        .await
        .unwrap();
    assert!(HomeKeyVault::is_unlocked(&dir), "nor after a restart");
    let owner = passkey_authority(&dir);
    let token = Some(owner.home_token.as_str());
    let (code, text) = send(&dir, "POST", "/api/auth/home/lock", token, json!({})).await;
    assert_eq!(code, StatusCode::OK, "{text}");
    assert!(!HomeKeyVault::is_unlocked(&dir));
    // Without the choice the same time closes it, as it did before.
    HomeKeyVault::unlock_existing(&dir, phrase(PHRASE), None).unwrap();
    crate::home_opens_itself::turn_off(&dir).unwrap();
    HomeKeyVault::lock(&dir);
    HomeKeyVault::unlock_with_kek(&dir, phrase(PHRASE)).unwrap();
    let at = crate::auth::now_ts();
    crate::auth::revoke_session_grant(&dir, &owner.session_id, at).unwrap();
    crate::wallet_key_custody::lock_if_idle(&dir, None, None)
        .await
        .unwrap();
    assert!(!HomeKeyVault::is_unlocked(&dir));
}

/// Home's page signs out for Sign Out and for Lock Screen. Only an owner's Lock
/// Screen locks a Home that may open by itself, also beside another owner and
/// after somebody unlocked it at the computer. A guest closes nobody's server.
#[tokio::test]
async fn lock_screen_of_an_owner_locks_it_and_nothing_else_does() {
    use crate::auth::RuntimePrincipalRole::{Admin, Guest};
    let (_temp, dir) = home();
    let owner = passkey_authority(&dir);
    turn_on(&dir, &owner).await;
    let person = |role, passkey| {
        passkey_authority_with_name_role_credential(&dir, Some("Bo"), role, passkey).home_token
    };
    let leaves = |token: String, body: Value| {
        let dir = dir.clone();
        async move {
            let way = "/api/auth/sessions/sign-out";
            let (code, text) = send(&dir, "POST", way, Some(&token), body).await;
            assert!(code.is_success(), "{text}");
            HomeKeyVault::is_unlocked(&dir)
        }
    };
    let lock = json!({ "lock": true });
    assert!(
        leaves(person(Guest, "guest"), lock.clone()).await,
        "a guest"
    );
    assert!(leaves(person(Admin, "leaves"), json!({ "lock": false })).await);
    assert!(
        leaves(person(Admin, "before"), json!({})).await,
        "a page from before"
    );
    let locks = rows(&dir, "auth.home.locked");
    assert!(
        !leaves(person(Admin, "locks"), lock.clone()).await,
        "Lock Screen"
    );
    assert_eq!(rows(&dir, "auth.home.locked"), locks + 1);
    // It stays locked until somebody unlocks it, or until Home starts again.
    assert_eq!(status(&dir).await["locked"], true);
    HomeKeyVault::unlock_existing(&dir, phrase(PHRASE), None).unwrap();
    assert!(
        !leaves(person(Admin, "again"), lock.clone()).await,
        "at the computer"
    );
    restart(&dir).await;
    assert!(HomeKeyVault::is_unlocked(&dir));
    // Something in Home takes long. The keys are closed all the same.
    let busy = crate::wallet_key_custody::operation(&dir)
        .lock_owned()
        .await;
    assert!(!leaves(person(Admin, "slow"), lock.clone()).await, "slow");
    drop(busy);
    restart(&dir).await;
    // Without the choice an owner who is still there keeps Home open, as before.
    crate::home_opens_itself::turn_off(&dir).unwrap();
    assert!(
        leaves(person(Admin, "off"), lock).await,
        "another owner is there"
    );
    HomeKeyVault::lock(&dir);
}

/// A wrong or missing half, and a passphrase that changed while Home stopped,
/// leave Home locked. It starts, says why, and the passphrase opens it.
#[tokio::test]
async fn a_half_that_does_not_fit_leaves_home_locked_and_says_why() {
    let (_temp, dir) = home();
    let owner = passkey_authority(&dir);
    turn_on(&dir, &owner).await;
    let key = key_path(&dir).unwrap();
    let good = (
        std::fs::read(&key).unwrap(),
        std::fs::read(dir.join(HALF)).unwrap(),
    );
    for (name, path, bytes) in [
        ("another key", &key, vec![7; 32]),
        ("a short key", &key, vec![7; 5]),
        ("a damaged half", &dir.join(HALF), b"{}".to_vec()),
    ] {
        std::fs::write(path, bytes).unwrap();
        restart(&dir).await;
        assert!(!HomeKeyVault::is_unlocked(&dir), "{name}");
        let told = status(&dir).await["stayed_locked"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            told.contains("Unlock it with your passphrase"),
            "{name}: {told}"
        );
        std::fs::write(&key, &good.0).unwrap();
        std::fs::write(dir.join(HALF), &good.1).unwrap();
    }
    // Home stopped after it wrote the new passphrase and before the half.
    HomeKeyVault::unlock_existing(&dir, phrase(PHRASE), None).unwrap();
    HomeKeyVault::set_new_passphrase(&dir, Some(phrase(PHRASE)), phrase(NEXT), &|| Ok(())).unwrap();
    restart(&dir).await;
    assert!(!HomeKeyVault::is_unlocked(&dir));
    let told = status(&dir).await["stayed_locked"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(told.contains("its passphrase is another one now"), "{told}");
    // The next unlock with the passphrase puts it right, and says no more of it.
    crate::home_secrets::tests::unlock(&dir, NEXT);
    assert!(status(&dir).await.get("stayed_locked").is_none());
    restart(&dir).await;
    assert!(HomeKeyVault::is_unlocked(&dir));
    HomeKeyVault::lock(&dir);
}

/// It makes the lock weaker, so it takes the owner, their passkey and the
/// passphrase. A yes for something else is none, and a refusal uses none up.
#[tokio::test]
async fn it_takes_the_owner_the_passkey_and_the_passphrase() {
    let (_temp, dir) = home();
    let owner = passkey_authority(&dir);
    let token = Some(owner.home_token.as_str());
    let guest = passkey_authority_with_name_role_credential(
        &dir,
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
        "guest-opens-itself",
    );
    let good = yes(&dir, &owner);
    for token in [None, Some(guest.home_token.as_str())] {
        for uri in [ON, OFF] {
            let (code, _) = send(&dir, "POST", uri, token, asks(PHRASE, &good)).await;
            assert_eq!(code, StatusCode::FORBIDDEN, "{uri}");
        }
    }
    let (code, _) = send(&dir, "POST", ON, token, asks(PHRASE, "")).await;
    assert_eq!(code, StatusCode::PRECONDITION_REQUIRED);
    let guess = asks("a guess of the passphrase", &good);
    let (code, text) = send(&dir, "POST", ON, token, guess).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED, "{text}");
    assert!(!is_on(&dir) && rows(&dir, "auth.home.opens_by_itself") == 0);
    let (code, text) = send(&dir, "POST", ON, token, asks(PHRASE, &good)).await;
    assert_eq!(code, StatusCode::OK, "the same yes: {text}");
    let (code, _) = send(&dir, "POST", ON, token, asks(PHRASE, &good)).await;
    assert_eq!(code, StatusCode::PRECONDITION_REQUIRED, "a yes works once");
    // Tries here count together with those at the lock.
    let (code, _) = send(&dir, "POST", ON, token, asks(PHRASE, &good)).await;
    assert_eq!(code, StatusCode::TOO_MANY_REQUESTS);
    let (code, text) = send(&dir, "POST", OFF, token, json!({})).await;
    assert_eq!(
        code,
        StatusCode::OK,
        "turning it off is never held up: {text}"
    );
    HomeKeyVault::lock(&dir);
}

/// A power cut between the two files, and a computer where Home cannot write
/// beside its folder: the choice is off, and nothing half made is left on.
#[tokio::test]
async fn a_choice_that_was_not_finished_is_off() {
    let (_temp, dir) = home();
    let from = dir.clone();
    let stopped = std::thread::spawn(move || {
        stop::at("first half");
        crate::home_opens_itself::turn_on(&from)
    });
    assert!(stopped.join().is_err());
    assert!(!is_on(&dir) && key_path(&dir).unwrap().exists());
    restart(&dir).await;
    assert_eq!(why_locked(&dir), None, "nobody chose it yet");
    crate::home_secrets::tests::unlock(&dir, PHRASE);
    assert!(
        !key_path(&dir).unwrap().exists(),
        "the lonely half goes at the unlock"
    );
    let beside = dir.parent().unwrap().to_owned();
    let rights =
        |mode| std::fs::set_permissions(&beside, std::fs::Permissions::from_mode(mode)).unwrap();
    rights(0o500);
    let refused = crate::home_opens_itself::turn_on(&dir)
        .unwrap_err()
        .to_string();
    rights(0o700);
    assert_eq!(refused, crate::home_opens_itself::NO_PLACE);
    assert!(!is_on(&dir) && !dir.join(HALF).exists());
    // The page reads that, and the owner's yes is good for the next try.
    let owner = passkey_authority(&dir);
    let (token, good) = (Some(owner.home_token.as_str()), yes(&dir, &owner));
    rights(0o500);
    let (code, text) = send(&dir, "POST", ON, token, asks(PHRASE, &good)).await;
    rights(0o700);
    assert_eq!(
        (code, &*text),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            crate::home_opens_itself::NO_PLACE
        )
    );
    let (code, text) = send(&dir, "POST", ON, token, asks(PHRASE, &good)).await;
    assert_eq!(code, StatusCode::OK, "{text}");
    HomeKeyVault::lock(&dir);
}

/// The power goes while the owner turns it off. Whatever was reached, Home waits for
/// its passphrase from then on, and that unlock does not turn it on again.
#[tokio::test]
async fn a_stop_while_it_is_turned_off_never_turns_it_on_again() {
    let (_temp, dir) = home();
    for step in ["key removed", "key overwritten"] {
        crate::home_opens_itself::turn_on(&dir).unwrap();
        let from = dir.clone();
        let stopped = std::thread::spawn(move || {
            stop::at(step);
            crate::home_opens_itself::turn_off(&from)
        });
        assert!(stopped.join().is_err(), "{step}");
        assert!(!is_on(&dir), "{step}");
        restart(&dir).await;
        assert!(!HomeKeyVault::is_unlocked(&dir), "{step}");
        crate::home_secrets::tests::unlock(&dir, PHRASE);
        assert!(!is_on(&dir) && !dir.join(HALF).exists(), "{step}");
    }
    HomeKeyVault::lock(&dir);
}

/// A key that was overwritten is no key, whatever the half in Home's folder says. It
/// opens nothing, and the next unlock with the passphrase ends the choice that the
/// owner had taken back.
#[tokio::test]
async fn a_key_of_zeros_opens_nothing_and_ends_the_choice() {
    let (_temp, dir) = home();
    for sealed_with_it in [false, true] {
        crate::home_opens_itself::turn_on(&dir).unwrap();
        std::fs::write(key_path(&dir).unwrap(), [0; 32]).unwrap();
        if sealed_with_it {
            let kek = HomeKeyVault::passphrase_kek(&dir).unwrap();
            let mut half: Value =
                serde_json::from_slice(&std::fs::read(dir.join(HALF)).unwrap()).unwrap();
            let nonce: [u8; 12] = serde_json::from_value(half["nonce"].clone()).unwrap();
            let salt: [u8; 16] = serde_json::from_value(half["salt"].clone()).unwrap();
            let aad = serde_json::to_vec(&(&half["schema"], salt)).unwrap();
            half["sealed"] =
                crate::auth::encrypt_aes256_gcm_bytes_with_aad(&[0; 32], &nonce, &kek[..], &aad)
                    .unwrap()
                    .into();
            std::fs::write(dir.join(HALF), half.to_string()).unwrap();
        }
        restart(&dir).await;
        assert!(!HomeKeyVault::is_unlocked(&dir), "{sealed_with_it}");
        crate::home_secrets::tests::unlock(&dir, PHRASE);
        assert!(!is_on(&dir) && !dir.join(HALF).exists(), "{sealed_with_it}");
        assert!(!key_path(&dir).unwrap().exists(), "{sealed_with_it}");
    }
    HomeKeyVault::lock(&dir);
}

/// Beside Home's folder lies a link to a folder of the owner, with a file that has
/// the same name as Home's key. Home did not put it there and leaves it alone. When
/// the owner moved Home's own folder and left a link, turning it off still counts.
#[tokio::test]
async fn a_linked_folder_loses_nothing_but_the_key_of_this_home() {
    let (temp, dir) = home();
    let beside = key_path(&dir).unwrap().parent().unwrap().to_owned();
    let elsewhere = temp.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("key"), [7; 32]).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &beside).unwrap();
    crate::home_secrets::tests::unlock(&dir, PHRASE);
    let no_place = crate::home_opens_itself::NO_PLACE;
    let refused = crate::home_opens_itself::turn_on(&dir).unwrap_err();
    assert_eq!(refused.to_string(), no_place);
    assert_eq!(std::fs::read(elsewhere.join("key")).unwrap(), [7; 32]);
    assert!(!is_on(&dir) && !dir.join(HALF).exists());
    // The page reads that too, and the owner's yes is good for the next try.
    let owner = passkey_authority(&dir);
    let (token, good) = (Some(owner.home_token.as_str()), yes(&dir, &owner));
    let (code, text) = send(&dir, "POST", ON, token, asks(PHRASE, &good)).await;
    assert_eq!((code, &*text), (StatusCode::SERVICE_UNAVAILABLE, no_place));

    std::fs::remove_file(&beside).unwrap();
    std::fs::remove_dir_all(&elsewhere).unwrap();
    let (code, text) = send(&dir, "POST", ON, token, asks(PHRASE, &good)).await;
    assert_eq!(code, StatusCode::OK, "{text}");
    std::fs::rename(&beside, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &beside).unwrap();
    // Choosing it once more is refused and takes nothing away.
    let again = asks(PHRASE, &yes(&dir, &owner));
    let (code, text) = send(&dir, "POST", ON, token, again).await;
    assert_eq!((code, &*text), (StatusCode::SERVICE_UNAVAILABLE, no_place));
    assert!(is_on(&dir));
    crate::home_opens_itself::turn_off(&dir).unwrap();
    assert!(!elsewhere.join("key").exists() && !dir.join(HALF).exists());
    HomeKeyVault::lock(&dir);
}

/// A folder that cannot be read is neither a yes nor a no: the choice does not
/// count, so Home locks as it always did, and nothing of it is thrown away.
#[tokio::test]
async fn a_choice_that_cannot_be_read_does_not_count_and_is_kept() {
    let (_temp, dir) = home();
    let owner = passkey_authority(&dir);
    turn_on(&dir, &owner).await;
    let folder = key_path(&dir).unwrap().parent().unwrap().to_owned();
    let rights =
        |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
    rights(0o000);
    assert!(!is_on(&dir));
    restart(&dir).await;
    assert!(!HomeKeyVault::is_unlocked(&dir));
    let why = status(&dir).await["stayed_locked"].to_string();
    assert!(why.contains("could not see"), "{why}");
    crate::home_secrets::tests::unlock(&dir, PHRASE);
    rights(0o700);
    let records = dir.join(HALF).parent().unwrap().to_owned();
    let rights =
        |mode| std::fs::set_permissions(&records, std::fs::Permissions::from_mode(mode)).unwrap();
    rights(0o000);
    let unknown = crate::home_opens_itself::renew(&dir);
    rights(0o700);
    assert!(unknown.is_err());
    assert!(is_on(&dir), "both halves are still there");
    restart(&dir).await;
    assert!(HomeKeyVault::is_unlocked(&dir));
    HomeKeyVault::lock(&dir);
}
