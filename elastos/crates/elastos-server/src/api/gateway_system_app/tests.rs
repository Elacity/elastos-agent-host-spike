//! What System gets to see, what it may change, and what is not in its list.
use super::*;
use crate::auth::RuntimePrincipalRole as Role;
use elastos_identity::{IdentityStore, StoredCredential};
use elastos_runtime::auth::{AuthSessionGrantV1, PasskeyWebAuthnBinding, ProofBinding};

struct Home {
    dir: tempfile::TempDir,
    state: GatewayState,
    picture: PictureParts,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        let state = super::super::gateway_tests::test_state(dir.path());
        let picture = PictureParts::default();
        Self {
            dir,
            state,
            picture,
        }
    }

    fn sign_in(&self, role: Role) -> HomeLaunchTokenContext {
        let now = crate::auth::now_ts();
        let digit = if role == Role::Guest { "1" } else { "2" };
        let id = format!("person:local:{digit}");
        let mut store = IdentityStore::new(self.dir.path()).unwrap();
        store.load().unwrap();
        store.add_credential(StoredCredential {
            credential_id: format!("system-app-{digit}"),
            public_key: format!("system-app-key-{digit}"),
            sign_count: 1,
            rp_id: "localhost".into(),
        });
        store.save().unwrap();
        let passkey = ProofBinding::passkey_webauthn(PasskeyWebAuthnBinding {
            credential_id: format!("system-app-{digit}"),
            public_key: format!("system-app-key-{digit}"),
            sign_count: 1,
            user_verified: true,
            origin: "http://localhost:61180".into(),
            rp_id: "localhost".into(),
            created_at: now,
            last_used_at: now,
            revoked_at: None,
        });
        let person = crate::auth::upsert_principal_for_binding_as_role(
            self.dir.path(),
            passkey,
            id.clone(),
            role,
            now,
        )
        .unwrap();
        let grant = AuthSessionGrantV1 {
            principal_did: None,
            schema: AuthSessionGrantV1::SCHEMA.into(),
            grant_id: format!("grant:{digit}"),
            session_id: format!("auth:{digit}"),
            principal_id: id,
            proof_binding_id: person.proof_binding_id,
            issued_at: now,
            expires_at: now + 600,
            apps: vec!["system".into(), "home".into()],
        };
        crate::auth::store_session_grant(self.dir.path(), grant.clone()).unwrap();
        self.open_system(&grant)
    }

    /// The same person, who now signs in with a wallet of theirs.
    fn sign_in_by_wallet(&self, person: &HomeLaunchTokenContext) -> HomeLaunchTokenContext {
        let (dir, now) = (self.dir.path(), crate::auth::now_ts());
        let grant = crate::auth::load_active_session_grant(dir, person.session_id(), now).unwrap();
        let grant = crate::auth::wallet_signin::tests::enabled_session_for_actor(dir, &grant);
        assert_eq!(grant.principal_id, person.principal_id());
        assert_ne!(Some(&*grant.proof_binding_id), person.proof_binding_id());
        self.open_system(&grant)
    }

    fn open_system(&self, grant: &AuthSessionGrantV1) -> HomeLaunchTokenContext {
        let token =
            super::super::issue_home_launch_token_for_auth_grant(self.dir.path(), "system", grant)
                .unwrap();
        super::super::gateway_home_token::require_carried_home_launch_token(
            self.dir.path(),
            &token,
            &["system"],
        )
        .unwrap()
        .context
    }

    async fn ask(&self, person: &HomeLaunchTokenContext, op: &str, request: Value) -> Value {
        let call = SystemCall::read(op, &request).expect("a call of the list");
        answer(&self.state, person, &self.picture, &call).await
    }

    async fn number(&self, person: &HomeLaunchTokenContext) -> Value {
        let token = super::super::issue_home_launch_token_with_context(
            self.dir.path(),
            SYSTEM_CAPSULE_ID,
            person,
        )
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("host", HeaderValue::from_static("localhost"));
        headers.insert("origin", HeaderValue::from_static("null"));
        headers.insert(
            "x-elastos-home-token",
            HeaderValue::from_str(&token).unwrap(),
        );
        let page = super::super::gateway_home_number::read(State(self.state.clone()), headers);
        read(page.await).await.unwrap()
    }
}

fn fields(value: &Value) -> Vec<&str> {
    let object = value.as_object().unwrap();
    object.keys().map(String::as_str).collect()
}

#[test]
fn only_the_listed_calls_exist_and_none_of_them_names_a_person() {
    for (operation, request) in [
        ("look", json!({"home": null})),
        ("look", json!({"parts": {"from": 0, "max": 50}})),
        (
            "look",
            json!({"plan": {"id": "provider:did", "operation": "get"}}),
        ),
        ("change", json!({"view": {"id": "home-gui"}})),
        ("change", json!({"no_picture": null})),
        ("change", json!({"agent": {"id": "a", "on": true}})),
    ] {
        assert!(SystemCall::read(operation, &request).is_some(), "{request}");
    }
    for (operation, request) in [
        // A look that changes something, and the other way round.
        ("look", json!({"view": {"id": "home-gui"}})),
        ("change", json!({"home": null})),
        ("other", json!({"home": null})),
        // The careful steps are Home's own.
        ("change", json!({"passkey": {"add": true}})),
        ("change", json!({"recovery": {"export": true}})),
        ("change", json!({"update": {"apply": true}})),
        ("change", json!({"channel": {"channel": "canary"}})),
        ("change", json!({"start_agent": {"id": "a"}})),
        ("change", json!({"allow_agents": null})),
        ("change", json!({"model_key": {"key": "k"}})),
        ("change", json!({"web": {"on": true}})),
        // Nobody else's Home, and nothing that Home does not know.
        (
            "look",
            json!({"part": {"id": "a", "principal_id": "person:other"}}),
        ),
        ("change", json!({"view": {"id": "a", "token": "t"}})),
        (
            "change",
            json!({"checks": {"on": true, "step_up_token": "t"}}),
        ),
        ("look", json!({})),
        ("look", json!({"home": null, "views": null})),
        ("look", json!("text")),
    ] {
        assert!(SystemCall::read(operation, &request).is_none(), "{request}");
    }
}

