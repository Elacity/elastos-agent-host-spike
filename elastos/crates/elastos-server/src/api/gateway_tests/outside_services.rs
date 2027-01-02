//! A service of another maker, from one Home's Marketplace to another's.
use super::*;
use crate::carrier::{self, CarrierNode};
use crate::outside_services::{
    self as services, kept,
    tests::{fake_program, say_yes, settle},
};
use crate::service_kit::tests::bundle;
use anyhow::{Context, Result};
use std::fs;
use std::path::Path;

pub(super) struct Home {
    dir: tempfile::TempDir,
    peer: CarrierNode,
    router: Router,
    token: String,
    person: String,
    state: GatewayState,
    context: HomeLaunchTokenContext,
}

impl Home {
    pub(super) async fn new() -> Result<Self> {
        let app = MARKETPLACE_CAPSULE_ID;
        let person = r8d_passkey_rows::passkey_person(app);
        let dir = person.parent.path();
        let (key, did) = elastos_identity::load_existing_did(dir)?;
        let peer = carrier::start_isolated_carrier_node_with_registry(&key, &did, dir.into(), None);
        let peer = peer.await?;
        let state = GatewayState {
            data_dir: dir.into(),
            cache_dir: dir.into(),
            carrier_endpoint: Some(peer.endpoint.clone()),
            ..person.child_state()
        };
        let token = issue_home_projection_launch_token_with_context(dir, app, app, &person.ctx)?;
        fs::write(
            dir.join("components.json"),
            br#"{"external":{},"profiles":{}}"#,
        )?;
        Ok(Self {
            peer,
            router: gateway_router(state.clone()),
            token,
            person: person.ctx.principal_id().to_owned(),
            state,
            context: person.ctx,
            dir: person.parent,
        })
    }

    pub(super) fn path(&self) -> &Path {
        self.dir.path()
    }

    pub(super) async fn call(&self, path: &str, body: Value) -> Result<(u16, Value)> {
        let request = axum::http::Request::builder()
            .method(if path.is_empty() { "GET" } else { "POST" })
            .uri(format!("/api/apps/marketplace/capsules{path}"))
            .header("host", "localhost:61180")
            .header("origin", "null")
            .header("x-elastos-home-token", self.token.as_str())
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))?;
        let response = self.router.clone().oneshot(request).await?;
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), 131072).await?;
        let answer = serde_json::from_slice(&bytes);
        let answer = answer.with_context(|| {
            let text = String::from_utf8_lossy(&bytes);
            format!("{path:?} answered {status}: {text}")
        })?;
        Ok((status, answer))
    }

    /// This Home knows where `other` is.
    pub(super) fn finds(&self, other: &Home) {
        let port = other.peer.endpoint.bound_sockets()[0].port();
        self.peer.memory_lookup.add_endpoint_info(
            iroh::EndpointAddr::new(other.peer.endpoint.id())
                .with_ip_addr(([127, 0, 0, 1], port).into()),
        );
    }

    /// The identity of this Home's own connection.
    pub(super) fn holder(&self) -> Result<String> {
        carrier::public_key_to_did(&self.peer.endpoint.id())
    }

    async fn services(&self) -> Result<Value> {
        Ok(self.call("", Value::Null).await?.1["services"].take())
    }
}

