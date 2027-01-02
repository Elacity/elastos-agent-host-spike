//! The owner's way through the key store and a new passphrase, over the routes
//! that Home's page and the terminal use.
use super::{
    cli_mint, gateway_router, passkey_authority, passkey_authority_with_name_role_credential,
    test_browser_request, test_state, TestPasskeyAuthority,
};
use crate::api::gateway::KeyCommand;
use crate::api::home_key_store_gateway::{replace_intent, NOT_COVERED, REPLACE};
use crate::api::home_lock_gateway::is_displayable_home_lock_error;
use crate::home_key_custody::note_passkey;
use crate::home_key_store::{stand_in::StandIn, Trouble};
use crate::HomeKeyVault;
use axum::body::Body;
use axum::http::StatusCode;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use tower::ServiceExt;
use zeroize::Zeroizing;

const PHRASE: &str = "test Home passphrase";
const NEXT: &str = "another Home passphrase";
const STORE: &str = "/api/auth/home/key-store";
const ON: &str = "/api/auth/home/key-store/turn-on";
const OFF: &str = "/api/auth/home/key-store/turn-off";
const OPEN: &str = "/api/auth/home/key-store/unlock";
const UNLOCK: &str = "/api/auth/home/unlock";
const LOCK: &str = "/api/auth/home/lock";
const CHANGE: &str = "/api/auth/home/change-passphrase";
const WRAP: &str = "/api/auth/home/wrap-keys";

fn home() -> (tempfile::TempDir, StandIn) {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    elastos_identity::load_or_create_did(dir).unwrap();
    HomeKeyVault::unlock_with_kek(dir, Zeroizing::new(PHRASE.to_owned())).unwrap();
    let store = StandIn::default();
    store.belongs_to(dir);
    (home, store)
}

async fn post_as(
    dir: &Path,
    uri: &str,
    token: Option<&str>,
    body: Value,
    terminal: bool,
) -> (StatusCode, String) {
    let mut request = if terminal {
        axum::http::Request::builder().header("host", "localhost:61180")
    } else {
        test_browser_request("localhost:61180", "http://localhost:61180")
    }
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
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    if !status.is_success() && status != StatusCode::FORBIDDEN {
        // The terminal shows exactly what the page shows.
        assert!(is_displayable_home_lock_error(&text), "{text}");
    }
    (status, text)
}

async fn post(dir: &Path, uri: &str, token: &str, body: Value) -> (StatusCode, String) {
    post_as(dir, uri, Some(token), body, false).await
}

async fn ok(dir: &Path, uri: &str, token: &str, body: Value) -> Value {
    let (status, text) = post(dir, uri, token, body).await;
    assert_eq!(status, StatusCode::OK, "{uri}: {text}");
    serde_json::from_str(&text).unwrap()
}

fn phrase(text: &str) -> Value {
    json!({ "passphrase": text })
}

/// This owner signs in after Home was closed. The two tests at the end of this
/// file do it with a passkey.
fn signs_in(dir: &Path, owner: &TestPasskeyAuthority) {
    note_passkey(dir, &owner.session_id);
}

fn last_row(dir: &Path) -> (String, String, Option<String>) {
    crate::auth::verify_auth_audit_chain_ready(dir).unwrap();
    let state = crate::auth::load_auth_state(dir).unwrap();
    let row = state.audit.last().unwrap().clone();
    (row.event_type, row.reason, row.principal_id)
}