#[tokio::test]
async fn an_owner_sees_their_home_and_no_address_token_or_place() {
    let home = Home::new();
    let owner = home.sign_in(Role::Admin);
    let seen = home.ask(&owner, "look", json!({"home": null})).await;
    assert_eq!(seen["status"], "ok", "{seen}");
    let data = &seen["data"];
    let mut names = fields(data);
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "agents",
            "appearance",
            "background",
            "community",
            "connection",
            "device",
            "guests",
            "kit",
            "not_covered",
            "opens_by_itself",
            "passphrase",
            "presence",
            "source",
            "storage",
            "update",
            "you"
        ]
    );
    assert_eq!(data["you"]["role"], "admin");
    assert_eq!(data["opens_by_itself"], false);
    assert_eq!(data["not_covered"], "");
    assert_eq!(data["guests"]["can_change"], true);
    assert_eq!(data["background"]["picture"], false);
    // The list of accounts names people as they named themselves.
    assert_eq!(data["you"]["people"][0]["me"], true, "{data}");
    assert_eq!(data["you"]["people"][0]["admin"], true);
    assert_eq!(data["connection"]["now"], "built_in", "{data}");
    assert_eq!(data["agents"], crate::agents::build_allows());
    assert_eq!(data["device"]["numbers"], false);
    assert_eq!(data["device"]["number_section"], "off");
    let device = data["device"]["id"].as_str().unwrap();
    assert!(!device.is_empty());
    let said = seen.to_string();
    let place = home.dir.path().display().to_string();
    for hidden in [
        "home_token",
        "/api/",
        "/apps/",
        "person:local",
        "grant:",
        "auth:",
        &place,
    ] {
        assert!(!said.contains(hidden), "{hidden} in {said}");
    }
}

#[tokio::test]
async fn contrast_and_background_checks_are_kept_for_the_person() {
    let home = Home::new();
    let owner = home.sign_in(Role::Admin);
    let change = json!({"contrast": {"on": true, "strength": 35}});
    let saved = home.ask(&owner, "change", change).await;
    let expected = json!({"picture": false, "name": null, "contrast": true, "strength": 35});
    assert_eq!(saved["data"], expected, "{saved}");
    let seen = home.ask(&owner, "look", json!({"home": null})).await;
    assert_eq!(seen["data"]["background"], expected);
    // More than the page allows becomes the most that it allows.
    let change = json!({"contrast": {"on": true, "strength": 100}});
    let saved = home.ask(&owner, "change", change).await;
    assert_eq!(saved["data"]["strength"], 80, "{saved}");
    let saved = home
        .ask(&owner, "change", json!({"checks": {"on": false}}))
        .await;
    assert_eq!(saved["data"]["on"], false, "{saved}");
}

/// Home's open page learns of a change from Home, not from the app.
#[tokio::test]
async fn an_open_home_can_tell_that_its_look_or_view_was_changed() {
    let home = Home::new();
    // The Terminal is a view of a Home in developer mode.
    std::fs::write(
        home.dir.path().join("config.toml"),
        "developer_mode = true\ndev_mode = true\n",
    )
    .unwrap();
    let page = Some("<!doctype html>");
    super::super::gateway_tests::write_test_browser_capsule(
        home.dir.path(),
        "home-cli",
        "shell",
        "Home CLI",
        page,
    );
    super::super::gateway_tests::write_test_view_capsule(home.dir.path(), "home-desk", "Desktop");
    let owner = home.sign_in(Role::Admin);
    let look =
        || super::super::gateway_home_system::home_look_realtime_signature(home.dir.path(), &owner);
    let before = look();
    assert_eq!(look(), before);
    let change = json!({"contrast": {"on": true, "strength": 35}});
    let said = home.ask(&owner, "change", change).await;
    assert_eq!(said["status"], "ok", "{said}");
    let contrast = look();
    assert_ne!(contrast, before);
    let mut seen = contrast;
    for view in ["home-desk", "home-cli", "home-desk"] {
        let change = json!({"view": {"id": view}});
        let said = home.ask(&owner, "change", change).await;
        assert_eq!(said["status"], "ok", "{view}: {said}");
        assert_ne!(look(), seen, "{view}");
        seen = look();
    }
}

/// A PNG of one point, with room behind it so that it takes several parts.
fn png(length: usize) -> Vec<u8> {
    let mut bytes = base64::engine::general_purpose::STANDARD
        .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")
        .unwrap();
    bytes.resize(length.max(bytes.len()), 0);
    bytes
}

fn part(whole: &[u8], from: usize, length: usize) -> Value {
    let piece = &whole[from..whole.len().min(from + length)];
    let data = base64::engine::general_purpose::STANDARD.encode(piece);
    json!({"picture": {"kind": "image/png", "total": whole.len(), "from": from, "data": data}})
}