fn app(folder: &Path, name: &str, asks: Value) -> Result<()> {
    fs::create_dir_all(folder)?;
    let mut manifest: Value =
        serde_json::from_str(&crate::runtime::tests::component_manifest_json(name))?;
    elastos_common::name_app_interfaces_in(&mut manifest);
    manifest["asks"] = asks;
    fs::write(folder.join("capsule.json"), manifest.to_string())?;
    let wat = include_str!("../../../../../tests/fixtures/components/v2-resident.wat");
    fs::write(folder.join("app.component.wasm"), wat::parse_str(wat)?)?;
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn forecast_offers(alice: &Home, bob: &Home) -> Result<(Value, Value)> {
    bob.finds(alice);
    let key = crate::publisher_key::open_publisher_key(alice.path())?;
    let (did, print) = (key.did(), key.fingerprint());
    fs::write(
        bob.path().join("config.toml"),
        format!(
            "[[trusted_publishers]]\ndid = '{did}'\nfingerprint = '{print}'\napproved_at = 1\n"
        ),
    )?;
    let name = services::full_name(did, "weather")?;
    let folder = alice.path().join("forecast");
    app(
        &folder,
        "forecast",
        json!([{"resource": format!("elastos://{name}/*"), "actions": ["read"]}]),
    )?;
    let made = alice.path().join("weather");
    bundle(&made, did, ("weather", "0.1.0"), &fake_program(), |_| {});
    let publish = |path: &Path| -> Result<Value> {
        let notice = crate::marketplace_capsule_publish::publish_signed_third_party_bundle(
            alice.path(),
            alice.holder()?,
            path,
        )?;
        Ok(json!(notice))
    };
    let forecast = publish(&folder)?;
    let market = carrier::market(&bob.peer.endpoint).await?;
    market.0.lock().await.receive(&forecast.to_string())?;
    Ok((forecast, publish(&made)?))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn a_failed_app_download_explains_the_waiting_service() -> Result<()> {
    use super::gateway_catalog_service::answer;
    let (alice, bob) = (Home::new().await?, Home::new().await?);
    let (forecast, weather) = forecast_offers(&alice, &bob).await?;
    let market = carrier::market(&bob.peer.endpoint).await?;
    market.0.lock().await.receive(&weather.to_string())?;
    let ask = |op, params| answer(&bob.state, &bob.context, op, params, None);
    let offers = ask("offers", json!({})).await.unwrap();
    let id = json!({"id": offers["items"][0]["id"]});
    let cid = forecast["payload"]["bundle_cid"]
        .as_str()
        .unwrap()
        .parse()?;
    carrier::remove_published_bundle(alice.path(), &cid)?;
    let failure = ask("install", id).await.unwrap_err();
    assert!(crate::app_install::list_installed_apps(bob.path())?.is_empty());
    assert_eq!(bob.services().await?[0]["state"], "waiting");
    assert!(
        failure.text.contains("This app is no longer offered."),
        "{failure:?}"
    );
    assert!(
        failure.text.contains("weather") && failure.text.contains("Inbox"),
        "{failure:?}"
    );
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn an_app_needs_a_replacement_for_a_withdrawn_service() -> Result<()> {
    use super::gateway_catalog_service::answer;
    let (alice, bob) = (Home::new().await?, Home::new().await?);
    let (forecast, weather) = forecast_offers(&alice, &bob).await?;
    assert_eq!(bob.call("/install", weather.clone()).await?.0, 200);
    let cid = weather["payload"]["bundle_cid"].as_str().unwrap();
    say_yes(bob.path(), cid, &bob.person);
    let key = crate::publisher_key::open_publisher_key(alice.path())?;
    let notice = crate::bundle_start_tests::withdrawal(key.signing_key(), cid);
    crate::bundle_revocation::record_revocations(bob.path(), &[notice])?;
    let newer = alice.path().join("newer");
    bundle(
        &newer,
        key.did(),
        ("weather", "0.2.0"),
        &fake_program(),
        |_| {},
    );
    let replacement = crate::marketplace_capsule_publish::publish_signed_third_party_bundle(
        alice.path(),
        alice.holder()?,
        &newer,
    )?;
    let market = carrier::market(&bob.peer.endpoint).await?;
    market
        .0
        .lock()
        .await
        .receive(&serde_json::to_string(&replacement)?)?;
    let ask = |op, params| answer(&bob.state, &bob.context, op, params, None);
    let offers = ask("offers", json!({})).await.unwrap();
    let app = &offers["items"][0];
    assert_eq!(app["needs"][0]["here"], false);
    assert_eq!(app["needs"][0]["offered"], true);
    assert_eq!(
        bob.call("/install", forecast).await?.1["code"],
        "app_needs_service"
    );
    let done = ask("install", json!({"id": app["id"]})).await.unwrap();
    assert_eq!(done["done"], true);
    assert_eq!(bob.services().await?[0]["version"], "0.2.0");
    Ok(())
}

/// The sealed Marketplace: one press brings the app and the service that it
/// uses, and the owner removes what the screen showed and nothing newer.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn one_press_brings_an_app_with_its_service() -> Result<()> {
    use super::gateway_catalog_service::{answer, question, Why};
    let (alice, bob) = (Home::new().await?, Home::new().await?);
    let (a, b) = (alice.path(), bob.path());
    let port = alice.peer.endpoint.bound_sockets()[0].port();
    bob.peer.memory_lookup.add_endpoint_info(
        iroh::EndpointAddr::new(alice.peer.endpoint.id())
            .with_ip_addr(([127, 0, 0, 1], port).into()),
    );
    let holder = carrier::public_key_to_did(&alice.peer.endpoint.id())?;
    let key = crate::publisher_key::open_publisher_key(a)?;
    let market = carrier::market(&bob.peer.endpoint).await?;
    let offer = |folder: &Path| -> Result<String> {
        let notice = crate::marketplace_capsule_publish::publish_signed_third_party_bundle(
            a,
            holder.clone(),
            folder,
        )?;
        Ok(serde_json::to_string(&notice)?)
    };
    let (did, print) = (key.did(), key.fingerprint());
    fs::write(
        b.join("config.toml"),
        format!(
            "[[trusted_publishers]]\ndid = '{did}'\nfingerprint = '{print}'\napproved_at = 1\n"
        ),
    )?;
    let name = services::full_name(key.did(), "weather")?;
    let folder = a.join("forecast");
    app(
        &folder,
        "forecast",
        json!([{"resource": format!("elastos://{name}/*"), "actions": ["read"]}]),
    )?;
    market.0.lock().await.receive(&offer(&folder)?)?;
    let (state, person) = (&bob.state, &bob.context);
    let ask = |operation: &'static str, params: Value| async move {
        answer(state, person, operation, params, None).await
    };
    let offers = ask("offers", json!({})).await.unwrap();
    let id = json!({"id": offers["items"][0]["id"]});
    assert_eq!(
        offers["items"][0]["needs"],
        json!([{"word": "weather", "key": print, "here": false, "offered": false}])
    );
    let refused = ask("install", id.clone()).await.unwrap_err();
    assert_eq!(
        refused.text,
        "forecast needs the service weather, and nobody offers it now. The app was not installed."
    );
    assert!(crate::app_install::list_installed_apps(b)?.is_empty());

    let made = a.join("weather");
    let program = fake_program();
    bundle(&made, key.did(), ("weather", "0.1.0"), &program, |_| {});
    let weather = offer(&made)?;
    market.0.lock().await.receive(&weather)?;
    let asked = question(&bob.state, &bob.context, "install", id.clone())
        .await
        .unwrap();
    assert!(asked
        .says
        .last()
        .unwrap()
        .starts_with("weather, from the publisher with the key"));
    let done = ask("install", id).await.unwrap();
    assert_eq!(
        done["said"],
        "forecast is installed. It uses the service weather. Say yes to that in Inbox before you open the app."
    );
    let service = ask("offers", json!({})).await.unwrap()["services"][0].take();
    assert_eq!(
        (&service["word"], &service["state"], &service["used_by"]),
        (&json!("weather"), &json!("waiting"), &json!(["forecast"]))
    );
    assert!(!service.to_string().contains("did:key"), "{service}");

    let installed = ask("installed", json!({})).await.unwrap();
    let forecast = installed["apps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|app| app["removable"] == true)
        .context("missing installed forecast")?;
    assert_eq!(forecast["opens"], Value::Null);
    assert_eq!(forecast["service_state"], "service_waiting");
    assert!(forecast["about"].as_str().unwrap().contains("Inbox"));

    let home_token = issue_home_launch_token_with_context(b, HOME_CAPSULE_ID, person)?;
    let check_launch = async |reason: &str| {
        let (status, refusal) = launch_from_home(&bob.router, &home_token, "forecast").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refusal}");
        assert_eq!(refusal["code"], reason);
    };
    check_launch("service_waiting").await;

    // Declining changes the installed row even though no service started.
    let cid = kept::here(b)?[&name].waiting.clone().unwrap();
    let inbox = INBOX_CAPSULE_ID;
    let token = issue_home_projection_launch_token_with_context(b, inbox, inbox, person)?;
    let deny = json!({"action_id": format!("provider-install-deny:{cid}")});
    let request = test_browser_request("localhost:61180", "null")
        .method("POST")
        .uri("/api/apps/inbox/actions")
        .header("x-elastos-home-token", token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(deny.to_string()))?;
    assert_eq!(
        bob.router.clone().oneshot(request).await?.status(),
        StatusCode::OK
    );
    let declined = ask("offers", json!({})).await.unwrap();
    assert_ne!(declined["lists"], installed["lists"]);
    let check_closed = |reply: &Value, reason: &str| {
        let row = reply["apps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|app| app["id"] == forecast["id"])
            .unwrap();
        assert_eq!(row["service_state"], reason);
        assert_eq!(row["opens"], Value::Null);
    };
    check_closed(
        &ask("installed", json!({})).await.unwrap(),
        "service_missing",
    );
    check_launch("service_missing").await;

    // A publisher can withdraw the new request before the owner answers.
    assert_eq!(
        bob.call("/install", serde_json::from_str(&weather)?)
            .await?
            .0,
        200
    );
    let notice = crate::bundle_start_tests::withdrawal(key.signing_key(), &cid);
    crate::bundle_revocation::record_revocations(b, &[notice])?;
    assert_eq!(bob.services().await?[0]["state"], "withdrawn");
    check_closed(
        &ask("installed", json!({})).await.unwrap(),
        "service_withdrawn",
    );
    check_launch("service_withdrawn").await;

    // Home asks about exactly what goes, and an old screen removes nothing.
    let gone = json!({"id": service["id"], "files": false});
    let asked = question(&bob.state, &bob.context, "remove-service", gone.clone())
        .await
        .unwrap();
    assert_eq!(asked.title, "Remove the service “weather”?");
    assert!(asked.danger && asked.says[0].contains("forecast"));
    let old = json!({"id": "service:old", "files": true});
    assert_eq!(
        ask("remove-service", old).await.unwrap_err().kind,
        Why::NotFound
    );
    assert_eq!(crate::app_install::list_installed_apps(b)?.len(), 1);
    let said = ask("remove-service", gone).await.unwrap();
    assert!(said["said"].as_str().unwrap().contains("forecast"));
    assert!(crate::app_install::list_installed_apps(b)?.is_empty());
    let after = ask("offers", json!({})).await.unwrap();
    assert_eq!(after["services"], json!([]));
    Ok(())
}

#[tokio::test]
async fn a_service_comes_from_another_home_and_goes_with_its_apps() -> Result<()> {
    let (alice, bob) = (Home::new().await?, Home::new().await?);
    let (a, b) = (alice.path(), bob.path());
    bob.finds(&alice);
    let holder = alice.holder()?;
    let key = crate::publisher_key::open_publisher_key(a)?;
    let publish = |folder: &Path| {
        crate::marketplace_capsule_publish::publish_signed_third_party_bundle(
            a,
            holder.clone(),
            folder,
        )
        .map(|notice| json!(notice))
    };
    let made = |version: &str| {
        let folder = a.join(format!("weather-{version}"));
        bundle(
            &folder,
            key.did(),
            ("weather", version),
            &fake_program(),
            |_| {},
        )
    };
    let name = services::full_name(key.did(), "weather")?;
    let service = publish(&made("0.1.0"))?;
    let folder = a.join("forecast");
    app(
        &folder,
        "forecast",
        json!([{"resource": format!("elastos://{name}/*"), "actions": ["read"]}]),
    )?;
    let forecast = publish(&folder)?;

    // The app says what is missing before anybody is asked to trust anybody.
    let (code, refused) = bob.call("/install", forecast.clone()).await?;
    assert_eq!(
        (code, &refused["code"], &refused["service"]),
        (400, &json!("app_needs_service"), &json!(name))
    );
    let told = refused["message"].as_str().unwrap();
    assert!(
        told.contains("the service \"weather\" of the publisher with the key")
            && told.contains(key.fingerprint()),
        "{told}"
    );
    let (code, trust) = bob.call("/install", service.clone()).await?;
    assert_eq!(
        (code, &trust["code"]),
        (409, &json!("publisher_trust_required"))
    );
    let words = trust["human_summary"]["human_asks"].as_str().unwrap();
    assert!(
        words.contains("it cannot open your files or your keys"),
        "{words}"
    );
    assert!(!b.join("capsules/by-cid").exists());
    let (did, print) = (key.did(), key.fingerprint());
    fs::write(
        b.join("config.toml"),
        format!(
            "[[trusted_publishers]]\ndid = '{did}'\nfingerprint = '{print}'\napproved_at = 1\n"
        ),
    )?;

    // A notice that says less than the bundle does is not installed.
    let resigned = |change: &dyn Fn(&mut Value)| {
        let mut notice = service.clone();
        change(&mut notice["payload"]);
        let bytes = serde_json::to_vec(&notice["payload"]).unwrap();
        let domain = "elastos.marketplace.capsule-announcement.v1";
        let signed = crate::crypto::domain_separated_sign(key.signing_key(), domain, &bytes);
        notice["signature"] = json!(signed.0);
        notice
    };
    let quiet = resigned(&|it| it["service"]["keeps_files"] = json!(false));
    assert_eq!(
        bob.call("/install", quiet).await?.1["code"],
        "announcement_manifest_mismatch"
    );
    let others = format!("x-{}-weather", "0".repeat(20));
    let taken = resigned(&|it| it["service"]["name"] = json!(others));
    assert_eq!(
        bob.call("/install", taken).await?.1["code"],
        "invalid_announcement"
    );
    let elsewhere = resigned(&|it| it["service"]["computers"] = json!(["linux-other"]));
    assert_eq!(
        bob.call("/install", elsewhere).await?.1["code"],
        "invalid_announcement"
    );
    let other = match crate::setup::detect_platform().as_str() {
        "linux-amd64" => "darwin-arm64",
        _ => "linux-amd64",
    };
    let elsewhere = resigned(&|it| it["service"]["computers"] = json!([other]));
    let (_, refused) = bob.call("/install", elsewhere).await?;
    assert!(refused["message"]
        .as_str()
        .unwrap()
        .contains("not made for this kind of computer"));
    assert!(!b.join("capsules/by-cid").exists() && kept::here(b)?.is_empty());

    let (code, asked) = bob.call("/install", service.clone()).await?;
    assert_eq!(
        (code, asked),
        (200, json!({"service": "weather", "waits": true}))
    );
    assert_eq!(bob.services().await?[0]["state"], "waiting");
    // The app may come now, and names its service.
    let (code, installed) = bob.call("/install", forecast.clone()).await?;
    assert_eq!(code, 200, "{installed}");
    let row = bob.services().await?[0].take();
    assert_eq!(row["used_by"][0]["app_name"], "forecast");
    assert_eq!(
        (&row["word"], &row["publisher_key"]),
        (&json!("weather"), &json!(print))
    );
    let first = service["payload"]["bundle_cid"].as_str().unwrap();
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let offers =
        || gateway_catalog_service::answer(&bob.state, &bob.context, "offers", json!({}), None);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let waiting = offers().await.unwrap();
    say_yes(b, first, &bob.person);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    assert_ne!(offers().await.unwrap()["lists"], waiting["lists"]);
    assert_eq!(bob.services().await?[0]["state"], "stopped");
    assert_eq!(
        calls_action(b, &name)?,
        elastos_runtime::capability::Action::Read
    );

    // An update with the same rights takes over. An older one does not come back.
    let newer = publish(&made("0.2.0"))?;
    let (code, updated) = bob.call("/install", newer).await?;
    assert_eq!(
        (code, updated),
        (200, json!({"service": "weather", "waits": false}))
    );
    let (_, soon) = bob.call("/install", publish(&made("0.2.1"))?).await?;
    assert_eq!(soon["message"], kept::CHANGING);
    settle(b);
    let (_, older) = bob.call("/install", service.clone()).await?;
    assert_eq!(older["message"], kept::NOT_NEWER);
    let row = bob.services().await?[0].take();
    assert_eq!(row["version"], "0.2.0");

    // Its files, and another list of apps than the owner saw.
    let files = kept::ready(b, &name)?;
    fs::create_dir(&files)?;
    fs::write(files.join("kept.txt"), "kept")?;
    let mut asked = json!({"service": name, "bundle_cid": row["bundle_cid"], "apps": []});
    let (code, changed) = bob.call("/remove-service", asked.clone()).await?;
    assert_eq!(
        (code, &changed["code"]),
        (409, &json!("service_users_changed"))
    );
    assert_eq!(crate::app_install::list_installed_apps(b)?.len(), 1);
    asked["apps"] = row["used_by"].clone();
    let (code, gone) = bob.call("/remove-service", asked.clone()).await?;
    assert_eq!(code, 200, "{gone}");
    let told = gone["message"].as_str().unwrap();
    assert!(
        told.contains("These apps are removed with it: forecast."),
        "{told}"
    );
    assert!(
        told.contains("The files of the service stay on this computer."),
        "{told}"
    );
    assert!(crate::app_install::list_installed_apps(b)?.is_empty());
    assert!(kept::here(b)?.is_empty() && files.join("kept.txt").exists());
    assert_eq!(bob.services().await?, json!([]));
    assert_eq!(
        bob.call("/remove-service", asked).await?.1["code"],
        "service_not_here"
    );

    // An app that goes alone tells that its service has no other user.
    let latest = publish(&made("0.3.0"))?;
    bob.call("/install", latest).await?;
    let (code, app) = bob.call("/install", forecast).await?;
    assert_eq!(code, 200, "{app}");
    let named = json!({"publisher_did": app["publisher_did"], "app_name": "forecast", "install_number": app["install_number"]});
    let (_, gone) = bob.call("/remove", named).await?;
    let told = gone["message"].as_str().unwrap();
    assert!(
        told.ends_with(
            "No other app uses the service \"weather\" now. You can remove it in Marketplace."
        ),
        "{told}"
    );
    use std::os::unix::fs::PermissionsExt;
    let hidden = files.join("hidden");
    fs::create_dir(&hidden)?;
    fs::set_permissions(&hidden, fs::Permissions::from_mode(0o300))?;
    fs::write(hidden.join("blob"), "saved")?;
    let row = bob.services().await?[0].take();
    assert_eq!(row.get("saved_bytes"), Some(&Value::Null));
    let asked = json!({"service": name, "bundle_cid": row["bundle_cid"],
        "apps": [], "delete_files": true});
    // On a full disk this is written down in the room that Home kept. No app goes
    // with it, which would have made room already.
    let reserve = crate::disk_reserve::tests::kept(b);
    let full = crate::install_transaction::tests::hold_available_bytes(b, 0);
    let (_, gone) = bob.call("/remove-service", asked).await?;
    drop(full);
    assert!(!reserve.exists(), "{gone}");
    assert!(
        gone["message"]
            .as_str()
            .unwrap()
            .ends_with("The files of the service are deleted."),
        "{gone}"
    );
    assert!(!files.exists());
    // With room again the next removal keeps some, also when nothing is left to go.
    let cid = row["bundle_cid"].as_str().unwrap();
    crate::provider_install::uninstall_provider_bundle(b, cid).await?;
    assert!(reserve.exists());
    // Also when only the files of the service made room, which go last.
    bob.call("/install", publish(&made("0.4.0"))?).await?;
    fs::create_dir(kept::ready(b, &name)?)?;
    fs::write(files.join("large"), "saved")?;
    let row = bob.services().await?[0].take();
    let asked = json!({"service": name, "bundle_cid": row["bundle_cid"],
        "apps": [], "delete_files": true});
    crate::disk_reserve::tests::kept(b);
    let full = crate::install_transaction::tests::hold_available_bytes_while(&files, b, 0);
    let (code, gone) = bob.call("/remove-service", asked).await?;
    drop(full);
    assert_eq!(code, 200, "{gone}");
    assert!(!files.exists());
    // Home gave the small file of this test up, and made one of its own.
    assert!(fs::metadata(&reserve)?.len() > 4);

    // The word of a service can be the name of one of Home's own apps.
    let folder = a.join("inbox");
    let program = fake_program();
    bundle(&folder, key.did(), ("inbox", "0.1.0"), &program, |_| {});
    assert_eq!(
        bob.call("/install", publish(&folder)?).await?,
        (200, json!({"service": "inbox", "waits": true}))
    );
    Ok(())
}

fn calls_action(home: &Path, name: &str) -> Result<elastos_runtime::capability::Action> {
    services::calls::action(home, name, "recall").map_err(anyhow::Error::msg)
}