#[tokio::test]
async fn an_owner_chooses_the_store_and_signs_in_without_the_passphrase() {
    let (home, store) = home();
    let dir = home.path();
    let owner = passkey_authority(dir);
    let token = owner.home_token.as_str();
    let archive = HomeKeyVault::archive_key(dir).unwrap();

    let state = ok(dir, STORE, token, json!({})).await;
    assert_eq!(
        (&state["on"], &state["offered"]),
        (&json!(false), &json!(true))
    );
    assert_eq!(state["problem"], Value::Null);
    let place = state["place"].as_str().unwrap();
    assert!(place.starts_with("the ") && place.ends_with("this Home"));

    let (status, text) = post(dir, ON, token, phrase("not the passphrase")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{text}");
    assert_eq!(store.questions(), 0);
    let state = ok(dir, ON, token, phrase(PHRASE)).await;
    assert_eq!(state["on"], true);
    let owner_id = Some(owner.principal_id.clone());
    let (event, _, who) = last_row(dir);
    assert_eq!((&*event, who), ("auth.home.key_store_on", owner_id.clone()));

    // Lock Home holds off whoever sits at the page that locked it.
    ok(dir, LOCK, token, json!({})).await;
    let (status, text) = post(dir, OPEN, token, json!({})).await;
    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{text}");
    assert!(text.contains("Sign in again"), "{text}");
    assert!(!HomeKeyVault::is_unlocked(dir));
    let state = ok(dir, STORE, token, json!({})).await;
    assert_eq!(state["signed_in"], false);

    signs_in(dir, &owner);
    let state = ok(dir, STORE, token, json!({})).await;
    assert_eq!(state["signed_in"], true);
    let state = ok(dir, OPEN, token, json!({})).await;
    assert_eq!(state["locked"], false);
    assert!(HomeKeyVault::archive_key(dir).unwrap() == archive);
    let (event, how, who) = last_row(dir);
    assert_eq!((&*event, who), ("auth.home.unlocked", owner_id));
    assert_eq!(how, "home unlocked by the key store of its computer");
    // Asking again changes nothing.
    assert_eq!(ok(dir, OPEN, token, json!({})).await["locked"], false);
    HomeKeyVault::lock(dir);
}

#[tokio::test]
async fn only_an_owner_with_a_passkey_reaches_the_store() {
    let (home, store) = home();
    let dir = home.path();
    let owner = passkey_authority(dir);
    ok(dir, ON, &owner.home_token, phrase(PHRASE)).await;
    let guest = passkey_authority_with_name_role_credential(
        dir,
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
        "guest-key-store",
    );
    let grant =
        crate::auth::load_active_session_grant(dir, &owner.session_id, crate::auth::now_ts())
            .unwrap();
    let wallet = crate::auth::wallet_signin::tests::enabled_session_for_actor(dir, &grant);
    let wallet = super::issue_home_launch_token_for_auth_grant(dir, "home", &wallet).unwrap();
    HomeKeyVault::lock(dir);
    signs_in(dir, &owner);
    let asked = store.questions();
    for token in [
        None,
        Some("unsigned"),
        Some(&*guest.home_token),
        Some(&*wallet),
    ] {
        for (uri, body) in [
            (STORE, json!({})),
            (ON, phrase(PHRASE)),
            (OFF, phrase(PHRASE)),
            (OPEN, json!({})),
            (
                CHANGE,
                json!({ "passphrase": PHRASE, "new_passphrase": NEXT }),
            ),
        ] {
            let (status, text) = post_as(dir, uri, token, body, false).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {text}");
        }
    }
    assert_eq!(store.questions(), asked);
    assert!(!HomeKeyVault::is_unlocked(dir));
    assert_eq!(
        ok(dir, OPEN, &owner.home_token, json!({})).await["locked"],
        false
    );
    HomeKeyVault::lock(dir);
    // What Home refused to the wallet's owner took no try from them. They open
    // Home with the passphrase.
    let state = ok(dir, UNLOCK, &wallet, phrase(PHRASE)).await;
    assert_eq!(state["locked"], false);
    HomeKeyVault::lock(dir);
}

/// Every trouble has one sentence, the passphrase opens Home, and what Home can
/// repair with it is repaired.
#[tokio::test]
async fn the_passphrase_is_always_the_way_back() {
    let (home, store) = home();
    let dir = home.path();
    let owner = passkey_authority(dir);
    let token = owner.home_token.as_str();
    ok(dir, ON, token, phrase(PHRASE)).await;
    HomeKeyVault::lock(dir);
    signs_in(dir, &owner);
    store.trouble(Some(Trouble::Locked));
    let (status, text) = post(dir, OPEN, token, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(text, crate::home_key_store::LOCKED);
    assert!(!HomeKeyVault::is_unlocked(dir));
    assert_eq!(
        ok(dir, STORE, token, json!({})).await["problem"],
        crate::home_key_store::LOCKED
    );
    // The store is still locked, and Home opens.
    ok(dir, UNLOCK, token, phrase(PHRASE)).await;
    assert!(HomeKeyVault::is_unlocked(dir));

    // Home was updated: refused once, and one passphrase repairs it.
    store.trouble(None);
    store.program_was_updated();
    HomeKeyVault::lock(dir);
    signs_in(dir, &owner);
    let (status, text) = post(dir, OPEN, token, json!({})).await;
    assert_eq!(
        (status, &*text),
        (StatusCode::CONFLICT, crate::home_key_store::REFUSED)
    );
    ok(dir, UNLOCK, token, phrase(PHRASE)).await;
    assert_eq!(
        ok(dir, STORE, token, json!({})).await["problem"],
        Value::Null
    );
    HomeKeyVault::lock(dir);
    signs_in(dir, &owner);
    ok(dir, OPEN, token, json!({})).await;

    // Turned off while the store is locked: said so, and only the passphrase
    // opens Home.
    store.trouble(Some(Trouble::Locked));
    let state = ok(dir, OFF, token, phrase(PHRASE)).await;
    assert_eq!(state["on"], false);
    assert!(state["left_behind"]
        .as_str()
        .is_some_and(|text| text.contains("opens nothing any more")));
    assert_eq!(last_row(dir).0, "auth.home.key_store_off");
    store.trouble(None);
    HomeKeyVault::lock(dir);
    signs_in(dir, &owner);
    let (status, text) = post(dir, OPEN, token, json!({})).await;
    assert_eq!(
        (status, &*text),
        (StatusCode::CONFLICT, crate::home_key_slot::OFF)
    );
    HomeKeyVault::lock(dir);
}

#[tokio::test]
async fn guesses_at_every_door_count_together() {
    let (home, _store) = home();
    let dir = home.path();
    let owner = passkey_authority(dir);
    let token = owner.home_token.as_str();
    let wrong = "not the passphrase";
    // Nobody tries passphrases at the change without a yes with the passkey.
    let guess = |uri: &str, text: &str| {
        let mut body = phrase(text);
        if uri == CHANGE {
            let yes = super::issue_passkey_step_up_token_for_test(
                dir,
                token,
                super::HOME_CAPSULE_ID,
                crate::api::home_key_store_gateway::CHANGE,
                &json!({}),
            );
            body["new_passphrase"] = json!(NEXT);
            body["step_up_token"] = json!(yes.unwrap());
        }
        body
    };
    for uri in [ON, OFF, CHANGE, UNLOCK] {
        let (status, text) = post(dir, uri, token, guess(uri, wrong)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}: {text}");
    }
    for uri in [ON, OFF, CHANGE, UNLOCK] {
        let (status, text) = post(dir, uri, token, guess(uri, PHRASE)).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{uri}: {text}");
    }
    // The store takes no guess, so it stays a way in.
    let (status, _) = post(dir, OPEN, token, json!({})).await;
    assert_eq!(status, StatusCode::OK);
    HomeKeyVault::lock(dir);
}

/// Fifty letters of a keyboard that types every mark on its own are 150
/// characters. That can be the passphrase, so Home tries it.
#[tokio::test]
async fn a_passphrase_is_as_long_as_its_letters() {
    let (home, _store) = home();
    let dir = home.path();
    let owner = passkey_authority(dir);
    let token = owner.home_token.as_str();
    for (typed, wanted) in [
        ("a\u{302}\u{323}".repeat(50), StatusCode::UNAUTHORIZED),
        (
            "a\u{302}\u{323}".repeat(129),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let (status, text) = post(dir, ON, token, phrase(&typed)).await;
        assert_eq!(status, wanted, "{text}");
    }
    HomeKeyVault::lock(dir);
}

#[tokio::test]
async fn an_owner_changes_the_passphrase_with_the_old_one() {
    let (home, _store) = home();
    let dir = home.path();
    let owner = passkey_authority(dir);
    let token = owner.home_token.as_str();
    let archive = HomeKeyVault::archive_key(dir).unwrap();
    ok(dir, ON, token, phrase(PHRASE)).await;
    let both = |old: &str, new: &str| {
        let yes = super::issue_passkey_step_up_token_for_test(
            dir,
            token,
            super::HOME_CAPSULE_ID,
            crate::api::home_key_store_gateway::CHANGE,
            &json!({}),
        )
        .unwrap();
        json!({ "passphrase": old, "new_passphrase": new, "step_up_token": yes })
    };
    let (status, text) = post(dir, CHANGE, token, both(PHRASE, "too short")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
    let state = ok(dir, CHANGE, token, both(PHRASE, NEXT)).await;
    assert_eq!(state["locked"], false);
    assert_eq!(last_row(dir).0, "auth.home.passphrase_changed");
    assert!(HomeKeyVault::archive_key(dir).unwrap() == archive);
    // The store got the new key at once.
    HomeKeyVault::lock(dir);
    signs_in(dir, &owner);
    ok(dir, OPEN, token, json!({})).await;
    assert!(HomeKeyVault::archive_key(dir).unwrap() == archive);
    HomeKeyVault::lock(dir);
    // A closed Home does not change its passphrase.
    let (status, text) = post(dir, CHANGE, token, both(NEXT, PHRASE)).await;
    assert_eq!(status, StatusCode::LOCKED, "{text}");
    let unlock = |text: &str| HomeKeyVault::unlock_existing(dir, Zeroizing::new(text.into()), None);
    assert!(unlock(PHRASE).is_err());
    unlock(NEXT).unwrap();
    assert!(HomeKeyVault::archive_key(dir).unwrap() == archive);
    HomeKeyVault::lock(dir);
}

/// The owner forgot the passphrase, and the store still opens Home. The passkey
/// confirms, and Home has a passphrase that the owner knows.
#[tokio::test]
async fn a_forgotten_passphrase_is_replaced_while_home_is_open() {
    let (home, _store) = home();
    let dir = home.path();
    let owner = passkey_authority(dir);
    let token = owner.home_token.as_str();
    let archive = HomeKeyVault::archive_key(dir).unwrap();
    let new = |more: Value| {
        let mut body = json!({ "new_passphrase": NEXT });
        for (name, value) in more.as_object().unwrap() {
            body[name] = value.clone();
        }
        body
    };
    let approve = |operation: &str, intent: &Value| {
        super::issue_passkey_step_up_token_for_test(
            dir,
            token,
            super::HOME_CAPSULE_ID,
            operation,
            intent,
        )
        .unwrap()
    };
    let other = approve("home.something.else", &replace_intent());
    let other_words = approve(REPLACE, &json!({ "schema": "other" }));
    // A page cannot say that it is a terminal.
    for more in [
        json!({ "step_up_token": other }),
        json!({ "step_up_token": other_words }),
        json!({ "forgotten": true }),
    ] {
        let (status, text) = post(dir, CHANGE, token, new(more)).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{text}");
    }
    let confirmed = approve(REPLACE, &replace_intent());
    ok(
        dir,
        CHANGE,
        token,
        new(json!({ "step_up_token": confirmed })),
    )
    .await;
    assert!(HomeKeyVault::archive_key(dir).unwrap() == archive);
    HomeKeyVault::lock(dir);
    let unlock = |text: &str| HomeKeyVault::unlock_existing(dir, Zeroizing::new(text.into()), None);
    assert!(unlock(PHRASE).is_err());
    unlock(NEXT).unwrap();
    assert!(HomeKeyVault::archive_key(dir).unwrap() == archive);
    HomeKeyVault::lock(dir);
}

/// Each terminal command has its own fresh passkey approval.
#[tokio::test]
async fn an_approved_terminal_uses_the_same_doors() {
    let (home, _store) = home();
    let dir = home.path();
    let owner = passkey_authority(dir);
    let approve = |command| super::owner_key_command_grant(dir, &owner, command);
    let ask = async |uri: &'static str, token: &str, body: Value| {
        post_as(dir, uri, Some(token), body, true).await
    };
    let on = approve(KeyCommand::KeyStoreOn);
    let (status, text) = ask(ON, &on, phrase(PHRASE)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let token = approve(KeyCommand::UnlockByKeyStore);
    HomeKeyVault::lock(dir);
    // An approval from before the lock does not open Home again.
    let (status, text) = ask(OPEN, &token, json!({})).await;
    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{text}");
    note_passkey(dir, &token);
    let (status, text) = ask(OPEN, &token, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let new = json!({ "forgotten": true, "new_passphrase": NEXT });
    let (status, text) = ask(CHANGE, &approve(KeyCommand::ReplacePassphrase), new).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let both = json!({ "passphrase": NEXT, "new_passphrase": PHRASE });
    let (status, text) = ask(CHANGE, &approve(KeyCommand::ChangePassphrase), both).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text) = ask(OFF, &approve(KeyCommand::KeyStoreOff), phrase(PHRASE)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    HomeKeyVault::lock(dir);
}

/// The two files that a passphrase opens, as they are on the disk.
fn key_files(dir: &Path) -> [Option<Vec<u8>>; 2] {
    [
        "ElastOS/System/Auth/recovery-archive.key",
        "ElastOS/System/Auth/recovery-archive.key.enc",
    ]
    .map(|file| std::fs::read(dir.join(file)).ok())
}

/// The owner said yes to starting apps, or to another command about the keys.
/// Home keeps its passphrase, stays as it is, and no other door opens.
#[tokio::test]
async fn a_terminal_reaches_only_the_command_that_its_owner_approved() {
    let (home, _store) = home();
    let dir = home.path();
    let owner = passkey_authority(dir);
    let before = key_files(dir);
    assert!(before[1].is_some());
    let kits = |without_recovery_kit, recovery_kit_saved| KeyCommand::WrapKeys {
        without_recovery_kit,
        recovery_kit_saved,
    };
    let commands = [
        (KeyCommand::Lock, LOCK),
        (KeyCommand::Unlock, UNLOCK),
        (KeyCommand::UnlockByKeyStore, OPEN),
        (KeyCommand::KeyStoreStatus, STORE),
        (KeyCommand::KeyStoreOn, ON),
        (KeyCommand::KeyStoreOff, OFF),
        (KeyCommand::ChangePassphrase, CHANGE),
        (KeyCommand::ReplacePassphrase, CHANGE),
        (kits(true, false), WRAP),
    ];
    let general = super::owner_cli_home_launch_grant(dir, &owner);
    let mut grants = vec![(general, "")];
    for (command, own) in commands {
        grants.push((super::owner_key_command_grant(dir, &owner, command), own));
    }
    let doors = [
        (LOCK, json!({})),
        (UNLOCK, phrase(PHRASE)),
        (OPEN, json!({})),
        (STORE, json!({})),
        (ON, phrase(PHRASE)),
        (OFF, phrase(PHRASE)),
        (CHANGE, json!({ "forgotten": true, "new_passphrase": NEXT })),
        (
            CHANGE,
            json!({ "passphrase": PHRASE, "new_passphrase": NEXT }),
        ),
        (
            WRAP,
            json!({ "passphrase": NEXT, "without_recovery_kit": true }),
        ),
        ("/api/auth/home/later", json!({})),
        ("/api/auth/home/stay-locked", json!({})),
        ("/api/auth/home/open-by-itself", json!({})),
    ];
    for (grant, own) in &grants {
        for (door, body) in doors.iter().filter(|(door, _)| door != own) {
            let (status, text) = post_as(dir, door, Some(grant), body.clone(), true).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{own} at {door}: {text}");
        }
    }
    // The same door, and the owner read something else. Four tries a minute count.
    let grant = |command| super::owner_key_command_grant(dir, &owner, command);
    for (command, door, body) in [
        (
            KeyCommand::ChangePassphrase,
            CHANGE,
            json!({ "forgotten": true, "new_passphrase": NEXT }),
        ),
        (
            KeyCommand::ReplacePassphrase,
            CHANGE,
            json!({ "passphrase": PHRASE, "new_passphrase": NEXT }),
        ),
        (
            kits(false, false),
            WRAP,
            json!({ "passphrase": NEXT, "without_recovery_kit": true }),
        ),
        (
            kits(true, false),
            WRAP,
            json!({ "passphrase": NEXT, "recovery_kit_saved": true }),
        ),
    ] {
        let (status, text) = post_as(dir, door, Some(&grant(command)), body, true).await;
        let said = (status, text.as_str());
        assert_eq!(said, (StatusCode::FORBIDDEN, NOT_COVERED), "{command:?}");
    }
    assert!(HomeKeyVault::is_unlocked(dir));
    assert!(key_files(dir) == before);
    HomeKeyVault::lock(dir);
}

/// A page names all of where it comes from, and a terminal names nothing. What
/// says only a part of it is neither, and the passphrase stays as it is.
///
/// The front door and its look at the owner refuse here, before the passphrase
/// is looked at. That the code behind them asks the same question is held by
/// `one_question_decides_whether_a_terminal_asks`, not by this test.
#[tokio::test]
async fn a_caller_that_is_neither_page_nor_terminal_changes_no_passphrase() {
    let (home, _store) = home();
    let dir = home.path();
    let owner = passkey_authority(dir);
    let before = key_files(dir);
    let grant = super::owner_key_command_grant(dir, &owner, KeyCommand::ReplacePassphrase);
    let body = json!({ "forgotten": true, "new_passphrase": NEXT }).to_string();
    let referer = ("referer", "http://localhost:61180/home/");
    let site = ("sec-fetch-site", "same-origin");
    for token in [&owner.home_token, &grant] {
        for named in [&[referer][..], &[site], &[referer, site]] {
            let mut request = axum::http::Request::builder()
                .method("POST")
                .uri(CHANGE)
                .header("host", "localhost:61180")
                .header("content-type", "application/json")
                .header("x-elastos-home-token", token);
            for (name, value) in named {
                request = request.header(*name, *value);
            }
            let answer = gateway_router(test_state(dir))
                .oneshot(request.body(Body::from(body.clone())).unwrap())
                .await
                .unwrap();
            assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{named:?}");
        }
    }
    assert!(HomeKeyVault::is_unlocked(dir));
    assert!(key_files(dir) == before);
    HomeKeyVault::lock(dir);
}

/// An updated Home that has no passphrase yet gets none by a yes to something
/// else.
#[tokio::test]
async fn the_first_passphrase_needs_a_yes_of_its_own() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    elastos_identity::load_or_create_did(dir).unwrap();
    let owner = passkey_authority(dir);
    let plain = dir.join("ElastOS/System/Auth/recovery-archive.key");
    std::fs::create_dir_all(plain.parent().unwrap()).unwrap();
    let mut file = crate::auth_state_files::open_new_secret_file(&plain).unwrap();
    std::io::Write::write_all(&mut file, &[9; 32]).unwrap();
    let before = key_files(dir);
    let body = json!({ "passphrase": NEXT, "without_recovery_kit": true });
    for grant in [
        super::owner_cli_home_launch_grant(dir, &owner),
        super::owner_key_command_grant(dir, &owner, KeyCommand::Unlock),
    ] {
        let (status, text) = post_as(dir, WRAP, Some(&grant), body.clone(), true).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{text}");
    }
    assert!(key_files(dir) == before);
}

/// The whole way of a terminal. The owner reads what will happen to the
/// passphrase, and the yes does that once.
#[tokio::test]
async fn a_yes_to_a_new_passphrase_says_so_and_works_once() {
    let _table = cli_mint::mint_test_guard().await;
    let (home, _store) = home();
    let dir = home.path();
    let app = cli_mint::app(dir);
    let page = cli_mint::software_owner(dir).home_token;
    let ask = json!({
        "schema": "elastos.home.cli-mint.request/v1",
        "requester_secret": cli_mint::SECRET,
        "change": { "keys": "replace_passphrase" },
    });
    let (status, text) = cli_mint::post_json(&app, cli_mint::terminal_request(), ask).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let waiting = cli_mint::admin_post("/api/home/cli-mint/waiting", &page);
    let look = json!({ "schema": "elastos.home.cli-mint.waiting/v1", "shows_changes": true });
    let (_, text) = cli_mint::post_json(&app, waiting, look).await;
    let shown: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        shown["requests"][0]["summary"],
        "Set a new Home passphrase without the present one. The present one then no longer opens Home."
    );

    let change = json!({ "keys": "replace_passphrase" });
    let request = cli_mint::approved_change_at(&app, &page, 1, change).await;
    let (status, text) = cli_mint::claim(&app, &request, cli_mint::SECRET).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let grant = cli_mint::grant_text(&text);
    let set = async |new: &str| {
        let body = json!({ "forgotten": true, "new_passphrase": new });
        post_as(dir, CHANGE, Some(&grant), body, true).await
    };
    // What Home refuses does not use up the yes.
    let (status, text) = set("too short").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
    let (status, text) = set(NEXT).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text) = set("a third Home passphrase").await;
    assert_eq!((status, &*text), (StatusCode::FORBIDDEN, NOT_COVERED));
    HomeKeyVault::lock(dir);
    HomeKeyVault::unlock_existing(dir, Zeroizing::new(NEXT.into()), None).unwrap();
    HomeKeyVault::lock(dir);
}

/// The owner said yes at two terminals, and one of them has set a passphrase
/// since. The other one comes for its grant only now, and that passphrase stays.
#[tokio::test]
async fn a_passphrase_that_is_set_after_the_yes_stays() {
    let _table = cli_mint::mint_test_guard().await;
    let (home, _store) = home();
    let dir = home.path();
    let app = cli_mint::app(dir);
    let page = cli_mint::software_owner(dir).home_token;
    let change = || json!({ "keys": "replace_passphrase" });
    let late = cli_mint::approved_change_at(&app, &page, 1, change()).await;
    let first = cli_mint::approved_change_at(&app, &page, 2, change()).await;
    let sets = async |request: &str, new: &str| {
        let (status, text) = cli_mint::claim(&app, request, cli_mint::SECRET).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        let grant = cli_mint::grant_text(&text);
        let body = json!({ "forgotten": true, "new_passphrase": new });
        post_as(dir, CHANGE, Some(&grant), body, true).await
    };
    let (status, text) = sets(&first, NEXT).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text) = sets(&late, "a third Home passphrase").await;
    assert_eq!((status, &*text), (StatusCode::FORBIDDEN, NOT_COVERED));
    HomeKeyVault::lock(dir);
    HomeKeyVault::unlock_existing(dir, Zeroizing::new(NEXT.into()), None).unwrap();
    HomeKeyVault::lock(dir);
}

/// The owner signs in at Home's page with the passkey, used for the `count`th
/// time.
async fn signs_in_with_passkey(app: &axum::Router, count: u32) -> String {
    let page = |uri: &str| {
        test_browser_request("localhost:61180", "http://localhost:61180")
            .method("POST")
            .uri(uri)
    };
    let begin = page("/api/auth/passkey/authenticate/begin");
    let (status, text) = cli_mint::post_json(app, begin, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let begun: Value = serde_json::from_str(&text).unwrap();
    let challenge = begun["options"]["publicKey"]["challenge"].as_str().unwrap();
    let response = cli_mint::assertion_at(challenge, true, count);
    let body = json!({ "ceremony_id": begun["ceremony_id"], "response": response });
    let complete = page("/api/auth/passkey/authenticate/complete");
    let (status, text) = cli_mint::post_json(app, complete, body).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let signed_in: Value = serde_json::from_str(&text).unwrap();
    signed_in["home_token"].as_str().unwrap().to_owned()
}

/// Home closes and the owner signs in again within one second of the clock.
/// The new sign-in opens Home, and the one from before does not.
#[tokio::test]
async fn a_sign_in_right_after_home_closed_counts_and_the_one_before_does_not() {
    let (home, _store) = home();
    let dir = home.path();
    let app = cli_mint::app(dir);
    // The session of a program that ran before, from this very second.
    let mut before = cli_mint::software_owner(dir).home_token;
    ok(dir, ON, &before, phrase(PHRASE)).await;
    for count in 1..=3 {
        ok(dir, LOCK, &before, json!({})).await;
        let now = signs_in_with_passkey(&app, count).await;
        assert_eq!(ok(dir, STORE, &before, json!({})).await["signed_in"], false);
        let (status, text) = post(dir, OPEN, &before, json!({})).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{text}");
        assert_eq!(ok(dir, STORE, &now, json!({})).await["signed_in"], true);
        assert_eq!(ok(dir, OPEN, &now, json!({})).await["locked"], false);
        before = now;
    }
    HomeKeyVault::lock(dir);
}

/// The same for the command of a terminal. What counts is when the passkey
/// approved it, not when the terminal came for it.
#[tokio::test]
async fn a_command_approved_right_after_home_closed_counts_and_one_before_does_not() {
    let _table = cli_mint::mint_test_guard().await;
    let (home, _store) = home();
    let dir = home.path();
    let app = cli_mint::app(dir);
    let page = cli_mint::software_owner(dir).home_token;
    ok(dir, ON, &page, phrase(PHRASE)).await;
    let claimed = |request: String| {
        let app = app.clone();
        async move {
            let (status, text) = cli_mint::claim(&app, &request, cli_mint::SECRET).await;
            assert_eq!(status, StatusCode::OK, "{text}");
            cli_mint::grant_text(&text)
        }
    };
    let open = || json!({ "keys": "unlock_by_key_store" });
    for round in 0..2 {
        let before = cli_mint::approved_change_at(&app, &page, 2 * round + 1, open()).await;
        ok(dir, LOCK, &page, json!({})).await;
        let before = claimed(before).await;
        let (status, text) = post_as(dir, OPEN, Some(&before), json!({}), true).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{text}");
        let after = cli_mint::approved_change_at(&app, &page, 2 * round + 2, open()).await;
        let after = claimed(after).await;
        let (status, text) = post_as(dir, OPEN, Some(&after), json!({}), true).await;
        assert_eq!(status, StatusCode::OK, "{text}");
    }
    HomeKeyVault::lock(dir);
}

/// The default wallet of this Home waits: Wallet was closed when it was due.
async fn wallet_waits(state: &super::GatewayState, session: &str) {
    let dir = &state.data_dir;
    let grant =
        crate::auth::load_active_session_grant(dir, session, crate::auth::now_ts()).unwrap();
    super::provision_default_evm_wallet_on_enrollment(state, &grant).await;
    assert_eq!(last_row(dir).0, "wallet.managed.deferred");
}

/// The passphrase opened Home while Wallet was closed, and from then on the key
/// store opens it. The owner still gets their wallet.
#[tokio::test]
async fn the_wallet_that_waits_comes_also_when_the_key_store_opens_home() {
    use std::sync::atomic::Ordering::Relaxed;
    let (home, _store) = home();
    let dir = home.path();
    let owner = passkey_authority(dir);
    let (state, wallet) = super::wallet_chain_test_state_with_observer(dir).await;
    let accounts = async || wallet.provider.accounts.lock().await.len();
    ok(dir, ON, &owner.home_token, phrase(PHRASE)).await;
    wallet.provider.closed.store(true, Relaxed);
    wallet_waits(&state, &owner.session_id).await;
    HomeKeyVault::lock(dir);
    wallet.provider.closed.store(false, Relaxed);
    let app = gateway_router(state);
    let open = || cli_mint::admin_post(OPEN, &owner.home_token);
    // A refused unlock makes nothing.
    let (status, text) = cli_mint::post_json(&app, open(), json!({})).await;
    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{text}");
    assert_eq!(accounts().await, 0);
    signs_in(dir, &owner);
    for _ in 0..2 {
        let (status, text) = cli_mint::post_json(&app, open(), json!({})).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        assert_eq!(accounts().await, 2);
    }
    HomeKeyVault::lock(dir);
}

/// Home opened by itself, so its owner finds it open and unlocks nothing. The
/// wallet that waits comes when they sign in, and not to a locked Home.
#[tokio::test]
async fn the_wallet_that_waits_comes_when_the_owner_signs_in_to_an_open_home() {
    use std::sync::atomic::Ordering::Relaxed;
    let (home, _store) = home();
    let dir = home.path();
    cli_mint::software_owner(dir);
    let (state, wallet) = super::wallet_chain_test_state_with_observer(dir).await;
    let accounts = async || wallet.provider.accounts.lock().await.len();
    let app = gateway_router(state.clone());
    wallet.provider.closed.store(true, Relaxed);
    let first = signs_in_with_passkey(&app, 1).await;
    let first = super::decode_home_launch_token_payload_for_test(&first);
    wallet_waits(&state, first["session_id"].as_str().unwrap()).await;
    wallet.provider.closed.store(false, Relaxed);
    HomeKeyVault::lock(dir);
    signs_in_with_passkey(&app, 2).await;
    assert_eq!(accounts().await, 0);
    HomeKeyVault::unlock_existing(dir, Zeroizing::new(PHRASE.into()), None).unwrap();
    signs_in_with_passkey(&app, 3).await;
    assert_eq!(accounts().await, 2);
    HomeKeyVault::lock(dir);
}

/// The same for an owner who signs in with a wallet of their own.
#[tokio::test]
async fn the_wallet_that_waits_comes_also_when_the_owner_signs_in_with_a_wallet() {
    use crate::auth::wallet_signin::{tests as own_wallet, BeginResult};
    use std::sync::atomic::Ordering::Relaxed;
    let (home, _store) = home();
    let dir = home.path();
    let owner = passkey_authority(dir);
    let now = crate::auth::now_ts();
    let session = crate::auth::load_active_session_grant(dir, &owner.session_id, now).unwrap();
    own_wallet::enabled_session_for_actor(dir, &session);
    let (state, wallet) = super::wallet_chain_test_state_with_observer(dir).await;
    let accounts = async || wallet.provider.accounts.lock().await.len();
    wallet.provider.closed.store(true, Relaxed);
    wallet_waits(&state, &owner.session_id).await;
    wallet.provider.closed.store(false, Relaxed);
    let here = std::net::SocketAddr::from(([127, 0, 0, 1], 50_000));
    let app = gateway_router(state).layer(axum::Extension(axum::extract::ConnectInfo(here)));
    let signer = own_wallet::fixture();
    let page = async |step: &str, body: Value| {
        let request = test_browser_request("localhost:61180", "http://localhost:61180")
            .method("POST")
            .uri(format!("/api/auth/wallet/signin/{step}"));
        let (status, text) = cli_mint::post_json(&app, request, body).await;
        assert_eq!(status, StatusCode::OK, "{step}: {text}");
        serde_json::from_str::<Value>(&text).unwrap()
    };
    let signs_in = async || {
        let begin = json!({ "connector": "wallet-metamask", "address": signer.address,
            "chain_id": 20, "browser_secret": "1".repeat(64) });
        let begun: BeginResult = serde_json::from_value(page("begin", begin).await).unwrap();
        let done = own_wallet::completion(&signer, &begun);
        let done = json!({ "ceremony_id": done.ceremony_id, "browser_secret": done.browser_secret,
            "signature": done.signature, "signature_type": done.signature_type });
        let signed_in = page("complete", done).await;
        assert_eq!(signed_in["principal_id"], owner.principal_id);
    };
    HomeKeyVault::lock(dir);
    signs_in().await;
    assert_eq!(accounts().await, 0);
    HomeKeyVault::unlock_existing(dir, Zeroizing::new(PHRASE.into()), None).unwrap();
    for _ in 0..2 {
        signs_in().await;
        assert_eq!(accounts().await, 2);
    }
    HomeKeyVault::lock(dir);
}

/// Whoever opens System after the key store opened Home gets a new answer about
/// updates, as after the passphrase. A refused unlock ends no window.
#[tokio::test]
async fn whoever_opens_home_by_the_key_store_opens_system_anew() {
    use super::super::gateway_home_update::{update_check_cache, with_test_check_cache};
    with_test_check_cache(async {
        let (home, _store) = home();
        let dir = home.path();
        let owner = passkey_authority(dir);
        let token = owner.home_token.as_str();
        ok(dir, ON, token, phrase(PHRASE)).await;
        let cache = update_check_cache();
        let windows = async || cache.lock().await.windows_beside("before").0;
        for (door, body) in [(OPEN, json!({})), (UNLOCK, phrase(PHRASE))] {
            cache.lock().await.window_reads("before");
            HomeKeyVault::lock(dir);
            let (status, text) = post(dir, OPEN, token, json!({})).await;
            assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{text}");
            assert_eq!(windows().await, ["page:before"]);
            signs_in(dir, &owner);
            ok(dir, door, token, body).await;
            assert!(windows().await.is_empty(), "{door}");
        }
        HomeKeyVault::lock(dir);
    })
    .await;
}