#[tokio::test]
async fn a_background_picture_comes_in_parts_and_appears_whole_or_not_at_all() {
    let home = Home::new();
    let owner = home.sign_in(Role::Admin);
    let whole = png(400_000);
    let set = async || {
        let seen = home.ask(&owner, "look", json!({"home": null})).await;
        seen["data"]["background"]["picture"].as_bool().unwrap()
    };
    let first = home
        .ask(&owner, "change", part(&whole, 0, MOST_PICTURE_PART))
        .await;
    assert_eq!(first["data"]["here"], MOST_PICTURE_PART, "{first}");
    assert!(!set().await);
    // A part that leaves a gap ends this picture; the next one starts anew.
    let gap = home.ask(&owner, "change", part(&whole, 300_000, 100)).await;
    assert_eq!(gap["code"], "picture", "{gap}");
    let late = home
        .ask(&owner, "change", part(&whole, MOST_PICTURE_PART, 100))
        .await;
    assert_eq!(late["code"], "picture", "{late}");
    assert!(!set().await);
    for from in (0..whole.len()).step_by(MOST_PICTURE_PART) {
        let said = home
            .ask(&owner, "change", part(&whole, from, MOST_PICTURE_PART))
            .await;
        assert_eq!(said["status"], "ok", "{said}");
    }
    assert!(set().await);
    assert!(home.picture.lock().unwrap().is_empty());
    // Home's page shows it under a name, and the app never has its bytes.
    let seen = home.ask(&owner, "look", json!({"home": null})).await;
    let name = seen["data"]["background"]["name"].as_str().unwrap();
    assert!(
        name.strip_prefix(BACKGROUND)
            .is_some_and(|version| !version.is_empty()),
        "{name}"
    );
    let shown = super::super::gateway_home_system::background_picture(home.dir.path(), &owner);
    assert_eq!(shown.unwrap().unwrap(), whole);
    let gone = home
        .ask(&owner, "change", json!({"no_picture": null}))
        .await;
    assert_eq!(gone["data"]["picture"], false, "{gone}");
    // What is no picture, too much, or more than was said, is refused.
    let mut svg = part(&whole, 0, 100);
    svg["picture"]["kind"] = json!("image/svg+xml");
    let mut large = part(&whole, 0, 100);
    large["picture"]["total"] = json!(MOST_PICTURE + 1);
    let mut short = part(&whole, 0, 100);
    short["picture"]["total"] = json!(50);
    for wrong in [svg, large, short] {
        let said = home.ask(&owner, "change", wrong).await;
        assert_eq!(said["code"], "picture", "{said}");
        assert!(home.picture.lock().unwrap().is_empty());
    }
    assert!(!set().await);
}

#[tokio::test]
async fn a_guest_looks_but_changes_nothing_that_is_the_homes() {
    let home = Home::new();
    home.sign_in(Role::Admin);
    let guest = home.sign_in(Role::Guest);
    let seen = home.ask(&guest, "look", json!({"home": null})).await;
    assert_eq!(seen["data"]["you"]["role"], "guest", "{seen}");
    assert_eq!(seen["data"]["device"]["number_section"], "hidden");
    let number = home.number(&guest).await;
    assert_eq!(number["section"], seen["data"]["device"]["number_section"]);
    assert_eq!(number["passkey"], false);
    assert_eq!(seen["data"]["guests"]["can_change"], false);
    let models = home.ask(&guest, "look", json!({"models": null})).await;
    assert_eq!(models["data"]["hosted"], Value::Null, "{models}");
    assert_eq!(models["data"]["can_change"], false);
    let agents = home.ask(&guest, "look", json!({"agents": null})).await;
    assert_eq!(agents["data"]["agents"], json!([]), "{agents}");
    for change in [
        json!({"community": {"joined": false}}),
        json!({"checks": {"on": false}}),
        json!({"stop_sharing": {"id": "local:provider:model"}}),
    ] {
        let said = home.ask(&guest, "change", change.clone()).await;
        assert_eq!(said["code"], "not_allowed", "{change}: {said}");
        assert_eq!(
            said["message"],
            "Only an admin of this Home can change this."
        );
    }
    // How their own Home looks is theirs.
    let own = json!({"contrast": {"on": true, "strength": 10}});
    assert_eq!(home.ask(&guest, "change", own).await["status"], "ok");
}

/// Some changes need a sign-in with a passkey. An admin without one is told so,
/// and is not told that they are no admin.
#[tokio::test]
async fn an_admin_who_signed_in_with_a_wallet_is_asked_for_a_passkey() {
    let home = Home::new();
    let owner = home.sign_in_by_wallet(&home.sign_in(Role::Admin));
    let seen = home.ask(&owner, "look", json!({"home": null})).await;
    assert_eq!(seen["data"]["you"]["role"], "admin", "{seen}");
    assert_eq!(seen["data"]["device"]["number_section"], "off");
    let number = home.number(&owner).await;
    assert_eq!(number["section"], seen["data"]["device"]["number_section"]);
    assert_eq!(number["passkey"], true);
    assert!(number["switch"].is_null());
    for change in [
        json!({"community": {"joined": false}}),
        json!({"checks": {"on": false}}),
        json!({"stop_sharing": {"id": "local:provider:model"}}),
    ] {
        let said = home.ask(&owner, "change", change.clone()).await;
        assert_eq!(said["code"], "passkey", "{change}: {said}");
        assert_eq!(
            said["message"],
            "This needs your passkey. Sign in to Home with a passkey, then try again."
        );
    }
    // How their own Home looks needs none.
    let own = json!({"contrast": {"on": true, "strength": 10}});
    assert_eq!(home.ask(&owner, "change", own).await["status"], "ok");
}

