//! Home says by itself that an app has a new version, and installs it only for
//! an owner who pressed Update on exactly that version.
use super::*;
use crate::{
    api::gateway::issue_passkey_step_up_token_for_test, app_catalog_sync::ask_for_withdrawals,
    bundle_start_tests::UPDATE_ANSWER_WAIT,
};
use std::time::Duration;

struct Homes {
    publisher: tempfile::TempDir,
    home: tempfile::TempDir,
    rt: Arc<Runtime>,
    key: crate::publisher_key::PublisherKey,
    old: CatalogAppEntry,
}

impl Homes {
    /// A Home with version 0.1.0 of an app, and its publisher.
    async fn new() -> Result<Self> {
        let (publisher, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let (rt, key, _, _) = homes(publisher.path(), home.path()).await?;
        let old = publish(publisher.path(), "0.1.0", false)?;
        install(home.path(), &rt, publisher.path(), &old).await?;
        let device = iroh::EndpointAddr::new(iroh::SecretKey::from_bytes(&[7; 32]).public());
        let ticket = crate::carrier::tests::encode_ticket_for(device);
        remember_publisher(home.path(), key.did(), ticket)?;
        Ok(Self {
            publisher,
            home,
            rt,
            key,
            old,
        })
    }

    fn data(&self) -> &Path {
        self.home.path()
    }

    fn remote(&self) -> &Path {
        self.publisher.path()
    }

    fn publish(&self, version: &str, wide: bool) -> Result<String> {
        Ok(publish(self.remote(), version, wide)?.bundle_cid)
    }

    /// The list that the publisher hands out.
    fn list(&self) -> std::path::PathBuf {
        publisher_root_path(self.remote()).join("app-catalog.json")
    }

    /// What a running Home does every hour.
    async fn look(&self) -> Result<()> {
        let look = Box::pin(ask_for_withdrawals(self.data(), None));
        CATALOG_LOOPBACK.scope(self.remote().into(), look).await?;
        Ok(())
    }

    fn owner(&self) -> elastos_runtime::auth::AuthSessionGrantV1 {
        let mut state = auth::load_auth_state(self.data()).unwrap();
        state.sessions.remove(0).grant
    }

    /// Every card of Inbox that is about a version of an app.
    async fn cards(&self) -> Vec<(String, String, String)> {
        let who = self.owner();
        self.cards_of(&who.principal_id, &who.proof_binding_id)
            .await
    }

    async fn cards_of(&self, person: &str, proof: &str) -> Vec<(String, String, String)> {
        let proof = Some(proof);
        let kind = auth::PrincipalKind::Human;
        let mut cards = inbox_request_entries_for_test(self.data(), person, proof, kind).await;
        cards.retain(|(_, kind, _)| kind.starts_with("app_update"));
        cards
    }

    async fn ids(&self) -> Vec<String> {
        self.cards().await.into_iter().map(|(id, ..)| id).collect()
    }

    /// What Home calls the news of this version of the app.
    fn id(&self, cid: &str) -> String {
        crate::app_update_news::id_of(self.key.did(), "notes-app", cid)
    }

    fn card(&self, cid: &str) -> String {
        format!("app-update-available:{}", self.id(cid))
    }

    fn update(&self, cid: &str) -> String {
        format!("app-update-load:{}", self.id(cid))
    }

    fn active(&self) -> String {
        let mut apps = list_installed_apps(self.data()).unwrap();
        apps.remove(0).active_cid
    }

    fn stored(&self, cid: &str) -> bool {
        self.data().join("capsules/by-cid").join(cid).exists()
    }

    fn news(&self) -> std::path::PathBuf {
        self.data().join("ElastOS/System/Auth/app-update-news.json")
    }

    async fn press(&self, action: &str) -> Result<(u16, String)> {
        let token = self.token(&self.owner())?;
        self.press_as(&token, json!({ "action_id": action })).await
    }

    fn token(&self, grant: &elastos_runtime::auth::AuthSessionGrantV1) -> Result<String> {
        let mut grant = grant.clone();
        if !grant.apps.iter().any(|app| app == "inbox") {
            grant.apps.push("inbox".into());
            match grant.proof_binding_id.starts_with("proof:signin-wallet:") {
                true => auth::renew_session_grant(self.data(), grant.clone())?,
                false => auth::store_session_grant(self.data(), grant.clone())?,
            }
        }
        test_app_token(self.data(), "inbox", &grant)
    }

    /// The session of the same owner that began with their wallet, and the
    /// passkey's yes to this action. The yes works once.
    fn wallet_with_yes(&self, action: &str) -> Result<(String, Value)> {
        let owner = self.owner();
        let wallet = auth::wallet_signin::tests::enabled_session_for_actor(self.data(), &owner);
        let wallet = self.token(&wallet)?;
        let mut body = json!({ "action_id": action });
        let yes = issue_passkey_step_up_token_for_test(
            self.data(),
            &wallet,
            "inbox",
            "inbox.approve",
            &body,
        )?;
        body["step_up_token"] = json!(yes);
        Ok((wallet, body))
    }

    /// Run this while the owner no longer trusts the publisher.
    async fn without_trust<T>(&self, run: impl Future<Output = T>) -> Result<T> {
        let config = self.data().join("config.toml");
        let kept = fs::read(&config)?;
        fs::write(&config, "")?;
        let done = run.await;
        fs::write(&config, kept)?;
        Ok(done)
    }

    async fn press_as(&self, token: &str, body: Value) -> Result<(u16, String)> {
        let request = Request::post("/api/apps/inbox/actions")
            .header("host", "localhost")
            .header("origin", "null")
            .header("x-elastos-home-token", token)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        let answer = gateway_router(gateway_state(self.data())).oneshot(request);
        let answer = Box::pin(answer);
        let answer = CATALOG_LOOPBACK.scope(self.remote().into(), answer).await?;
        let status = answer.status().as_u16();
        let bytes = axum::body::to_bytes(answer.into_body(), 65536).await?;
        Ok((status, String::from_utf8(bytes.to_vec())?))
    }
}

/// Words that Home does not use for people.
fn plain(text: &str) {
    for word in ["internet", "network", "carrier", "did:", " did ", "catalog"] {
        assert!(!text.to_lowercase().contains(word), "{word}: {text}");
    }
}

#[tokio::test]
async fn home_says_by_itself_that_an_app_has_a_new_version() -> Result<()> {
    let homes = Homes::new().await?;
    homes.look().await?;
    assert!(homes.ids().await.is_empty(), "{:?}", homes.cards().await);

    let next = homes.publish("0.2.0", false)?;
    homes.look().await?;
    let cards = homes.cards().await;
    let [(id, kind, body)] = &cards[..] else {
        panic!("{cards:?}")
    };
    assert_eq!(
        (id, kind.as_str()),
        (&homes.card(&next), "app_update_available")
    );
    assert!(body.contains("0.1.0") && body.contains("saved"), "{body}");
    // Who made it, as people compare it.
    assert!(body.contains(homes.key.fingerprint()), "{body}");
    plain(body);
    // Home only said so. It loaded nothing and changed no app.
    assert!(!homes.stored(&next));
    assert_eq!(homes.active(), homes.old.bundle_cid);

    // Who may not install an app hears nothing about it.
    let guest = auth::store_test_human_principal(homes.data(), "person:local:news-guest");
    let cards = homes
        .cards_of(&guest.principal_id, &guest.proof_binding_id)
        .await;
    assert!(cards.is_empty(), "{cards:?}");
    Ok(())
}

/// "Not now" is an answer. Home says a version once, and the next one again.
#[tokio::test]
async fn home_says_a_new_version_once() -> Result<()> {
    let homes = Homes::new().await?;
    let next = homes.publish("0.2.0", false)?;
    homes.look().await?;
    let away = format!("notification-dismiss:{}", homes.card(&next));
    let (status, body) = homes.press(&away).await?;
    assert_eq!(status, 200, "{body}");
    assert!(homes.ids().await.is_empty());
    homes.look().await?;
    assert!(homes.ids().await.is_empty(), "said twice");
    // An answer to a card that is gone changes nothing.
    assert_eq!(homes.press(&away).await?.0, 200);

    let later = homes.publish("0.3.0", false)?;
    homes.look().await?;
    assert_eq!(homes.ids().await, [homes.card(&later)]);
    Ok(())
}

/// What Home knows stays when a look fails, and an older list changes nothing.
#[tokio::test]
async fn a_failed_look_and_an_older_list_leave_the_news() -> Result<()> {
    let homes = Homes::new().await?;
    homes.publish("0.2.0", false)?;
    let older = fs::read(homes.list())?;
    let newest = homes.publish("0.3.0", false)?;
    let list = fs::read(homes.list())?;
    homes.look().await?;
    assert_eq!(homes.ids().await, [homes.card(&newest)]);

    fs::remove_file(homes.list())?;
    homes.look().await?;
    assert_eq!(homes.ids().await, [homes.card(&newest)]);
    fs::write(homes.list(), older)?;
    homes.look().await?;
    assert_eq!(homes.ids().await, [homes.card(&newest)]);

    // The publisher takes the version back, and nobody is asked about it.
    fs::write(homes.list(), list)?;
    publish_catalog_revocation(homes.remote(), &newest, "A fault")?;
    homes.look().await?;
    assert!(homes.ids().await.is_empty());
    Ok(())
}

#[tokio::test]
async fn update_installs_the_version_on_the_card_and_keeps_what_was_saved() -> Result<()> {
    let homes = Homes::new().await?;
    state(homes.data(), true)?;
    let next = homes.publish("0.2.0", false)?;
    homes.look().await?;
    let (status, body) = homes.press(&homes.update(&next)).await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(homes.active(), next);
    assert!(homes.ids().await.is_empty());
    state(homes.data(), false)?;
    // A second press of the same button finds nothing left to do.
    let (status, body) = homes.press(&homes.update(&next)).await?;
    assert_eq!(status, 409, "{body}");
    plain(&body);
    assert_eq!(homes.active(), next);
    Ok(())
}

/// The yes was for the version on the card, not for the one that came since.
#[tokio::test]
async fn a_yes_installs_no_other_version_than_the_one_on_the_card() -> Result<()> {
    let homes = Homes::new().await?;
    let next = homes.publish("0.2.0", false)?;
    homes.look().await?;
    let later = homes.publish("0.3.0", false)?;
    let (status, body) = homes.press(&homes.update(&next)).await?;
    assert_eq!(status, 409, "{body}");
    plain(&body);
    assert_eq!(homes.active(), homes.old.bundle_cid);
    assert!(!homes.stored(&next) && !homes.stored(&later));
    assert_eq!(homes.ids().await, [homes.card(&later)]);

    // Withdrawn since the card came.
    publish_catalog_revocation(homes.remote(), &later, "A fault")?;
    let (status, body) = homes.press(&homes.update(&later)).await?;
    assert_eq!(status, 409, "{body}");
    assert!(body.contains("withdrew"), "{body}");
    assert_eq!(homes.active(), homes.old.bundle_cid);
    assert!(homes.ids().await.is_empty());
    Ok(())
}

/// The yes on this card says nothing about more rights. Those are asked with
/// their own card and their own answer.
#[tokio::test]
async fn a_version_that_wants_more_waits_for_a_second_yes() -> Result<()> {
    let homes = Homes::new().await?;
    let wide = homes.publish("0.2.0", true)?;
    homes.look().await?;
    assert_eq!(homes.ids().await, [homes.card(&wide)]);
    let (status, body) = homes.press(&homes.update(&wide)).await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(homes.active(), homes.old.bundle_cid);
    let cards = homes.cards().await;
    let [(id, _, rights)] = &cards[..] else {
        panic!("{cards:?}")
    };
    assert_eq!(*id, format!("app-update-request:{wide}"));
    assert!(rights.contains("Documents"), "{rights}");
    // The first button, pressed again in another window, does not answer it.
    assert_eq!(homes.press(&homes.update(&wide)).await?.0, 409);
    assert_eq!(homes.active(), homes.old.bundle_cid);
    // A no to the rights is a no to this version.
    let deny = format!("app-update-deny:{wide}");
    assert_eq!(homes.press(&deny).await?.0, 200);
    homes.look().await?;
    assert!(homes.ids().await.is_empty(), "asked again after a no");
    Ok(())
}

#[tokio::test]
async fn a_publisher_who_does_not_answer_costs_nothing() -> Result<()> {
    let homes = Homes::new().await?;
    let next = homes.publish("0.2.0", false)?;
    homes.look().await?;
    let list = fs::read(homes.list())?;
    fs::remove_file(homes.list())?;
    let (status, body) = homes.press(&homes.update(&next)).await?;
    assert_eq!(status, 409, "{body}");
    assert!(body.contains("does not answer"), "{body}");
    plain(&body);
    assert_eq!(homes.active(), homes.old.bundle_cid);
    assert_eq!(homes.ids().await, [homes.card(&next)]);
    fs::write(homes.list(), list)?;
    assert_eq!(homes.press(&homes.update(&next)).await?.0, 200);
    assert_eq!(homes.active(), next);
    Ok(())
}

/// The app that the card names was removed, and somebody presses the old button.
#[tokio::test]
async fn a_removed_app_has_no_news_and_does_not_come_back() -> Result<()> {
    let homes = Homes::new().await?;
    let next = homes.publish("0.2.0", false)?;
    homes.look().await?;
    assert_eq!(remove(homes.data(), homes.key.did()).await?.0, 200);
    assert!(homes.ids().await.is_empty());
    assert_eq!(homes.press(&homes.update(&next)).await?.0, 409);
    assert!(list_installed_apps(homes.data())?.is_empty());
    Ok(())
}

/// Only an owner updates an app. A session that began with a wallet needs the
/// passkey, and a press that can do nothing does not use up its yes.
#[tokio::test]
async fn an_update_needs_an_owner_and_uses_the_passkey_only_when_it_counts() -> Result<()> {
    let homes = Homes::new().await?;
    let next = homes.publish("0.2.0", false)?;
    homes.look().await?;
    let load = json!({ "action_id": homes.update(&next) });

    let guest = auth::store_test_human_principal(homes.data(), "person:local:news-guest");
    let mut grant = homes.owner();
    grant.principal_id = guest.principal_id.clone();
    grant.proof_binding_id = guest.proof_binding_id.clone();
    grant.session_id = "auth:news-guest".into();
    grant.grant_id = "grant:news-guest".into();
    auth::store_session_grant(homes.data(), grant.clone())?;
    let guest = homes.token(&grant)?;
    let away = json!({"action_id": format!("notification-dismiss:{}", homes.card(&next))});
    for body in [&load, &away] {
        assert_eq!(homes.press_as(&guest, body.clone()).await?.0, 403);
    }
    assert_eq!(homes.ids().await, [homes.card(&next)]);

    let owner = homes.owner();
    let wallet = auth::wallet_signin::tests::enabled_session_for_actor(homes.data(), &owner);
    let wallet = homes.token(&wallet)?;
    let (status, body) = homes.press_as(&wallet, load.clone()).await?;
    assert_eq!(status, 403, "{body}");
    let yes = issue_passkey_step_up_token_for_test(
        homes.data(),
        &wallet,
        "inbox",
        "inbox.approve",
        &load,
    )?;
    let with_yes = json!({"action_id": homes.update(&next), "step_up_token": yes});
    // The card is not there for a moment.
    let kept = homes.data().join("kept-news");
    fs::rename(homes.news(), &kept)?;
    let (status, body) = homes.press_as(&wallet, with_yes.clone()).await?;
    assert_eq!(status, 409, "{body}");
    fs::rename(&kept, homes.news())?;
    assert_eq!(homes.active(), homes.old.bundle_cid);
    let (status, body) = homes.press_as(&wallet, with_yes).await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(homes.active(), next);
    Ok(())
}

/// The same for the yes to more rights, whose card has its own button.
#[tokio::test]
async fn a_yes_to_rights_that_nobody_asks_for_keeps_the_passkeys_yes() -> Result<()> {
    let homes = Homes::new().await?;
    let wide = homes.publish("0.2.0", true)?;
    let owner = homes.owner();
    let wallet = auth::wallet_signin::tests::enabled_session_for_actor(homes.data(), &owner);
    let wallet = homes.token(&wallet)?;
    let action = json!({"action_id": format!("app-update-approve:{wide}")});
    let yes = issue_passkey_step_up_token_for_test(
        homes.data(),
        &wallet,
        "inbox",
        "inbox.approve",
        &action,
    )?;
    let mut with_yes = action;
    with_yes["step_up_token"] = json!(yes);
    let (status, body) = homes.press_as(&wallet, with_yes.clone()).await?;
    assert_eq!(status, 400, "{body}");
    homes.look().await?;
    assert_eq!(homes.press(&homes.update(&wide)).await?.0, 200);
    let (status, body) = homes.press_as(&wallet, with_yes).await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(homes.active(), wide);
    Ok(())
}

/// The file of the news is only for news. Damaged, it holds back no withdrawal,
/// and the next look writes it again.
#[tokio::test]
async fn damaged_news_hold_back_no_withdrawal() -> Result<()> {
    let homes = Homes::new().await?;
    let next = homes.publish("0.2.0", false)?;
    homes.look().await?;
    fs::write(homes.news(), "{")?;
    assert!(homes.ids().await.is_empty());
    let away = format!("notification-dismiss:{}", homes.card(&next));
    let (status, body) = homes.press(&away).await?;
    assert_ne!(status, 200, "said done and kept nothing: {body}");
    let other = crate::bundle_admission::tests::CID_A;
    publish_catalog_revocation(homes.remote(), other, "Withdrawn")?;
    homes.look().await?;
    let withdrawn = crate::bundle_revocation::load_revocations(homes.data())?;
    assert!(withdrawn.contains_key(&(homes.key.did().into(), other.into())));
    assert_eq!(homes.ids().await, [homes.card(&next)]);

    // Not even when the place of the file cannot be written.
    fs::remove_file(homes.news())?;
    fs::create_dir(homes.news())?;
    publish_catalog_revocation(homes.remote(), &homes.old.bundle_cid, "Withdrawn")?;
    homes.look().await?;
    let withdrawn = crate::bundle_revocation::load_revocations(homes.data())?;
    let old = (homes.key.did().into(), homes.old.bundle_cid.clone());
    assert!(withdrawn.contains_key(&old));
    // The owner's own refresh does not fail for it either.
    let did = homes.key.did();
    let source = serde_json::from_value(json!({"name":"publisher","publisher_dids":[did]}))?;
    let refresh = refresh_publisher_catalog(&homes.rt, homes.data(), did, [&source]);
    let refresh = Box::pin(refresh);
    CATALOG_LOOPBACK
        .scope(homes.remote().into(), refresh)
        .await?;
    let who = Some(BridgePrincipal::for_test(&homes.owner().principal_id));
    let start = homes.rt.start_resident_by_bundle(homes.data(), &old.1, who);
    assert_eq!(start.await.unwrap_err().code(), "bundle_revoked");
    Ok(())
}

/// A big app takes a while. The card says so, there is nothing to press twice,
/// and when it does not arrive the card says why and can be pressed again.
#[tokio::test]
async fn the_card_says_that_home_loads_and_why_it_did_not_arrive() -> Result<()> {
    use crate::app_update_news::{heard, Loading};
    let homes = Homes::new().await?;
    let next = homes.publish("0.2.0", false)?;
    homes.look().await?;
    let id = homes.id(&next);
    let body = async || homes.cards().await.remove(0).2;
    let loading = Loading::begin(homes.data(), &id).unwrap();
    assert!(Loading::begin(homes.data(), &id).is_none());
    assert!(body().await.contains("Home loads it now"));
    // A second press waits for the first and starts nothing of its own.
    let (status, answer) = homes.press(&homes.update(&next)).await?;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(homes.active(), homes.old.bundle_cid);
    loading.failed("The publisher does not answer.");
    let told = body().await;
    assert!(told.contains("does not answer") && told.contains("0.1.0"));
    heard(homes.data(), &id);
    assert!(body().await.contains("saved data"));
    // However a load ends, the card does not say for ever that Home loads.
    drop(Loading::begin(homes.data(), &id));
    assert!(body().await.contains("saved data"));
    assert_eq!(homes.press(&homes.update(&next)).await?.0, 200);
    assert_eq!(homes.active(), next);
    Ok(())
}

/// Two publishers can list the same files, and Home cannot know yet which of
/// them has them. A yes to one app loads nothing for the other.
#[tokio::test]
async fn a_press_is_for_the_app_on_its_card_also_when_two_list_the_same_files() -> Result<()> {
    let homes = Homes::new().await?;
    let data = homes.data();
    // The second app is of another publisher, whom the owner trusts too.
    let second = tempfile::tempdir()?;
    let key = open_publisher_key(second.path())?;
    let mut config = fs::read_to_string(data.join("config.toml"))?;
    let (did, print) = (key.did(), key.fingerprint());
    config.push_str(&format!(
        "[[trusted_publishers]]\ndid={did:?}\nfingerprint={print:?}\napproved_at=1\n"
    ));
    fs::write(data.join("config.toml"), config)?;
    let folder = second.path().join("app");
    write_component(&folder, "other-app", "0.1.5", false, None)?;
    let mut list = publish_catalog_app(second.path(), &folder)?;
    let signature = second.path().join("app.sig.json");
    fs::write(&signature, &list.entries[0].bundle_signature_json)?;
    let staged = stage_bundle(&homes.rt, data, &folder, &signature).await?;
    install_or_update_staged_app(&homes.rt, data, &staged.cid).await?;

    let next = homes.publish("0.2.0", false)?;
    homes.look().await?;
    list.entries[0].version = "0.2.0".into();
    list.entries[0].bundle_cid.clone_from(&next);
    crate::app_update_news::learned(data, &list)?;
    let of = async |have: &str| {
        let mut cards = homes.cards().await;
        cards.retain(|(_, _, body)| body.contains(have));
        cards.pop().map(|(id, ..)| id)
    };
    let (first, other) = (of("0.1.0").await.unwrap(), of("0.1.5").await.unwrap());
    let press = |card: &str| card.replace("app-update-available:", "app-update-load:");
    let versions = || {
        let apps = list_installed_apps(data).unwrap();
        let mut versions: Vec<_> = apps.into_iter().map(|app| app.active_version).collect();
        versions.sort();
        versions
    };

    let (status, body) = homes.press(&press(&other)).await?;
    assert_eq!(versions(), ["0.1.0", "0.1.5"], "{status} {body}");
    assert_eq!(status, 409, "{body}");
    let away = format!("notification-dismiss:{other}");
    assert_eq!(homes.press(&away).await?.0, 200);
    assert_eq!(of("0.1.5").await, None);
    assert_eq!(of("0.1.0").await.as_ref(), Some(&first));
    let (status, body) = homes.press(&press(&first)).await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(versions(), ["0.1.5", "0.2.0"]);
    Ok(())
}

/// The owner took their trust back. Home offers nothing of that publisher, and
/// an old button does not use up the passkey's yes.
#[tokio::test]
async fn a_publisher_whom_the_owner_does_not_trust_has_no_news() -> Result<()> {
    let homes = Homes::new().await?;
    let next = homes.publish("0.2.0", false)?;
    homes.look().await?;
    let (wallet, with_yes) = homes.wallet_with_yes(&homes.update(&next))?;
    let pressed = async {
        assert!(homes.ids().await.is_empty(), "{:?}", homes.cards().await);
        homes.press_as(&wallet, with_yes.clone()).await
    };
    let (status, body) = homes.without_trust(pressed).await??;
    assert_eq!(status, 409, "{body}");
    assert!(body.contains("no longer trust"), "{body}");
    plain(&body);
    assert_eq!(homes.active(), homes.old.bundle_cid);

    // A list of publishers that cannot be read does not say that nobody is
    // trusted. The card stays, and a press does nothing for now.
    let config = homes.data().join("config.toml");
    let kept = fs::read(&config)?;
    fs::write(&config, "trusted_publishers = \"damaged\"")?;
    assert_eq!(homes.ids().await, [homes.card(&next)]);
    let (status, body) = homes.press_as(&wallet, with_yes.clone()).await?;
    assert_eq!(status, 409, "{body}");
    assert!(!body.contains("trust"), "{body}");
    fs::write(&config, kept)?;

    assert_eq!(homes.ids().await, [homes.card(&next)]);
    let (status, body) = homes.press_as(&wallet, with_yes).await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(homes.active(), next);
    Ok(())
}

/// The same for a version that waits for more rights.
#[tokio::test]
async fn a_yes_to_rights_that_cannot_count_now_keeps_the_passkeys_yes() -> Result<()> {
    let homes = Homes::new().await?;
    let wide = homes.publish("0.2.0", true)?;
    homes.look().await?;
    assert_eq!(homes.press(&homes.update(&wide)).await?.0, 200);
    let asked = [format!("app-update-request:{wide}")];
    assert_eq!(homes.ids().await, asked);
    let (wallet, with_yes) = homes.wallet_with_yes(&format!("app-update-approve:{wide}"))?;

    let pressed = async {
        assert!(homes.ids().await.is_empty(), "{:?}", homes.cards().await);
        homes.press_as(&wallet, with_yes.clone()).await
    };
    let (status, body) = homes.without_trust(pressed).await??;
    assert_eq!(status, 403, "{body}");
    let config = homes.data().join("config.toml");
    let kept = fs::read(&config)?;
    fs::write(&config, "[[")?;
    assert_eq!(homes.ids().await, asked);
    fs::write(&config, kept)?;

    // Withdrawn, as far as this Home knows for a moment.
    let withdrawals = homes.data().join(crate::bundle_revocation::FILE);
    let before = fs::read(&withdrawals).ok();
    record_revocations(homes.data(), &[withdrawal(homes.key.signing_key(), &wide)])?;
    let (status, body) = homes.press_as(&wallet, with_yes.clone()).await?;
    assert_eq!(
        (status, body.as_str()),
        (403, "Revoked by publisher: Withdrawn")
    );
    match before {
        Some(before) => fs::write(&withdrawals, before)?,
        None => fs::remove_file(&withdrawals)?,
    }
    assert_eq!(homes.active(), homes.old.bundle_cid);
    assert_eq!(homes.ids().await, asked);
    let (status, body) = homes.press_as(&wallet, with_yes).await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(homes.active(), wide);
    Ok(())
}

/// The page gets its answer before a long load ends. The load goes on, and when
/// it fails later the card says why.
#[tokio::test]
async fn a_load_longer_than_the_page_waits_ends_at_the_card() -> Result<()> {
    use crate::{auth_state_files::open_regular_lock_file, host_lock::FileLock};
    let homes = Homes::new().await?;
    let next = homes.publish("0.2.0", false)?;
    homes.look().await?;
    let body = async || homes.cards().await.remove(0).2;
    // Another program of this Home reads the publisher's list, so the load waits.
    let lock = "ElastOS/System/Auth/publisher-catalog-cursors.json.lock";
    let lock = open_regular_lock_file(&homes.data().join(lock), "test")?;
    let held = FileLock::exclusive(lock)?;
    let press = homes.update(&next);
    let press = homes.press(&press);
    let press = UPDATE_ANSWER_WAIT.scope(Duration::from_millis(200), press);
    let (status, answer) = press.await?;
    assert_eq!(status, 200, "{answer}");
    assert!(
        answer.contains("Home loads the new version now"),
        "{answer}"
    );
    assert!(body().await.contains("Home loads it now"));

    // Its files are gone when it goes on.
    let files: Vec<_> = fs::read_dir(publisher_artifacts_path(homes.remote()))?
        .map(|file| Ok(file?.path()))
        .filter(|file: &Result<_>| {
            let file = file.as_ref().unwrap();
            file.extension().is_some_and(|end| end == "gz")
        })
        .collect::<Result<_>>()?;
    assert!(!files.is_empty());
    for file in &files {
        fs::rename(file, file.with_extension("away"))?;
    }
    held.release()?;
    for _ in 0..600 {
        if !body().await.contains("Home loads it now") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let told = body().await;
    assert!(told.contains("does not answer"), "{told}");
    assert!(told.contains("0.1.0"), "{told}");
    assert_eq!(homes.active(), homes.old.bundle_cid);

    for file in &files {
        fs::rename(file.with_extension("away"), file)?;
    }
    assert_eq!(homes.press(&homes.update(&next)).await?.0, 200);
    assert_eq!(homes.active(), next);
    Ok(())
}

/// Nobody asks again why a version did not arrive that no card names any more.
#[tokio::test]
async fn the_reason_goes_with_the_version_that_it_is_about() -> Result<()> {
    use crate::app_update_news::{loads_kept, Loading};
    let homes = Homes::new().await?;
    let fail = |cid: &str| {
        Loading::begin(homes.data(), &homes.id(cid))
            .unwrap()
            .failed("No.")
    };
    let next = homes.publish("0.2.0", false)?;
    homes.look().await?;
    fail(&next);
    homes.look().await?;
    assert_eq!(loads_kept(homes.data()), 1, "the card lost its reason");
    let later = homes.publish("0.3.0", false)?;
    homes.look().await?;
    assert_eq!(loads_kept(homes.data()), 0);

    // One that loads now is not forgotten, or a second press loads it again.
    let runs = Loading::begin(homes.data(), &homes.id(&later)).unwrap();
    homes.publish("0.4.0", false)?;
    homes.look().await?;
    assert_eq!(loads_kept(homes.data()), 1);
    drop(runs);
    Ok(())
}

/// "Not now" was said to this version, not to the list that had it. A publisher
/// who takes it off the list and lists it again asks nobody a second time.
#[tokio::test]
async fn a_version_that_comes_back_to_the_list_is_not_said_again() -> Result<()> {
    let homes = Homes::new().await?;
    let next = homes.publish("0.2.0", false)?;
    homes.look().await?;
    let away = format!("notification-dismiss:{}", homes.card(&next));
    assert_eq!(homes.press(&away).await?.0, 200);
    let list = crate::app_catalog::verify_catalog_envelope(&fs::read(homes.list())?)?;
    let mut without = list.clone();
    without.entries.clear();
    for list in [&without, &without, &list] {
        crate::app_update_news::learned(homes.data(), list)?;
        assert!(homes.ids().await.is_empty(), "{:?}", homes.cards().await);
    }
    // For who said nothing yet it is news again.
    let mut news: Value = serde_json::from_slice(&fs::read(homes.news())?)?;
    news["publishers"][homes.key.did()][0]["people"] = json!({});
    fs::write(homes.news(), news.to_string())?;
    assert_eq!(homes.ids().await, [homes.card(&next)]);
    crate::app_update_news::learned(homes.data(), &without)?;
    assert!(homes.ids().await.is_empty());
    crate::app_update_news::learned(homes.data(), &list)?;
    assert_eq!(homes.ids().await, [homes.card(&next)]);
    Ok(())
}

/// A name that is free again can go to a WebSpace of the same publisher. That is
/// no version of the app that this Home has from them.
#[tokio::test]
async fn a_webspace_with_the_name_of_an_app_is_no_new_version_of_it() -> Result<()> {
    use crate::app_catalog_sync::{load_update, Origin};
    let homes = Homes::new().await?;
    let cid = homes.publish("0.2.0", false)?;
    let mut list = crate::app_catalog::verify_catalog_envelope(&fs::read(homes.list())?)?;
    list.sequence += 1;
    for entry in &mut list.entries {
        entry.archive_path = format!("webspace-{}.tar.gz", entry.archive_sha256);
    }
    let signed = crate::signature_envelope::sign_envelope(
        homes.key.signing_key(),
        &serde_json::to_vec(&list)?,
        "elastos.capsule.catalog.v1",
    )?;
    fs::write(homes.list(), signed)?;
    homes.look().await?;
    assert!(homes.ids().await.is_empty(), "{:?}", homes.cards().await);

    let app = list_installed_apps(homes.data())?.remove(0);
    let source: crate::sources::TrustedSource =
        serde_json::from_value(json!({"name":"publisher","publisher_dids":[homes.key.did()]}))?;
    let places = vec![Origin::Source(&source)];
    let load = Box::pin(load_update(&homes.rt, homes.data(), &app, &cid, places));
    let refused = CATALOG_LOOPBACK.scope(homes.remote().into(), load).await;
    assert_eq!(refused.unwrap_err().to_string(), OTHER_VERSION);
    assert_eq!(homes.active(), homes.old.bundle_cid);
    Ok(())
}

/// A list can give a higher number to the files that are installed. They are here.
#[tokio::test]
async fn the_installed_files_under_another_number_are_no_news() -> Result<()> {
    let homes = Homes::new().await?;
    let list = fs::read(homes.list())?;
    let mut list = crate::app_catalog::verify_catalog_envelope(&list)?;
    list.entries[0].version = "0.9.0".into();
    assert_eq!(list.entries[0].bundle_cid, homes.old.bundle_cid);
    crate::app_update_news::learned(homes.data(), &list)?;
    assert!(homes.ids().await.is_empty(), "{:?}", homes.cards().await);
    Ok(())
}

/// Home loads the version already, so a second window's yes stays for later.
#[tokio::test]
async fn a_press_while_home_loads_keeps_the_passkeys_yes() -> Result<()> {
    let homes = Homes::new().await?;
    let next = homes.publish("0.2.0", false)?;
    homes.look().await?;
    let (wallet, with_yes) = homes.wallet_with_yes(&homes.update(&next))?;
    let loading = crate::app_update_news::Loading::begin(homes.data(), &homes.id(&next));
    let (status, body) = homes.press_as(&wallet, with_yes.clone()).await?;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("Home loads the new version now"), "{body}");
    drop(loading);
    assert_eq!(homes.active(), homes.old.bundle_cid);
    let (status, body) = homes.press_as(&wallet, with_yes).await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(homes.active(), next);
    Ok(())
}