#[tokio::test]
async fn the_number_section_distinguishes_a_bad_setting_from_off() {
    let home = Home::new();
    let owner = home.sign_in(Role::Admin);
    let (_, own) = elastos_identity::load_existing_did(home.dir.path()).unwrap();
    let (_, other) = elastos_identity::derive_did(&[42; 32]);
    for (value, section) in [
        ("here", "here"),
        (own.as_str(), "here"),
        (other.as_str(), "home"),
        ("connection", "connection"),
        ("invalid", "unread"),
        ("off", "off"),
    ] {
        std::fs::write(
            home.dir.path().join("config.toml"),
            format!("elastos_numbers = {value:?}"),
        )
        .unwrap();
        let seen = home.ask(&owner, "look", json!({"home": null})).await;
        assert_eq!(seen["data"]["device"]["number_section"], section, "{seen}");
        let number = home.number(&owner).await;
        assert_eq!(number["section"], section);
        if section == "unread" {
            assert_eq!(number["on"], false);
            assert_eq!(number["switch"]["now"], "?");
            assert!(number["problem"]
                .as_str()
                .is_some_and(|why| !why.is_empty()));
        }
    }
}

#[tokio::test]
async fn a_release_without_people_has_no_connection_for_either_admin_sign_in() {
    let home = Home::new();
    std::fs::write(
        home.dir.path().join("components.json"),
        r#"{"left_out":["people"]}"#,
    )
    .unwrap();
    let owner = home.sign_in(Role::Admin);
    let wallet = home.sign_in_by_wallet(&owner);
    for (how, person) in [("passkey", &owner), ("wallet", &wallet)] {
        let seen = home.ask(person, "look", json!({"home": null})).await;
        assert_eq!(seen["data"]["you"]["role"], "admin", "{how}");
        assert_eq!(
            seen["data"]["connection"],
            json!({"now": "unavailable"}),
            "{how}"
        );
    }
}

#[tokio::test]
async fn a_person_is_told_how_many_passkeys_they_have_however_they_signed_in() {
    let home = Home::new();
    let owner = home.sign_in(Role::Admin);
    let guest = home.sign_in(Role::Guest);
    let by_wallet = home.sign_in_by_wallet(&owner);
    // An admin also learns how many accounts there are, a guest only of theirs.
    for (who, person, accounts) in [
        ("owner", &owner, 2),
        ("owner by wallet", &by_wallet, 2),
        ("guest", &guest, 1),
    ] {
        let seen = home.ask(person, "look", json!({"home": null})).await;
        let you = &seen["data"]["you"];
        // Only the owner chooses the connection, and only they have agents.
        let connection = &seen["data"]["connection"]["now"];
        let known = match who {
            "owner" => json!("built_in"),
            "guest" => json!(null),
            _ => json!("passkey"),
        };
        assert_eq!(connection, &known, "{who}");
        if who == "guest" {
            assert_eq!(seen["data"]["agents"], false);
        }
        assert_eq!(you["passkeys"], 1, "{who}: {you}");
        assert_eq!(you["accounts"], accounts, "{who}: {you}");
        let people = you["people"].as_array().unwrap();
        assert_eq!(people.len(), accounts, "{who}: {you}");
        let me: Vec<_> = people.iter().filter(|one| one["me"] == true).collect();
        assert_eq!(me.len(), 1, "{who}: {you}");
        assert_eq!(me[0]["admin"], who != "guest", "{who}: {you}");
    }
}

/// A visitor of a Home that is run for others can look and changes nothing.
#[tokio::test]
async fn a_visitor_changes_nothing_at_all() {
    let home = Home::new();
    crate::host_trust::seed_for_test(home.dir.path(), true);
    let visitor = home.sign_in(Role::Guest);
    let own = json!({"contrast": {"on": true, "strength": 10}});
    let said = home.ask(&visitor, "change", own).await;
    assert_eq!(said["code"], "not_allowed", "{said}");
    assert_eq!(said["message"], "Guests cannot save on this Home.");
    let seen = home.ask(&visitor, "look", json!({"home": null})).await;
    assert_eq!(seen["data"]["background"]["contrast"], false, "{seen}");
}

#[tokio::test]
async fn an_ended_sign_in_gets_nothing() {
    let home = Home::new();
    let owner = home.sign_in(Role::Admin);
    let (dir, now) = (home.dir.path(), crate::auth::now_ts());
    crate::auth::revoke_session_grant(dir, owner.session_id(), now).unwrap();
    for (op, request) in [
        ("look", json!({"home": null})),
        ("change", json!({"no_picture": null})),
    ] {
        let said = home.ask(&owner, op, request).await;
        assert_eq!(said["status"], "error", "{said}");
        assert_eq!(said["data"], Value::Null);
    }
}

#[tokio::test]
async fn home_views_are_listed_and_an_unknown_one_is_refused() {
    let home = Home::new();
    let owner = home.sign_in(Role::Admin);
    let seen = home.ask(&owner, "look", json!({"views": null})).await;
    let views = seen["data"]["views"].as_array().unwrap();
    assert!(!views.is_empty(), "{seen}");
    assert!(views.iter().all(|view| view["id"] != "home"));
    let said = home
        .ask(&owner, "change", json!({"view": {"id": "library"}}))
        .await;
    assert_eq!(said["status"], "error", "{said}");
    let again = home.ask(&owner, "look", json!({"views": null})).await;
    assert_eq!(again["data"]["active"], seen["data"]["active"]);
}

#[test]
fn the_kit_is_one_word_in_the_order_that_matters_most() {
    let identity = |status: &str| {
        json!({"profile_readiness":
            {"schema": "elastos.profile.readiness/v1", "status": status}})
    };
    let state =
        |status: &str, kit: Value| text(&recovery_kit(&identity(status), Some(&kit))["state"]);
    let saved = json!({"recovery_configured": true, "recovery_download_available": true});
    let with = |action: &str| {
        let mut kit = saved.clone();
        kit["required_actions"] = json!([action]);
        kit
    };
    assert_eq!(state("ready", saved.clone()), "saved");
    assert_eq!(state("setup_required", saved.clone()), "setup");
    assert_eq!(
        state("ready", with("download_recovery_kit_with_profile")),
        "profile"
    );
    assert_eq!(
        state("ready", with("download_recovery_kit_with_wallet_keys")),
        "outdated"
    );
    let mut unlisted = with("download_recovery_kit_with_wallet_keys");
    (unlisted["required_actions"].as_array_mut().unwrap())
        .push(json!("name_wallet_keys_of_recovery_kit"));
    assert_eq!(state("ready", unlisted), "unlisted");
    for action in [
        "finish_interrupted_principal_root_migration",
        "migrate_declared_plaintext_objects",
        "check_wallet_keys",
    ] {
        assert_eq!(state("ready", with(action)), "attention", "{action}");
    }
    assert_eq!(
        state("ready", json!({"objects_needing_attention_count": 2})),
        "attention"
    );
    assert_eq!(
        state("ready", json!({"recovery_configured": true})),
        "again"
    );
    assert_eq!(
        state("ready", json!({"protection_configured": true})),
        "verify"
    );
    assert_eq!(state("ready", json!({})), "none");
    // A kit that is not all in comes before a first Profile, whatever else waits.
    let unfinished = json!({"required_actions": ["finish_recovery_import"]});
    for readiness in ["ready", "setup_required"] {
        assert_eq!(state(readiness, unfinished.clone()), "unfinished");
    }
    let kit = |fields: Value| recovery_kit(&identity("setup_required"), Some(&fields));
    let lost = kit(json!({"required_actions": ["recover_profile_from_kit"]}));
    assert_eq!(
        (&lost["state"], &lost["lost"]),
        (&json!("lost"), &json!(true))
    );
    let both = kit(json!({"required_actions":
        ["finish_recovery_import", "recover_profile_from_kit"]}));
    assert_eq!(
        (&both["state"], &both["lost"]),
        (&json!("unfinished"), &json!(true))
    );
    assert_eq!(
        state("ready", with("download_complete_recovery_kit")),
        "incomplete"
    );
    // What Home could not check is never said to be in order.
    assert_eq!(
        recovery_kit(&identity("ready"), None)["state"],
        "unavailable"
    );
    assert_eq!(
        recovery_kit(&json!({}), Some(&saved))["state"],
        "unavailable"
    );
    assert_eq!(passphrase(None), "unknown");
    assert_eq!(
        passphrase(Some(&json!({"kek_backend": "new-kind"}))),
        "unknown"
    );
    assert_eq!(
        passphrase(Some(&json!({"kek_backend": "legacy-plaintext"}))),
        "not_set"
    );
}

#[test]
fn nobody_who_has_not_chosen_is_shown_as_hidden() {
    let mode = |state: Value| text(&presence(&json!({"community_presence": state}))["mode"]);
    assert_eq!(mode(json!("refused")), "hidden");
    assert_eq!(mode(json!("always")), "always");
    for undecided in [json!("requested"), json!("later"), Value::Null] {
        assert_eq!(mode(undecided), "");
    }
}

#[test]
fn thousands_of_parts_come_a_page_at_a_time() {
    let rows: Vec<_> = (0..5_000)
        .map(|n| {
            let kind = if n % 2 == 0 { "capsule" } else { "provider" };
            json!({"id": format!("{kind}:part-{n:04}"), "name": format!("part-{n:04}"),
                "kind": kind, "state": "running", "secret_path": "/home/person"})
        })
        .collect();
    let data = json!({"capsules": rows});
    let first = parts(&data, 0, 10_000, "");
    assert_eq!(first["total"], 5_000);
    assert_eq!(first["parts"].as_array().unwrap().len(), MOST_ROWS);
    assert_eq!(first["parts"][0]["service"], false);
    assert!(serde_json::to_vec(&first).unwrap().len() < 200 * 1024);
    assert!(!first.to_string().contains("/home/person"));
    let last = parts(&data, 4_990, 200, "");
    assert_eq!(last["parts"].as_array().unwrap().len(), 10);
    assert_eq!(last["parts"][9]["name"], "part-4999");
    let past = parts(&data, 9_000, 200, "");
    assert_eq!(past["parts"], json!([]));
    let found = parts(&data, 0, 200, " PART-0042 ");
    assert_eq!(
        (&found["total"], &found["parts"][0]["name"]),
        (&json!(1), &json!("part-0042"))
    );
}

fn plan() -> Value {
    json!({"schema": "elastos.inspect.gate-preview/v1", "dispatch": false,
        "execution": {"mode": "preview_only", "can_dispatch": false, "can_mutate": false},
        "capabilities": [{"resource": "localhost://chain/x", "actions": ["read"]}],
        "audit_events": ["asked"]})
}

#[test]
fn a_preview_that_could_do_more_than_show_is_refused() {
    assert_eq!(plan_detail(&plan()).unwrap()["log"], json!(["asked"]));
    for (field, value) in [
        ("/schema", json!("other")),
        ("/dispatch", json!(true)),
        ("/execution/mode", json!("run")),
        ("/execution/can_dispatch", json!(true)),
        ("/execution/can_mutate", json!(true)),
    ] {
        let mut wrong = plan();
        *wrong.pointer_mut(field).unwrap() = value;
        assert!(plan_detail(&wrong).is_err(), "{field}");
    }
}

#[test]
fn an_approval_is_asked_only_for_exactly_what_the_person_chose() {
    let asked = json!({"status": "pending", "request_id": "r-1", "id": "provider:chain",
        "operation": "stop", "plan": plan(), "request_binding": {
            "schema": "elastos.esp.request-binding/v1", "request_id": "r-1",
            "capsule": "provider:chain", "interface": null, "method": "stop",
            "principal": "p", "resources": ["localhost://chain/x"], "sha256": "ab",
            "bytes": 2, "truncated": false, "preview": {}}});
    let ok = |asked: &Value| approval_is_asked(asked, "provider:chain", "stop").is_ok();
    assert!(ok(&asked));
    for (field, value) in [
        ("/status", json!("approved")),
        ("/id", json!("provider:wallet")),
        ("/operation", json!("start")),
        ("/plan/execution/can_mutate", json!(true)),
        ("/request_binding/schema", json!("other")),
        ("/request_binding/request_id", json!("r-2")),
        ("/request_binding/capsule", json!("provider:wallet")),
        ("/request_binding/interface", json!("i")),
        ("/request_binding/method", json!("start")),
        ("/request_binding/principal", json!("")),
        ("/request_binding/resources", json!(["localhost://chain/y"])),
        ("/request_binding/sha256", json!("")),
        ("/request_binding/bytes", json!(3)),
        ("/request_binding/truncated", json!(true)),
        ("/request_binding/preview", json!({"more": 1})),
    ] {
        let mut wrong = asked.clone();
        *wrong.pointer_mut(field).unwrap() = value;
        assert!(!ok(&wrong), "{field}");
    }
}

#[test]
fn only_a_running_service_has_operations_to_ask_for() {
    let part = json!({"id": "provider:chain-provider", "name": "chain-provider",
        "kind": "provider", "manifest": {"role": "provider", "provides": "elastos://chain/*"},
        "authority": {"capabilities": [{"resource": "r", "operations": ["stop", "start", "stop"]}]},
        "trust_evidence": {"verified": false}});
    let all = |state: &str| json!({"capsules": [{"id": "provider:chain", "kind": "provider", "state": state}]});
    let runs = part_detail(&part, &all("running"));
    assert_eq!(runs["operations"], json!(["start", "stop"]));
    assert_eq!(runs["name"], "chain");
    assert_eq!(runs["checked"], false);
    let stopped = part_detail(&part, &all("stopped"));
    assert_eq!(stopped["operations"], json!([]));
    let mut app = part.clone();
    app["manifest"]["role"] = json!("app");
    assert_eq!(part_detail(&app, &all("running"))["operations"], json!([]));
}

#[test]
fn a_chain_says_where_it_runs_and_how_far_it_is() {
    let state = chain_state(
        "esc",
        Some(&json!({"block_number_hex": "0x10"})),
        Some(&json!({"state": "managed_local", "control_available": true})),
    );
    let expected = json!({"id": "esc", "online": true, "block": 16,
        "place": "managed_local", "can_control": true});
    assert_eq!(state, expected);
    let unknown = chain_state("esc", None, Some(&json!({"state": "somewhere_new"})));
    assert_eq!(unknown["place"], "unavailable");
    let gone = chain_state("esc", None, None);
    assert_eq!(
        (&gone["online"], &gone["can_control"]),
        (&json!(false), &json!(false))
    );
}

#[test]
fn no_refusal_uses_a_word_that_people_do_not_know() {
    let look = SystemCall::Look(Look::Home);
    let change = SystemCall::Change(Change::Agent {
        id: "a".into(),
        on: true,
    });
    for (status, said) in [
        (403, "admin passkey required"),
        (403, "passkey step-up required"),
        (500, "Carrier network failed: did:key:z /home/person/secret"),
        (409, "Community is unavailable on this Home."),
        (
            409,
            r#"{"code":"agent_stopping","reason":"This agent is stopping."}"#,
        ),
    ] {
        for (call, admin) in [
            (&look, false),
            (&look, true),
            (&change, false),
            (&change, true),
        ] {
            let refused = Refused::new(StatusCode::from_u16(status).unwrap(), said);
            let shown = refused.for_a_person(call, admin)["message"]
                .as_str()
                .unwrap()
                .to_lowercase();
            for word in [
                "carrier", "network", "internet", "did:", "/home/", "step-up",
            ] {
                assert!(!shown.contains(word), "{shown}");
            }
        }
    }
}

#[test]
fn how_an_update_ended_stands_only_beside_its_own_release() {
    let card = |phase: &str, ended: &str, offered: &str, approved: Value| {
        let mut all = json!({
            "configured": true, "available": !offered.is_empty(), "new_version": "3.2.0",
            "release_cid": offered, "message": "An update is available.",
            "controller": {"id": "u1", "phase": phase, "new_version": ended, "message": "It ended."},
        });
        all["last_approved"] = approved;
        let card = update(&all);
        (text(&card["phase"]), text(&card["said"]))
    };
    let own = json!({"id": "u1", "release_cid": "r1"});
    let stands = ("failed".to_string(), "It ended.".to_string());
    let over = (String::new(), String::new());
    assert_eq!(card("failed", "3.2.0", "r1", own.clone()), stands);
    assert_eq!(card("failed", "3.2.0", "", own.clone()), stands);
    for (what, now) in [
        (
            "another version",
            card("failed", "3.1.0", "r1", own.clone()),
        ),
        (
            "another release of the version",
            card("failed", "3.2.0", "r2", own.clone()),
        ),
        (
            "a later yes",
            card(
                "restored",
                "3.2.0",
                "r1",
                json!({"id": "u2", "release_cid": "r1"}),
            ),
        ),
        ("one that worked", card("updated", "3.2.0", "", own.clone())),
    ] {
        assert_eq!(now, over, "{what}");
    }
    assert_eq!(card("downloading", "3.2.0", "r1", own).0, "downloading");
}

/// What a maker published is lost with a kit that does not know of it, and a
/// kit on this computer is lost together with this Home.
#[test]
fn a_kit_names_what_it_lacks_and_where_one_was_left() {
    let ready = json!({"profile_readiness":
        {"schema": "elastos.profile.readiness/v1", "status": "ready"}});
    let kit = |more: Value| {
        let mut status = json!({"recovery_configured": true, "recovery_download_available": true});
        for (name, value) in more.as_object().unwrap() {
            status[name] = value.clone();
        }
        recovery_kit(&ready, Some(&status))
    };
    for (coverage, records) in [
        (
            json!({"status": "outdated", "missing_count": 2}),
            json!({"what": "missing", "many": 2}),
        ),
        (
            json!({"status": "unknown", "finalized_count": 1}),
            json!({"what": "unknown", "many": 1}),
        ),
        (
            json!({"status": "unavailable", "unavailable_count": 3}),
            json!({"what": "gone", "many": 3}),
        ),
        (
            json!({"status": "unavailable"}),
            json!({"what": "unread", "many": 0}),
        ),
    ] {
        let kit = kit(json!({ "creator_kit_coverage": coverage }));
        assert_eq!(
            (&kit["records"], &kit["state"]),
            (&records, &json!("attention"))
        );
    }
    for coverage in [
        json!({"status": "unknown"}),
        json!({"status": "current"}),
        json!(null),
    ] {
        let kit = kit(json!({ "creator_kit_coverage": coverage }));
        assert_eq!(
            (&kit["records"], &kit["state"]),
            (&json!(null), &json!("saved"))
        );
    }
    let left = kit(json!({"local_saved_archives": [{"encrypted": true}, {"encrypted": false}]}));
    assert_eq!(left["left"], json!({"kits": 2, "open": 1}));
    assert_eq!(
        kit(json!({"local_saved_archives": null}))["left"],
        json!(null)
    );
}

#[test]
fn the_offer_of_another_release_is_told_from_the_one_that_ended() {
    let look = |more: Value| {
        let mut now = json!({"configured": true, "available": true, "can_apply": true,
            "new_version": "3.2.0", "release_cid": "r-2",
            "controller": {"id": "u-1", "phase": "failed", "new_version": "3.2.0"},
            "last_approved": {"id": "u-1", "release_cid": "r-2"}});
        for (name, value) in more.as_object().unwrap() {
            now[name] = value.clone();
        }
        let now = update(&now);
        (is(&now["is_other"]), is(&now["can_start"]))
    };
    assert_eq!(look(json!({})), (false, true), "the one that failed");
    assert_eq!(look(json!({"can_apply": false})), (false, false));
    assert_eq!(look(json!({"new_version": "3.3.0"})), (true, true));
    assert_eq!(
        look(json!({"release_cid": "r-3"})),
        (true, true),
        "the same version"
    );
    assert_eq!(
        look(json!({"last_approved": {"id": "u-2", "release_cid": "r-2"}})),
        (true, true)
    );
    assert_eq!(
        look(json!({"last_approved": null})),
        (false, true),
        "nobody knows better"
    );
    assert!(!look(json!({"available": false, "new_version": "3.3.0"})).0);
}

/// The owner has agents also while they are signed in with a wallet. They hear
/// what shows them, and a guest that there are none for them.
#[tokio::test]
async fn an_owner_with_a_wallet_hears_that_agents_need_the_passkey() {
    let home = Home::new();
    let owner = home.sign_in(Role::Admin);
    let guest = home.sign_in(Role::Guest);
    let by_wallet = home.sign_in_by_wallet(&owner);
    let state = async |person: &HomeLaunchTokenContext| {
        let seen = home.ask(person, "look", json!({"agents": null})).await;
        seen["data"]["state"].clone()
    };
    if !crate::agents::build_allows() {
        assert_eq!(state(&by_wallet).await, "missing");
        return;
    }
    assert_eq!(state(&by_wallet).await, "passkey");
    assert_eq!(state(&owner).await, "off");
    assert_eq!(state(&guest).await, "missing");
    // The other one is the owner now. The wallet still signs this person in, but
    // their passkey would show them no agents either.
    let (dir, now) = (home.dir.path(), crate::auth::now_ts());
    crate::auth::promote_passkey_to_admin(dir, guest.proof_binding_id().unwrap(), now).unwrap();
    crate::agents::demote_passkey_and_stop_owner(dir, owner.proof_binding_id().unwrap(), now)
        .unwrap();
    assert_eq!(state(&by_wallet).await, "missing");
    assert_eq!(state(&guest).await, "off");
}

#[test]
fn an_agent_that_was_removed_is_gone_and_the_others_say_how_far_they_are() {
    let answer = agents_answer(
        Ok(json!({"agents": [
            {"agent_id": "agent:1", "display_name": "Ada", "active": true, "running": true,
                "plan": {"text": "Step 1 of 2", "open": true}},
            {"agent_id": "agent:2", "display_name": "Old", "active": false, "retired_at": 7},
            {"agent_id": "agent:3", "display_name": "Bob", "active": false, "stopping": true, "retired_at": null}]})),
        None,
    );
    let rows = answer["agents"].as_array().unwrap();
    let names: Vec<_> = rows.iter().map(|row| text(&row["name"])).collect();
    assert_eq!(names, ["Ada", "Bob"]);
    assert_eq!(rows[0]["stopping"], false);
    assert_eq!(rows[1]["stopping"], true);
    assert_eq!(
        (&rows[0]["running"], &rows[0]["plan"], &rows[0]["goes_on"]),
        (&json!(true), &json!("Step 1 of 2"), &json!(true))
    );
    assert_eq!(
        (&rows[1]["running"], &rows[1]["goes_on"]),
        (&json!(false), &json!(false))
    );
}

#[test]
fn a_model_says_what_keeps_it_from_being_used() {
    let row = |runtime: Value| {
        model_here(
            &json!({"title": "Small", "cid": "bafy", "model_memory_fit": "fits",
        "content_size_bytes": 7, "model_runtime": runtime}),
        )
    };
    let failed =
        row(json!({"preparation": {"state": "failed", "failure_class": "download_interrupted"}}));
    assert_eq!(
        (&failed["state"], &failed["why"]),
        (&json!("failed"), &json!("download_interrupted"))
    );
    let waits = row(json!({"preparation": {"state": "capacity_pending"}}));
    assert_eq!(
        (&waits["state"], &waits["waits"]),
        (&json!("getting"), &json!(true))
    );
    let ends = row(json!({"preparation": {"state": "preparing", "cancel_requested": true}}));
    assert_eq!(ends["state"], "ending");
    let ready = row(
        json!({"admitted": true, "dispatch_ready": true, "kept": true,
        "offer_id": "model:1", "preparation": null}),
    );
    assert_eq!(
        (&ready["id"], &ready["cid"], &ready["kept"], &ready["why"]),
        (
            &json!("model:1"),
            &json!("bafy"),
            &json!(true),
            &json!(null)
        )
    );
}

#[test]
fn the_connection_keeps_the_version_and_last_ten_characters_of_each_bundle() {
    let view = connection_now(&json!({
        "modules": [
            {"name":"Fast", "version":"1.0", "bundle_cid":"bafy0123456789"},
            {"name":"Fast", "version":"2.0", "bundle_cid":"bafy9876543210"}
        ],
        "in_use":"bafy0123456789", "chosen":"bafy9876543210"
    }));
    assert_eq!(view["module"]["version"], "1.0");
    assert_eq!(view["module"]["bundle_suffix"], "0123456789");
    assert_eq!(view["next"]["version"], "2.0");
    assert_eq!(view["next"]["bundle_suffix"], "9876543210");
}

#[test]
fn the_connection_is_named_without_an_address_of_its_maker() {
    let modules = json!([{"bundle_cid": "c-1", "name": "Fast",
        "publisher_did": "did:key:z6MkexampleOfAMakerWithALongName"}]);
    let module = connection_now(&json!({"modules": modules, "in_use": "c-1", "chosen": "c-1"}));
    assert_eq!(
        (&module["now"], &module["module"]),
        (
            &json!("module"),
            &json!({"name": "Fast", "maker": "z6MkexampleOfAMa"})
        )
    );
    let built_in =
        connection_now(&json!({"modules": modules, "chosen": "c-9", "restart_needed": true}));
    assert_eq!(built_in["now"], "built_in");
    assert_eq!(
        built_in["next"]["name"], "",
        "one that is not approved any more"
    );
    // This program cannot load the Direct line, so its list has none.
    let own = connection_now(
        &json!({"modules": [], "chosen": "release:direct-line", "restart_needed": true}),
    );
    assert_eq!(own["next"], json!({"name": "Direct line", "maker": ""}));
    let none = connection_now(&json!({"modules": [], "problem": "It did not start."}));
    assert_eq!(
        (&none["now"], &none["next"]),
        (&json!("none"), &json!(null))
    );
}

#[tokio::test]
async fn an_owner_reads_speed_and_a_guest_is_refused() {
    assert!(SystemCall::read("look", &json!({"speed": null})).is_some());
    let home = Home::new();
    let owner = home.sign_in(Role::Admin);
    let seen = home.ask(&owner, "look", json!({"speed": null})).await;
    assert_eq!(seen["status"], "ok", "{seen}");
    let rows = seen["data"]["rows"].as_array().expect("speed rows");
    let limits: Vec<&str> = rows
        .iter()
        .filter_map(|row| row["limit"].as_str())
        .collect();
    assert_eq!(limits, ["open", "helper", "package", "idle", "cold"]);
    let raw = seen.to_string();
    assert!(!raw.contains(home.dir.path().to_str().unwrap()), "{raw}");
    assert!(!raw.contains("home_token"), "{raw}");

    let guest = home.sign_in(Role::Guest);
    let refused = home.ask(&guest, "look", json!({"speed": null})).await;
    assert_eq!(refused["status"], "error", "{refused}");
    assert_eq!(refused["code"], "not_allowed", "{refused}");
}

#[test]
fn only_an_admin_reads_how_well_home_is_locked() {
    let lock = json!({
        "kek_backend": "passphrase-argon2id", "opens_by_itself": true, "not_covered": "A gap.",
    });
    for (role, on, gap) in [("admin", true, "A gap."), ("guest", false, "")] {
        let summary = json!({"access": {"role": role}});
        let seen = home(&summary, None, None, None, None, Some(&lock));
        assert_eq!(seen["passphrase"], "set");
        assert_eq!(seen["opens_by_itself"], on, "{role}");
        assert_eq!(seen["not_covered"], gap, "{role}");
    }
}
