#![cfg(unix)]

use crate::{
    api::{gateway::*, server::tests::test_server},
    app_catalog::{publish_catalog_app, publish_catalog_revocation, CatalogAppEntry},
    app_catalog_sync::{refresh_publisher_catalog, watch_withdrawals, RefreshError, Waits},
    app_install::*,
    auth,
    bundle_admission::BundleRefusal,
    bundle_revocation::record_revocations,
    bundle_start_tests::{wait_capsule_running, withdrawal, APP_RUNTIME, CATALOG_LOOPBACK},
    publisher_key::open_publisher_key,
    resource_bridge::BridgePrincipal,
    runtime::Runtime,
    stage_cmd::*,
};
use anyhow::Result;
use axum::{body::Body, http::Request};
use elastos_common::localhost::*;
use elastos_compute::providers::ComponentProvider;
use elastos_runtime::{
    capability::{
        pending::GrantDuration, Action, CapabilityManager, CapabilityStore, PendingRequestStore,
        ResourceId, TokenConstraints,
    },
    primitives::{audit::AuditLog, metrics::MetricsManager},
    provider::ProviderRegistry,
    session::{SessionId, SessionRegistry, SessionType},
};
use serde_json::{json, Value};
use std::{fs, future::Future, path::Path, sync::Arc};
use tower::ServiceExt;

mod update_news;

pub(crate) fn publish(dir: &Path, version: &str, wide: bool) -> Result<CatalogAppEntry> {
    let folder = dir.join(version);
    write_component(&folder, "notes-app", version, wide, None)?;
    Ok(publish_catalog_app(dir, &folder)?.entries.pop().unwrap())
}

/// Signs an app as releases before `record.json` did: beside the app and with
/// nothing inside. Only such files can carry the signatures of two publishers.
/// Since then an app names its one publisher itself.
fn sign_without_record(
    signer: &Path,
    folder: &Path,
    out: Option<&Path>,
) -> Result<crate::publisher_key::SignedBundle> {
    let record = folder.join("record.json");
    if record.exists() {
        fs::remove_file(record)?;
    }
    let key = open_publisher_key(signer)?;
    let cid = bundle_cid(folder)?;
    let signature_file = out.map_or_else(|| folder.with_extension("sig.json"), Path::to_owned);
    fs::write(
        &signature_file,
        crate::bundle_admission::tests::signed(&cid, key.signing_key()),
    )?;
    Ok(crate::publisher_key::SignedBundle {
        cid,
        signer_did: key.did().into(),
        fingerprint: key.fingerprint().into(),
        signature_file,
        record_inside: false,
    })
}

/// [`publish`] for an app from before `record.json`.
fn publish_without_record(dir: &Path, version: &str) -> Result<CatalogAppEntry> {
    let mut entry = publish(dir, version, false)?;
    let signed = sign_without_record(dir, &dir.join(version), None)?;
    entry.bundle_signature_json = fs::read_to_string(signed.signature_file)?;
    entry.bundle_cid = signed.cid;
    Ok(entry)
}

pub(crate) fn write_component(
    folder: &Path,
    name: &str,
    version: &str,
    wide: bool,
    pin: Option<(&str, &str)>,
) -> Result<()> {
    fs::create_dir_all(folder)?;
    let mut manifest: Value =
        serde_json::from_str(&crate::runtime::tests::component_manifest_json(name))?;
    if let Some((child, cid)) = pin {
        manifest["requires"] = json!([{"name":child, "kind":"capsule", "cid":cid}]);
    }
    manifest["version"] = version.into();
    elastos_common::name_app_interfaces_in(&mut manifest);
    if wide {
        manifest["asks"] =
            json!([{"resource":"localhost://Users/self/Documents/*","actions":["write"]}]);
    }

    let wasm = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))?;
    fs::write(folder.join("capsule.json"), manifest.to_string())?;
    fs::write(folder.join("app.component.wasm"), wasm)?;
    Ok(())
}

pub(crate) async fn runtime(data: &Path) -> Result<Arc<Runtime>> {
    let storage = elastos_storage::providers::LocalFSProvider::new(data.join("storage")).await?;
    let rt = Runtime::with_providers_and_component(
        Arc::new(storage),
        vec![],
        Some(Arc::new(ComponentProvider::new())),
    );
    rt.configure_capsule_admission(data, &[], false).await?;
    Ok(Arc::new(rt))
}

fn state(data: &Path, write: bool) -> Result<()> {
    let user = &auth::load_auth_state(data)?.sessions[0].grant.principal_id;
    let root = auth::principal_localhost_root(user);
    // Where the running app of this publisher finds it.
    let config: toml::Table = fs::read_to_string(data.join("config.toml"))?.parse()?;
    let did = config["trusted_publishers"][0]["did"].as_str().unwrap();
    let written = format!("{root}/.AppData/notes-app/state.json");
    let app = crate::app_data::AppData::new(did, "notes-app");
    let uri = app.own_address(&written).unwrap();
    assert_ne!(uri, written);
    let path = rooted_localhost_fs_path(data, &uri).unwrap();
    let bytes = br#"{"draft":"first note"}"#;
    if write {
        auth::store_test_principal_root_protection(data, user);
        auth::write_principal_root_object(data, user, &root, &uri, &path, bytes)?;
    }
    assert_ne!(fs::read(&path)?, bytes);
    assert_eq!(
        auth::read_principal_root_object(data, user, &root, &uri, &path)?,
        bytes
    );
    Ok(())
}

async fn server(
    rt: &Arc<Runtime>,
    data: &Path,
    secret: Option<String>,
) -> (
    axum::Router,
    String,
    Arc<CapabilityManager>,
    Arc<PendingRequestStore>,
) {
    let audit = Arc::new(AuditLog::new());
    let sessions = Arc::new(SessionRegistry::new(audit.clone()));
    let shell = sessions.create_session(SessionType::Shell, None).await;
    let store = Arc::new(CapabilityStore::new());
    let caps = Arc::new(CapabilityManager::new(
        store.clone(),
        audit.clone(),
        Arc::new(MetricsManager::new()),
    ));
    let pending = Arc::new(PendingRequestStore::new(audit));
    let providers = Arc::new(ProviderRegistry::new());
    rt.set_provider_registry(
        providers.clone(),
        caps.clone(),
        pending.clone(),
        data.into(),
    )
    .await;
    let app = test_server(
        rt.clone(),
        sessions,
        caps.clone(),
        store,
        pending.clone(),
        Some(data.into()),
        secret,
    );
    // The server keeps the providers, as Home does.
    let app = app.layer(axum::Extension(providers));
    (app, shell.token, caps, pending)
}

fn gateway_state(data: &Path) -> GatewayState {
    GatewayState {
        provider_registry: None,
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        collaboration_discovery_service: None,
        carrier_endpoint: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Default::default(),
        cache_dir: data.into(),
        data_dir: data.into(),
    }
}

async fn open(data: &Path) -> Result<Value> {
    let router = gateway_router(gateway_state(data));
    let grant = &auth::load_auth_state(data)?.sessions[0].grant;
    let body = json!({"request_id":"open","capsule":"home-desk","interface":"elastos.shell.gui",
        "method":"capsule.open","input":{"target":"notes-app"}});
    let request = Request::post("/api/capsules/interfaces/invoke")
        .header("host", "localhost")
        .header("origin", "null")
        .header(
            "x-elastos-home-token",
            test_app_token(data, "home-desk", grant)?,
        )
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))?;
    let response = router.oneshot(request).await?;
    Ok(serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 65536).await?,
    )?)
}

async fn install(data: &Path, rt: &Runtime, remote: &Path, old: &CatalogAppEntry) -> Result<()> {
    let sig = data.join("signature.json");
    fs::write(&sig, &old.bundle_signature_json)?;
    let staged = stage_bundle(rt, data, &remote.join("0.1.0"), &sig).await?;
    provider_lifecycle_for_start_test(data, "apps/install", json!({"cid":staged.cid})).await;
    let mut grant = auth::load_auth_state(data)?.sessions.remove(0).grant;
    grant.apps.push("home-desk".into());
    auth::store_session_grant(data, grant)?;
    write_desktop(data)
}

fn write_desktop(data: &Path) -> Result<()> {
    fs::create_dir_all(data.join("capsules/home-desk"))?;
    fs::write(
        data.join("capsules/home-desk/capsule.json"),
        include_bytes!("../../../../capsules/home-desk/capsule.json"),
    )?;
    fs::write(
        data.join("capsules/home-desk/home-desk.component.wasm"),
        b"\0asm",
    )?;
    fs::write(
        data.join("components.json"),
        r#"{"external":{"home-desk":{"install_path":"capsules/home-desk","platforms":{}}},"capsules":{},"profiles":{}}"#,
    )?;
    Ok(())
}

#[tokio::test]
async fn update_revoke_and_restart() -> Result<()> {
    if std::env::var_os("CC4_RESTART_DIR").is_some() {
        Box::pin(restarted_process()).await
    } else {
        Box::pin(journey()).await
    }
}

async fn restarted_process() -> Result<()> {
    let data = std::path::PathBuf::from(std::env::var("CC4_RESTART_DIR")?);
    let cid = std::env::var("CC4_RESTART_CID")?;
    let fresh = runtime(&data).await?;
    let user = &auth::load_auth_state(&data)?.sessions[0].grant.principal_id;
    let who = Some(BridgePrincipal::for_test(user));
    let refusal = fresh
        .start_resident_by_bundle(&data, &cid, who)
        .await
        .unwrap_err();
    anyhow::ensure!(refusal.code() == "bundle_revoked", "{refusal}");
    anyhow::ensure!(
        fresh
            .run_by_bundle(&data, &cid, vec![], None)
            .await
            .unwrap_err()
            == refusal,
        "run_by_bundle admitted a revoked bundle"
    );
    let slot = data.join("capsules/by-cid").join(&cid);
    anyhow::ensure!(
        run_staged_folder(&fresh, &data, &slot, vec![])
            .await
            .unwrap_err()
            == refusal,
        "run_staged_folder admitted a revoked bundle"
    );
    // After a restart the owner's files stay closed until Home is unlocked.
    anyhow::ensure!(state(&data, false).is_err(), "a locked Home was read");
    crate::auth::archive_custody::unlock_fixture(&data);
    state(&data, false)?;
    Ok(())
}

fn prove_restarted_home(data: &Path, cid: &str) -> Result<()> {
    let mut child = std::process::Command::new(std::env::current_exe()?);
    child
        .args([
            "--exact",
            "cc4_update_revoke_tests::update_revoke_and_restart",
            "--nocapture",
        ])
        .env("CC4_RESTART_DIR", data)
        .env("CC4_RESTART_CID", cid);
    let output = child.output()?;
    anyhow::ensure!(
        output.status.success(),
        "restarted Home admitted the revoked bundle\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

pub(crate) async fn homes(
    remote: &Path,
    data: &Path,
) -> Result<(
    Arc<Runtime>,
    crate::publisher_key::PublisherKey,
    crate::publisher_key::PublisherKey,
    crate::sources::TrustedSource,
)> {
    let key = open_publisher_key(remote)?;
    let other = open_publisher_key(data)?;
    let trust = |k: &crate::publisher_key::PublisherKey| {
        format!(
            "[[trusted_publishers]]\ndid={:?}\nfingerprint={:?}\napproved_at=1\n",
            k.did(),
            k.fingerprint()
        )
    };
    fs::write(data.join("config.toml"), trust(&key) + &trust(&other))?;
    let source = serde_json::from_value(json!({"name":"publisher","publisher_dids":[key.did()]}))?;
    Ok((runtime(data).await?, key, other, source))
}

async fn journey() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, key, other, source) = homes(remote, data).await?;
    let refresh = || {
        Box::pin(CATALOG_LOOPBACK.scope(
            remote.into(),
            refresh_publisher_catalog(&rt, data, key.did(), [&source]),
        ))
    };
    let old = publish(remote, "0.1.0", false)?;
    assert_eq!(refresh().await?, 1);
    install(data, &rt, remote, &old).await?;
    let grant = &auth::load_auth_state(data)?.sessions[0].grant;
    let (app, shell, caps, pending) = server(&rt, data, None).await;
    let launch = || Box::pin(APP_RUNTIME.scope((app.clone(), shell.clone()), open(data)));
    let active = || list_installed_apps(data).unwrap().remove(0).active_cid;
    let start = async |cid: &str| -> Result<String> {
        assert_eq!(active(), cid);
        let reply = launch().await?;
        let id = reply["output"]["capsule_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{reply}"));
        wait_capsule_running(&rt, id).await;
        let row = rt.get_capsule(id).await.unwrap();
        assert_eq!(row.bundle_cid.as_deref(), Some(cid));
        assert_eq!(row.principal.as_ref(), Some(&grant.principal_id));
        Ok(id.into())
    };
    let id = start(&old.bundle_cid).await?;
    state(data, true)?;
    rt.stop_capsule_by_id(&id).await?;
    let next = publish(remote, "0.2.0", false)?;
    let cid = &next.bundle_cid;
    let file = publisher_artifacts_path(remote).join(next.archive_path);
    let bytes = fs::read(&file)?;
    fs::remove_file(&file)?;
    assert_eq!(
        refresh().await.unwrap_err().downcast_ref(),
        Some(&RefreshError::Download)
    );
    let id = start(&old.bundle_cid).await?;
    state(data, false)?;
    rt.stop_capsule_by_id(&id).await?;
    fs::write(file, bytes)?;
    assert_eq!(refresh().await?, 2);
    state(data, false)?;
    let downgrade = install_or_update_staged_app(&rt, data, &old.bundle_cid)
        .await
        .unwrap_err();
    assert_eq!(downgrade.to_string(), "Cannot downgrade an installed app");
    record_revocations(data, &[withdrawal(other.signing_key(), cid)])?;
    let id = start(cid).await?;
    let row = || {
        capsule_catalog_snapshot(data)["capsules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == "notes-app")
            .unwrap()
            .clone()
    };
    assert_eq!(row()["active_cid"], *cid);
    assert_eq!(row()["version"], "0.2.0");
    let running = rt.get_capsule(&id).await.unwrap();
    assert_eq!(running.handle.unwrap().manifest.version, "0.2.0");
    let resource = ResourceId::new("elastos://content/notes");
    let ask = pending
        .create_request(SessionId::from_string(&id), resource.clone(), Action::Read)
        .await;
    let token = caps.grant(
        &id,
        resource,
        Action::Read,
        TokenConstraints::default(),
        None,
    );
    pending
        .grant_request(ask.id.as_str(), token.clone(), GrantDuration::Session)
        .await
        .unwrap();
    assert!(caps.can_still_validate(&token).await);
    let catalog = publisher_root_path(remote).join("app-catalog.json");
    let replay = fs::read(&catalog)?;
    publish_catalog_revocation(remote, cid, "Withdrawn")?;
    assert_eq!(refresh().await?, 3);
    assert_eq!(
        rt.get_capsule(&id).await.unwrap().cause.as_deref(),
        Some("revoked")
    );
    assert!(!caps.can_still_validate(&token).await);
    fs::write(catalog, replay)?;
    assert_eq!(refresh().await.unwrap_err().to_string(), "Stale catalog");
    assert_eq!(row()["launchable"], false);
    assert_eq!(row()["description"], "Revoked by publisher: Withdrawn");
    assert_eq!(launch().await?["code"], "bundle_revoked");
    let actor = format!("bundle:{cid}");
    let mut approved = grant.clone();
    approved.apps.push(actor.clone());
    auth::store_session_grant(data, approved.clone())?;
    let token = test_app_token(data, &actor, &approved)?;
    let body = json!({"bundle_cid":cid,"launch_grant":token}).to_string();
    let (status, text) =
        crate::bundle_start_tests::http(&app, &shell, "POST", "/api/capsules", None, Some(&body))
            .await;
    assert_eq!(status, 403, "{text}");
    assert_eq!(
        serde_json::from_str::<Value>(&text)?["code"],
        "bundle_revoked"
    );
    prove_restarted_home(data, cid)?;
    let fresh = runtime(data).await?;
    let who = || Some(BridgePrincipal::for_test(&grant.principal_id));
    state(data, false)?;

    let store = data.join("ElastOS/System/Auth/bundle-revocations.json");
    let saved = fs::read(&store)?;
    let old = &old.bundle_cid;
    let closed = async || {
        let failed = fresh
            .start_resident_by_bundle(data, old, who())
            .await
            .unwrap_err();
        assert!(matches!(failed, BundleRefusal::Store(_)), "{failed}");
    };
    fs::write(&store, b"{")?;
    closed().await;
    let mut oversized = saved.clone();
    oversized.resize(256 * 1024 + 1, b' ');
    fs::write(&store, oversized)?;
    closed().await;
    let copy = data.join("copy");
    fs::write(&copy, &saved)?;
    fs::remove_file(&store)?;
    std::os::unix::fs::symlink(copy, &store)?;
    closed().await;
    fs::remove_file(&store)?;
    fs::write(&store, saved)?;

    Ok(())
}

#[tokio::test]
async fn owner_approval_and_revocation_races() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, key, _other, source) = homes(remote, data).await?;
    let refresh = || {
        Box::pin(CATALOG_LOOPBACK.scope(
            remote.into(),
            refresh_publisher_catalog(&rt, data, key.did(), [&source]),
        ))
    };
    let old = publish(remote, "0.1.0", false)?;
    assert_eq!(refresh().await?, 1);
    install(data, &rt, remote, &old).await?;
    let grant = &auth::load_auth_state(data)?.sessions[0].grant;
    let old = &old.bundle_cid;
    let cid = &publish(remote, "0.2.0", false)?.bundle_cid;
    assert_eq!(refresh().await?, 2);
    let active = || list_installed_apps(data).unwrap().remove(0).active_cid;
    assert_eq!(active(), *cid);
    let who = || Some(BridgePrincipal::for_test(&grant.principal_id));
    let wide = publish(remote, "0.3.0", true)?.bundle_cid;
    refresh().await?;
    assert_eq!(active(), *cid);
    let cards = inbox_request_entries_for_test(
        data,
        &grant.principal_id,
        Some(&grant.proof_binding_id),
        auth::PrincipalKind::Human,
    )
    .await;
    assert!(cards
        .iter()
        .any(|(id, _, body)| id == &format!("app-update-request:{wide}")
            && body.contains("Write personal files in self's Documents folder")
            // Only the new wish decides, so it comes first. This app asked for
            // nothing before, and the card does not say that it did.
            && body.starts_with(
                "This version asks for something new\nWrite personal files in self's Documents"
            )
            && !body.contains("You allowed it before")));
    // A declined update stays declined. The next refresh does not ask again,
    // and the owner can still ask for it.
    clear_pending_app_update(data, &wide)?;
    let pending = || list_installed_apps(data).unwrap().remove(0).pending_update;
    refresh().await?;
    assert_eq!(active(), *cid);
    assert_eq!(pending(), None);
    // A refresh that passed its first check before the denial ends here.
    offer_staged_update(&rt, data, &wide).await?;
    assert_eq!(pending(), None);
    install_or_update_staged_app(&rt, data, &wide).await?;
    assert_eq!(pending().unwrap().cid, wide);
    approve_pending_app_update(&rt, data, &wide).await?;
    assert_eq!(active(), wide);
    let fresh = runtime(data).await?;
    let race = crate::bundle_start_tests::revoke_during_resident_start(
        &fresh,
        data,
        &wide,
        who(),
        withdrawal(key.signing_key(), &wide),
    )
    .await;
    assert!(matches!(race, Err(BundleRefusal::Revoked { .. })));
    assert_eq!(
        fresh.list_capsules().await[0].cause.as_deref(),
        Some("revoked")
    );

    let folder = remote.join("0.1.0");
    let path = folder.join("capsule.json");
    let mut root: Value = serde_json::from_slice(&fs::read(&path)?)?;
    root["name"] = json!("root");
    root["requires"] = json!([{"name":"notes-app","kind":"capsule","cid":old}]);
    fs::write(path, root.to_string())?;
    let entry = publish_catalog_app(remote, &folder)?.entries.pop().unwrap();
    let sig = data.join("root.sig");
    fs::write(&sig, entry.bundle_signature_json)?;
    let staged = stage_bundle(&fresh, data, &folder, &sig).await?;
    let (running, _) = fresh
        .start_resident_by_bundle(data, &staged.cid, who())
        .await?;
    fresh.stop_capsule_by_id(running.id.as_str()).await?;
    record_revocations(data, &[withdrawal(key.signing_key(), old)])?;
    let error = fresh
        .start_resident_by_bundle(data, &staged.cid, who())
        .await
        .unwrap_err();
    assert!(
        matches!(error, BundleRefusal::Requirement { refusal, .. } if refusal.code() == "bundle_revoked")
    );
    Ok(())
}

/// Inbox and the app list stop asking about an update that its publisher
/// withdrew. The version that works stays, and a newer update is offered.
#[tokio::test]
async fn a_withdrawn_update_is_no_longer_offered() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, key, other, source) = homes(remote, data).await?;
    let refresh = || {
        Box::pin(CATALOG_LOOPBACK.scope(
            remote.into(),
            refresh_publisher_catalog(&rt, data, key.did(), [&source]),
        ))
    };
    let old = publish(remote, "0.1.0", false)?;
    install(data, &rt, remote, &old).await?;
    let grant = &auth::load_auth_state(data)?.sessions[0].grant;
    let asked = async || -> Vec<String> {
        inbox_request_entries_for_test(
            data,
            &grant.principal_id,
            Some(&grant.proof_binding_id),
            auth::PrincipalKind::Human,
        )
        .await
        .into_iter()
        .filter(|(_, kind, _)| kind == "app_update_request")
        .map(|(id, ..)| id)
        .collect()
    };
    let row = || {
        let list = capsule_catalog_snapshot(data);
        let mut rows = list["capsules"].as_array().unwrap().iter();
        rows.find(|row| row["name"] == "notes-app").unwrap().clone()
    };
    let wide = publish(remote, "0.2.0", true)?.bundle_cid;
    refresh().await?;
    // Another publisher's withdrawal of the same files says nothing about it.
    record_revocations(data, &[withdrawal(other.signing_key(), &wide)])?;
    assert_eq!(asked().await, [format!("app-update-request:{wide}")]);
    assert_eq!(row()["update_pending"], true);
    assert_eq!(
        row()["description"],
        "Review the permissions for version 0.2.0 in Inbox."
    );

    publish_catalog_revocation(remote, &wide, "Withdrawn")?;
    refresh().await?;
    assert!(asked().await.is_empty(), "{:?}", asked().await);
    let now = row();
    assert_eq!(now["update_pending"], false);
    assert_eq!(
        now["description"],
        "The publisher withdrew version 0.2.0. You keep 0.1.0."
    );
    assert_eq!(now["active_cid"], old.bundle_cid);
    assert_eq!(now["launchable"], true);

    let next = publish(remote, "0.3.0", true)?.bundle_cid;
    refresh().await?;
    assert_eq!(asked().await, [format!("app-update-request:{next}")]);
    assert_eq!(row()["update_pending"], true);
    Ok(())
}

/// A publisher can hand out one list in many places. All of them say the same,
/// and Home learns it however many answer.
#[tokio::test]
async fn a_withdrawal_arrives_from_any_number_of_places() -> Result<()> {
    const WITHDRAWN: u64 = 40;
    let publisher = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (remote, data) = (publisher.path(), home.path());
    let (rt, key, _, source) = homes(remote, data).await?;
    let old = publish(remote, "0.1.0", false)?;
    install(data, &rt, remote, &old).await?;
    for number in 1..WITHDRAWN {
        publish_catalog_revocation(remote, &lab_cid_for(number), "Withdrawn")?;
    }
    publish_catalog_revocation(remote, &old.bundle_cid, "Withdrawn")?;
    let places = crate::bundle_revocation::MAX_REVOCATIONS / WITHDRAWN as usize + 1;
    let refresh = refresh_publisher_catalog(&rt, data, key.did(), vec![&source; places]);
    CATALOG_LOOPBACK
        .scope(remote.into(), Box::pin(refresh))
        .await?;
    let known = crate::bundle_revocation::load_revocations(data)?;
    assert_eq!(known.len(), WITHDRAWN as usize);
    assert!(known.contains_key(&(key.did().into(), old.bundle_cid)));
    Ok(())
}

async fn remove(data: &Path, did: &str) -> Result<(u16, Value)> {
    let apps = list_installed_apps(data)?;
    let app = apps.iter().find(|app| app.publisher_did == did);
    let body = json!({"publisher_did":did,"app_name":"notes-app",
        "install_number":app.map_or(0, |app| app.install_number)});
    home_apps(data, "remove", body).await
}

/// What the owner's terminal asks Home to do with an app.
async fn home_apps(data: &Path, action: &str, body: Value) -> Result<(u16, Value)> {
    let grant = &auth::load_auth_state(data)?.sessions[0].grant;
    let request = Request::post(format!("/api/home/apps/{action}"))
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("sec-fetch-site", "same-origin")
        .header("referer", "http://localhost/home/")
        .header("x-elastos-home-token", test_app_token(data, "home", grant)?)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))?;
    let response = gateway_router(gateway_state(data)).oneshot(request).await?;
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 65536).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

#[tokio::test]
async fn removing_an_app_keeps_its_data_and_a_withdrawal() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, key, _other, source) = homes(remote, data).await?;
    let did = key.did();
    let refresh = || {
        Box::pin(CATALOG_LOOPBACK.scope(
            remote.into(),
            refresh_publisher_catalog(&rt, data, did, [&source]),
        ))
    };
    let old = publish(remote, "0.1.0", false)?;
    install(data, &rt, remote, &old).await?;
    let old = &old.bundle_cid;
    let next = publish(remote, "0.2.0", false)?.bundle_cid;
    let user = auth::load_auth_state(data)?.sessions[0]
        .grant
        .principal_id
        .clone();
    let who = || Some(BridgePrincipal::for_test(&user));
    let (_app, _shell, caps, pending) = server(&rt, data, None).await;

    // Runtime ends the running copy and the right it was given.
    let (running, _) = rt.start_resident_by_bundle(data, old, who()).await?;
    let id = running.id.to_string();
    wait_capsule_running(&rt, &id).await;
    let resource = ResourceId::new("elastos://content/notes");
    let ask = pending
        .create_request(SessionId::from_string(&id), resource.clone(), Action::Read)
        .await;
    let token = caps.grant(
        &id,
        resource,
        Action::Read,
        TokenConstraints::default(),
        None,
    );
    pending
        .grant_request(ask.id.as_str(), token.clone(), GrantDuration::Session)
        .await
        .unwrap();
    let number = list_installed_apps(data)?[0].install_number;
    assert!(rt
        .stop_installed_app("did:key:other", "notes-app", number)
        .await?
        .is_empty());
    // A removal of an earlier installation leaves this copy alone.
    assert!(rt
        .stop_installed_app(did, "notes-app", number - 1)
        .await?
        .is_empty());
    assert!(caps.can_still_validate(&token).await);
    assert_eq!(
        rt.stop_installed_app(did, "notes-app", number).await?,
        [id.as_str()]
    );
    let row = rt.get_capsule(&id).await.unwrap();
    assert_eq!(row.cause.as_deref(), Some("stopped: removed"));
    assert!(!caps.can_still_validate(&token).await);

    // Home takes it off the list and keeps the owner's saved data.
    state(data, true)?;
    let (status, body) = remove(data, did).await?;
    assert_eq!(
        (status, &body["saved_data"]),
        (200, &json!("kept")),
        "{body}"
    );
    assert!(list_installed_apps(data)?.is_empty());
    state(data, false)?;
    assert_eq!(remove(data, did).await?.1["code"], "app_not_installed");
    // A refresh, even one already downloading, does not bring it back.
    refresh().await?;
    let sig = data.join("next.sig");
    let entry = crate::app_catalog::verify_catalog_envelope(&fs::read(
        publisher_root_path(remote).join("app-catalog.json"),
    )?)?;
    fs::write(&sig, &entry.entries[0].bundle_signature_json)?;
    stage_bundle(&rt, data, &remote.join("0.2.0"), &sig).await?;
    offer_staged_update(&rt, data, &next).await?;
    assert!(list_installed_apps(data)?.is_empty());

    // Installed again, it opens with the same data. The removal finishes also
    // when the caller goes away, and still keeps the data.
    install_or_update_staged_app(&rt, data, &next).await?;
    state(data, false)?;
    tokio::select! {
        biased;
        done = remove(data, did) => panic!("not interrupted: {done:?}"),
        () = std::future::ready(()) => {}
    }
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !list_installed_apps(data).unwrap().is_empty()
            || !open_removals(data).unwrap().is_empty()
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await?;
    state(data, false)?;

    // A withdrawal outlives the removal.
    install_or_update_staged_app(&rt, data, &next).await?;
    publish_catalog_revocation(remote, &next, "Withdrawn")?;
    refresh().await?;
    assert_eq!(remove(data, did).await?.0, 200);
    let refused = install_or_update_staged_app(&rt, data, &next)
        .await
        .unwrap_err();
    assert!(
        matches!(refused.downcast_ref(), Some(BundleRefusal::Revoked { .. })),
        "{refused:#}"
    );
    assert!(rt
        .start_resident_by_bundle(data, &next, who())
        .await
        .is_err());
    Ok(())
}

/// Nobody types a command here. Home asks the publisher of an installed app at
/// once when it starts, and again after each wait. It learns only what was
/// withdrawn: a new version waits for the owner.
#[tokio::test]
async fn home_learns_of_a_withdrawal_by_itself() -> Result<()> {
    use std::time::Duration;
    async fn asked(file: std::path::PathBuf) {
        while !file.is_file() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, key, _, _) = homes(remote, data).await?;
    let old = publish(remote, "0.1.0", false)?;
    install(data, &rt, remote, &old).await?;
    // Marketplace keeps the publisher's device with the app that it installs.
    let device = iroh::EndpointAddr::new(iroh::SecretKey::from_bytes(&[7; 32]).public());
    let ticket = crate::carrier::tests::encode_ticket_for(device);
    remember_publisher(data, key.did(), ticket)?;
    let user = auth::load_auth_state(data)?.sessions[0]
        .grant
        .principal_id
        .clone();
    let start = || {
        let who = Some(BridgePrincipal::for_test(&user));
        Box::pin(rt.start_resident_by_bundle(data, &old.bundle_cid, who))
    };
    let knows = |cid: &str| {
        let withdrawn = crate::bundle_revocation::load_revocations(data).unwrap();
        withdrawn.contains_key(&(key.did().into(), cid.into()))
    };
    let watch = |every: Duration, until: std::pin::Pin<Box<dyn Future<Output = ()>>>| {
        let waits = Waits {
            again: every,
            every,
        };
        let home =
            CATALOG_LOOPBACK.scope(remote.into(), watch_withdrawals(data.into(), None, waits));
        async move {
            tokio::select! {
                () = home => unreachable!("Home stopped asking"),
                done = tokio::time::timeout(Duration::from_secs(20), until) => done,
            }
        }
    };
    // At its start. The wait after it is longer than this test.
    let other = crate::bundle_admission::tests::CID_A;
    publish_catalog_revocation(remote, other, "Withdrawn")?;
    publish(remote, "0.2.0", false)?;
    let cursor = data.join("ElastOS/System/Auth/publisher-catalog-cursors.json");
    watch(Duration::from_secs(3600), Box::pin(asked(cursor.clone()))).await?;
    assert!(knows(other));
    assert_eq!(list_installed_apps(data)?[0].active_cid, old.bundle_cid);
    let (running, _) = start().await?;
    wait_capsule_running(&rt, running.id.as_str()).await;
    rt.stop_capsule_by_id(running.id.as_str()).await?;

    // While it runs. The first time that it asks, nothing new is withdrawn.
    fs::remove_file(&cursor)?;
    let (from, state, cid) = (remote.to_owned(), data.to_owned(), old.bundle_cid.clone());
    let seen = asked(cursor);
    let learned = async move {
        seen.await;
        publish_catalog_revocation(&from, &cid, "Withdrawn").unwrap();
        let did = open_publisher_key(&from).unwrap().did().to_owned();
        let app = (did, cid);
        while !crate::bundle_revocation::load_revocations(&state)
            .unwrap()
            .contains_key(&app)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    watch(Duration::from_millis(50), Box::pin(learned)).await?;
    // The first turn has ended before the second one learned this.
    assert_eq!(list_installed_apps(data)?[0].active_cid, old.bundle_cid);
    let refused = start().await.unwrap_err();
    assert_eq!(refused.code(), "bundle_revoked", "{refused}");
    Ok(())
}

/// A withdrawal that arrives while Home still checks an update wins. The
/// version that works stays.
#[tokio::test]
async fn withdrawal_during_an_install_keeps_the_working_version() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, key, _, source) = homes(remote, data).await?;
    let old = publish(remote, "0.1.0", false)?;
    install(data, &rt, remote, &old).await?;
    let new = publish(remote, "0.2.0", false)?;
    let sig = data.join("signature-2.json");
    fs::write(&sig, &new.bundle_signature_json)?;
    stage_bundle(&rt, data, &remote.join("0.2.0"), &sig).await?;
    let checked = rt.admit_app_install(data, &new.bundle_cid).await?;
    publish_catalog_revocation(remote, &new.bundle_cid, "Withdrawn")?;
    let did = key.did();
    let refresh = refresh_publisher_catalog(&rt, data, did, [&source]);
    CATALOG_LOOPBACK.scope(remote.into(), refresh).await?;
    let refused = install_admitted(
        data,
        &new.bundle_cid,
        checked,
        crate::app_install::Request::Owner(None),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(refused.downcast_ref(), Some(BundleRefusal::Revoked { .. })),
        "{refused:#}"
    );
    assert_eq!(list_installed_apps(data)?[0].active_cid, old.bundle_cid);
    Ok(())
}

/// A person could not tell two names apart that differ only in capital letters.
/// The second app is not installed.
#[tokio::test]
async fn a_look_alike_name_is_not_installed_beside_the_first() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, _key, _, _) = homes(publisher.path(), data).await?;
    let old = publish(publisher.path(), "0.1.0", false)?;
    install(data, &rt, publisher.path(), &old).await?;
    let mut admitted = rt.admit_app_install(data, &old.bundle_cid).await?;
    admitted.manifest.name = "Notes-App".into();
    let owner = crate::app_install::Request::Owner(None);
    let refused = install_admitted(data, &old.bundle_cid, admitted, owner).await;
    assert_eq!(refused.unwrap_err().to_string(), SAME_NAME);
    assert_eq!(list_installed_apps(data)?.len(), 1);
    Ok(())
}

/// The owner asks in a terminal for another publisher's app of a name that is
/// taken. Home says why, in the owner's words, and installs nothing.
#[tokio::test]
async fn the_terminal_hears_why_a_taken_name_is_not_installed() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, _key, other, _) = homes(publisher.path(), data).await?;
    let old = publish(publisher.path(), "0.1.0", false)?;
    install(data, &rt, publisher.path(), &old).await?;
    let taken = crate::app_install::NAME_TAKEN;
    for (name, told, place) in [
        ("notes-app", taken, "same"),
        ("Notes-App", SAME_NAME, "other-letters"),
        ("Wallet", crate::app_install::HOME_NAME, "homes-own"),
    ] {
        let folder = data.join("offer").join(place);
        fs::create_dir_all(&folder)?;
        for file in ["capsule.json", "app.component.wasm"] {
            fs::copy(publisher.path().join("0.1.0").join(file), folder.join(file))?;
        }
        let manifest = folder.join("capsule.json");
        let mut app: Value = serde_json::from_slice(&fs::read(&manifest)?)?;
        app["name"] = json!(name);
        app["description"] = json!("Made by somebody else");
        fs::write(&manifest, app.to_string())?;
        let entries = publish_catalog_app(data, &folder)?.entries;
        let offer = entries.iter().find(|entry| entry.name == name).unwrap();
        let signature = data.join("offer.sig.json");
        fs::write(&signature, &offer.bundle_signature_json)?;
        let staged = stage_bundle(&rt, data, &folder, &signature).await?;
        assert_eq!(staged.signer_did, other.did());
        let (status, answer) = home_apps(data, "install", json!({"cid": staged.cid})).await?;
        assert_eq!(status, 409, "{answer}");
        assert_eq!(answer["code"], "app_name_taken", "{answer}");
        assert_eq!(answer["error"], told, "{answer}");
        let apps = list_installed_apps(data)?;
        assert_eq!((apps.len(), &apps[0].active_cid), (1, &old.bundle_cid));
    }
    Ok(())
}

/// A removal takes away the one installation it was approved for. Every install
/// and every removal after it makes it stale, and Home ends what it began.
#[tokio::test]
async fn a_removal_takes_away_only_what_it_was_approved_for() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, _key, _, _) = homes(publisher.path(), data).await?;
    let old = publish(publisher.path(), "0.1.0", false)?;
    install(data, &rt, publisher.path(), &old).await?;
    let cid = &old.bundle_cid;
    let current = || -> Result<Removal> {
        let app = list_installed_apps(data)?.remove(0);
        Ok(Removal {
            publisher_did: app.publisher_did,
            app_name: app.app_name,
            install_number: app.install_number,
        })
    };

    // Installed again: the earlier approval cannot remove the new installation.
    let first = current()?;
    begin_removal(data, &first)?;
    end_removal(data, &first)?;
    install_or_update_staged_app(&rt, data, cid).await?;
    let second = current()?;
    assert_ne!(first.install_number, second.install_number);
    let stale = begin_removal(data, &first).unwrap_err();
    assert_eq!(stale.to_string(), APPS_CHANGED);
    assert_eq!(list_installed_apps(data)?.len(), 1);

    // Home stops right after the removal was written down. It stays open while
    // a copy may still run, and the app is not listed again.
    begin_removal(data, &second)?;
    let coords = crate::runtime_control::home_runtime_coord_path(data);
    fs::write(&coords, b"{")?;
    assert!(crate::api::gateway::end_open_removals(data).await.is_err());
    assert_eq!(open_removals(data)?, std::slice::from_ref(&second));
    assert!(list_installed_apps(data)?.is_empty());
    let _ = fs::remove_file(&coords);
    // The next start ends it, and a second one finds nothing left to do.
    for _ in 0..2 {
        crate::api::gateway::end_open_removals(data).await?;
        assert!(open_removals(data)?.is_empty());
    }

    // Two removals wait, and the first one fails. The second one still ends.
    let list = data.join("ElastOS/System/Auth/installed-apps.json");
    for name in ["notes-app", "tasks-app"] {
        let mut text: Value = serde_json::from_slice(&fs::read(&list)?)?;
        let open = json!({"publisher_did": "did:key:zA", "app_name": name, "install_number": 1});
        let open_removals = text.as_object_mut().unwrap().entry("open_removals");
        let waiting = open_removals.or_insert_with(|| json!([]));
        waiting.as_array_mut().unwrap().push(open);
        fs::write(&list, text.to_string())?;
    }
    let fail_next_write = |undo: Option<Vec<u8>>| {
        let hook: crate::auth_state_files::AuthStateWriteHook = Box::new(move |path| {
            if let Some(before) = undo {
                fs::write(path, before)?;
            }
            anyhow::bail!("the disk was busy")
        });
        let hooks = crate::auth_state_files::AUTH_STATE_WRITE_HOOKS.get_or_init(Default::default);
        hooks.lock().unwrap().insert(list.clone(), hook);
    };
    let still_open = || -> Result<Vec<String>> {
        let open = open_removals(data)?.into_iter();
        Ok(open.map(|removal| removal.app_name).collect())
    };
    // The first write fails and leaves the list as it was.
    fail_next_write(Some(fs::read(&list)?));
    let left = crate::api::gateway::end_open_removals(data)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        left.contains("notes-app: ") && !left.contains("tasks-app"),
        "{left}"
    );
    assert_eq!(
        still_open()?,
        ["notes-app"],
        "the second removal did not go on"
    );
    crate::api::gateway::end_open_removals(data).await?;
    assert!(still_open()?.is_empty());

    // Saving the list reported an error after the list was in place. The app
    // is off the list, so this counts as removed.
    install_or_update_staged_app(&rt, data, cid).await?;
    let third = current()?;
    fail_next_write(None);
    begin_removal(data, &third)?;
    assert!(list_installed_apps(data)?.is_empty());
    assert_eq!(open_removals(data)?, std::slice::from_ref(&third));
    end_removal(data, &third)?;

    // An approval to install names the list it was given for. It works once.
    let number = list_number(data)?;
    install_approved_app(&rt, data, cid, Some(number)).await?;
    begin_removal(data, &current()?)?;
    let again = install_approved_app(&rt, data, cid, Some(number)).await;
    assert_eq!(again.unwrap_err().to_string(), APPS_CHANGED);
    assert!(list_installed_apps(data)?.is_empty());
    Ok(())
}

/// Two publishers can sign the very same files. Installed as the app of one,
/// they are not taken over by the other: not when they are stored again, and
/// not if the stored signature changed in some other way.
#[tokio::test]
async fn another_publisher_cannot_take_over_an_installed_app() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, key, _, _) = homes(publisher.path(), data).await?;
    let old = publish_without_record(publisher.path(), "0.1.0")?;
    install(data, &rt, publisher.path(), &old).await?;
    let (cid, files) = (&old.bundle_cid, publisher.path().join("0.1.0"));
    // This Home's own key is approved here, and signs the same files.
    let sig = data.join("other.sig.json");
    let signed = sign_without_record(data, &files, Some(&sig))?;
    assert_eq!(&signed.cid, cid);
    assert_ne!(signed.signer_did, key.did());
    let refused = stage_bundle(&rt, data, &files, &sig).await.unwrap_err();
    assert_eq!(refused, BundleRefusal::InstalledFromAnotherPublisher);
    let user = || Some(BridgePrincipal::for_test("person:local:notes"));
    let (running, accepted) = rt.start_resident_by_bundle(data, cid, user()).await?;
    assert_eq!(accepted.signer_did, key.did());
    rt.stop_capsule_by_id(running.id.as_str()).await?;

    let stored = crate::bundle_admission::bundle_signature_path(data, &cid.parse()?);
    let first = fs::read(&stored)?;
    fs::write(&stored, fs::read(&sig)?)?;
    let refused = rt.start_resident_by_bundle(data, cid, user()).await;
    let refused = refused.unwrap_err();
    assert_eq!(
        refused,
        BundleRefusal::PublisherChanged(key.fingerprint().into())
    );
    let told = refused.to_string();
    assert!(
        told.contains("Get the app again from the publisher"),
        "{told}"
    );
    assert!(
        !told.contains("emove"),
        "that would hide the saved data: {told}"
    );
    // Home shows the owner this cause.
    let (app, shell, _, _) = server(&rt, data, None).await;
    let reply = APP_RUNTIME.scope((app, shell), open(data)).await?;
    assert_eq!(reply["code"], "runtime_launch_failed", "{reply}");
    let detail = reply["message"].as_str().unwrap();
    assert!(
        told.ends_with(detail) && detail.contains(key.fingerprint()),
        "{reply}"
    );
    // And the other publisher's copy is not installed beside the first.
    // The terminal gets the same sentence, with the code beside it.
    let (status, answer) = home_apps(data, "install", json!({"cid": cid})).await?;
    assert_eq!(status, 403, "{answer}");
    assert_eq!(answer["code"], "bundle_publisher_changed", "{answer}");
    assert_eq!(answer["error"], detail, "{answer}");
    assert_eq!(list_installed_apps(data)?.len(), 1);
    fs::write(&stored, first)?;

    // Once the app is removed, the files are free for the other publisher.
    let app = list_installed_apps(data)?.remove(0);
    let removal = Removal {
        publisher_did: app.publisher_did,
        app_name: app.app_name,
        install_number: app.install_number,
    };
    begin_removal(data, &removal)?;
    end_removal(data, &removal)?;
    let staged = stage_bundle(&rt, data, &files, &sig).await?;
    assert_eq!(staged.signer_did, signed.signer_did);
    Ok(())
}

/// The app publisher signs the root and its direct pin. A different
/// publisher signs the helper below that pin.
#[tokio::test]
async fn installed_pins_keep_their_own_publishers_during_staging_and_install() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, key, helper_key, _) = homes(remote, data).await?;
    fs::write(
        data.join("components.json"),
        r#"{"external":{},"capsules":{},"profiles":{}}"#,
    )?;
    let changed = BundleRefusal::PublisherChanged(helper_key.fingerprint().into());
    let stage = async |name: &str, signer: &Path, pin: Option<(&str, &str)>| -> Result<String> {
        let folder = remote.join(name);
        write_component(&folder, name, "0.1.0", false, pin)?;
        let signed = sign_without_record(signer, &folder, None)?;
        Ok(stage_bundle(&rt, data, &folder, &signed.signature_file)
            .await?
            .cid)
    };
    let leaf = stage("helper", data, None).await?;
    let part = stage("part", remote, Some(("helper", &leaf))).await?;
    let root = stage("notes-app", remote, Some(("part", &part))).await?;
    let files = remote.join("helper");
    let original = remote.join("helper.sig.json");
    let other = data.join("other.sig.json");
    sign_without_record(remote, &files, Some(&other))?;
    let stored = crate::bundle_admission::bundle_signature_path(data, &leaf.parse()?);
    let first = fs::read(&stored)?;
    let owner = crate::app_install::Request::Owner(None);

    // Staging wins after admission. The stale install cannot commit.
    let checked = rt.admit_app_install(data, &root).await?;
    stage_bundle(&rt, data, &files, &other).await?;
    let err = install_admitted(data, &root, checked, owner)
        .await
        .unwrap_err();
    assert_eq!(err.downcast_ref(), Some(&changed));
    assert!(list_installed_apps(data)?.is_empty());
    stage_bundle(&rt, data, &files, &original).await?;

    // Either operation can take the signature lock first.
    let checked = rt.admit_app_install(data, &root).await?;
    let (installed, staged) = tokio::join!(
        install_admitted(data, &root, checked, owner),
        stage_bundle(&rt, data, &files, &other),
    );
    if let Err(err) = installed {
        assert_eq!(err.downcast_ref(), Some(&changed));
        assert_eq!(staged?.signer_did, key.did());
        assert!(list_installed_apps(data)?.is_empty());
        stage_bundle(&rt, data, &files, &original).await?;
        install_or_update_staged_app(&rt, data, &root).await?;
    } else {
        assert_eq!(
            staged.unwrap_err(),
            BundleRefusal::InstalledFromAnotherPublisher
        );
    }
    let refused = async || {
        let err = stage_bundle(&rt, data, &files, &other).await.unwrap_err();
        assert_eq!(err, BundleRefusal::InstalledFromAnotherPublisher);
    };
    refused().await;
    assert_eq!(fs::read(&stored)?, first);
    stage_bundle(&rt, data, &files, &original).await?;
    let direct = remote.join("part");
    let second = data.join("other-part.sig.json");
    sign_without_record(data, &direct, Some(&second))?;
    assert_eq!(
        stage_bundle(&rt, data, &direct, &second).await.unwrap_err(),
        BundleRefusal::InstalledFromAnotherPublisher
    );
    // Commit also checks the helper's owner if the file changed before admission.
    fs::write(&stored, fs::read(&other)?)?;
    let err = install_or_update_staged_app(&rt, data, &root)
        .await
        .unwrap_err();
    assert_eq!(err.downcast_ref(), Some(&changed));
    // Opening the installed app checks every pin, not only the root.
    let who = || Some(BridgePrincipal::for_test("person:local:notes"));
    let opened = rt.start_resident_by_bundle(data, &root, who()).await;
    assert_eq!(opened.unwrap_err(), changed);
    let root_slot = crate::bundle_admission::bundle_slot(data, &root.parse()?);
    let admission = rt
        .admit_folder_with_signer(&root_slot, Some(&root.parse()?))
        .await?;
    let folder = rt.run_admitted_wasm_folder(&root_slot, &admission).await;
    // From its folder such an app does not run at all, whoever signed the pin.
    let never = crate::runtime::BOUNDED_V2_REFUSAL;
    assert_eq!(
        folder.unwrap_err().to_string(),
        elastos_common::ElastosError::InvalidManifest(never.into()).to_string()
    );
    let folder = run_staged_folder(&rt, data, &root_slot, vec![]).await;
    assert_eq!(
        folder.unwrap_err(),
        BundleRefusal::StartFailed(never.into())
    );
    // The list still owns the pin when its signature needs repair.
    fs::remove_file(&stored)?;
    refused().await;
    assert!(!stored.exists());
    stage_bundle(&rt, data, &files, &original).await?;
    let (copy, _) = rt.start_resident_by_bundle(data, &root, who()).await?;
    rt.stop_capsule_by_id(copy.id.as_str()).await?;

    // Swap the pin again, then let its first publisher withdraw it. Opening
    // still names the publisher change, so the withdrawal keeps its effect.
    fs::write(&stored, fs::read(&other)?)?;
    record_revocations(data, &[withdrawal(helper_key.signing_key(), &leaf)])?;
    assert_eq!(
        rt.start_resident_by_bundle(data, &root, who())
            .await
            .unwrap_err(),
        changed
    );
    fs::write(&stored, &first)?;

    // The first publisher's withdrawal still decides, even on an older list.
    record_revocations(data, &[withdrawal(helper_key.signing_key(), &leaf)])?;
    refused().await;
    let list = data.join("ElastOS/System/Auth/installed-apps.json");
    let current = fs::read(&list)?;
    let mut legacy: Value = serde_json::from_slice(&current)?;
    legacy.as_object_mut().unwrap().remove("pins").unwrap();
    fs::write(&list, legacy.to_string())?;
    refused().await;
    assert_eq!(fs::read(&stored)?, first);
    // A broken old slot cannot authorize a replacement signature.
    let mut oversized = first.clone();
    oversized.resize(
        crate::bundle_admission::MAX_SIGNATURE_FILE_BYTES as usize + 1,
        b' ',
    );
    fs::write(&stored, oversized)?;
    let bad = async |code: &str| {
        let err = stage_bundle(&rt, data, &files, &other).await.unwrap_err();
        assert_eq!(err.code(), code, "{err}");
    };
    bad("bundle_signature_unparsed").await;
    fs::write(&stored, fs::read(&second)?)?;
    bad("bundle_signature_names_another_cid").await;
    fs::remove_file(&stored)?;
    std::os::unix::fs::symlink(&original, &stored)?;
    bad("bundle_signature_unparsed").await;
    fs::remove_file(&stored)?;
    fs::write(&stored, &first)?;
    let slot = crate::bundle_admission::bundle_slot(data, &root.parse()?);
    fs::write(slot.join("added"), b"changed")?;
    bad("bundle_cid_mismatch").await;
    fs::remove_file(slot.join("added"))?;
    fs::write(&list, current)?;
    let err = rt
        .start_resident_by_bundle(data, &root, who())
        .await
        .unwrap_err();
    assert_eq!(err.code(), "bundle_revoked");
    let app = list_installed_apps(data)?.remove(0);
    let removal = Removal {
        publisher_did: app.publisher_did,
        app_name: app.app_name,
        install_number: app.install_number,
    };
    begin_removal(data, &removal)?;
    end_removal(data, &removal)?;
    let removed: Value = serde_json::from_slice(&fs::read(&list)?)?;
    assert!(removed["pins"].as_object().unwrap().is_empty());
    assert_eq!(
        stage_bundle(&rt, data, &files, &other).await?.signer_did,
        key.did()
    );
    Ok(())
}

/// After a pin's stored signature changes hands, a later install of that
/// pin's app, or of another app that pins the same files, is refused.
#[tokio::test]
async fn install_refuses_a_pin_whose_publisher_changed() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, key, helper_key, _) = homes(remote, data).await?;
    let stage = async |name: &str, version: &str, pin: Option<(&str, &str)>| -> Result<String> {
        let folder = remote.join(format!("{name}-{version}"));
        write_component(&folder, name, version, false, pin)?;
        let signed = sign_without_record(remote, &folder, None)?;
        Ok(stage_bundle(&rt, data, &folder, &signed.signature_file)
            .await?
            .cid)
    };
    let helper = remote.join("helper-pin");
    write_component(&helper, "helper", "0.1.0", false, None)?;
    let helper_signed = sign_without_record(data, &helper, None)?;
    let leaf = stage_bundle(&rt, data, &helper, &helper_signed.signature_file)
        .await?
        .cid;
    let root = stage("notes-app", "0.1.0", Some(("helper", &leaf))).await?;
    install_or_update_staged_app(&rt, data, &root).await?;
    let stored = crate::bundle_admission::bundle_signature_path(data, &leaf.parse()?);
    let first = fs::read(&stored)?;
    let other = remote.join("helper-other.sig.json");
    sign_without_record(remote, &helper, Some(&other))?;
    fs::write(&stored, fs::read(&other)?)?;
    let changed = BundleRefusal::PublisherChanged(helper_key.fingerprint().into());
    let list = data.join("ElastOS/System/Auth/installed-apps.json");
    let before = fs::read(&list)?;

    let next = stage("notes-app", "0.2.0", Some(("helper", &leaf))).await?;
    let err = install_or_update_staged_app(&rt, data, &next)
        .await
        .unwrap_err();
    assert_eq!(err.downcast_ref(), Some(&changed));
    assert_eq!(fs::read(&list)?, before);

    let other_app = stage("other-app", "0.1.0", Some(("helper", &leaf))).await?;
    let err = install_or_update_staged_app(&rt, data, &other_app)
        .await
        .unwrap_err();
    assert_eq!(err.downcast_ref(), Some(&changed));
    assert_eq!(fs::read(&list)?, before);
    assert_eq!(list_installed_apps(data)?.len(), 1);
    assert_eq!(list_installed_apps(data)?[0].publisher_did, key.did());

    fs::write(&stored, first)?;
    install_or_update_staged_app(&rt, data, &next).await?;
    Ok(())
}

fn lab_cid_for(n: u64) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(n.to_le_bytes());
    let mut bytes = vec![0x01, 0x70, 0x12, 0x20];
    bytes.extend_from_slice(&digest);
    let alphabet = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut text = String::from("b");
    let (mut bits, mut held) = (0u32, 0u32);
    for byte in bytes {
        bits = (bits << 8) | u32::from(byte);
        held += 8;
        while held >= 5 {
            held -= 5;
            text.push(alphabet[(bits >> held) as usize & 31] as char);
        }
        bits &= (1 << held) - 1;
    }
    if held > 0 {
        text.push(alphabet[(bits << (5 - held)) as usize & 31] as char);
    }
    text
}

/// The documented maxima of the installed list still fit, and the owner can
/// remove an app after the list is that large.
#[tokio::test]
async fn a_full_installed_list_still_lets_the_owner_remove_an_app() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, key, _, _) = homes(publisher.path(), data).await?;
    let old = publish(publisher.path(), "0.1.0", false)?;
    install(data, &rt, publisher.path(), &old).await?;
    let sample = lab_cid_for(1);
    sample.parse::<elastos_bundle_identity::LabCid>()?;
    let mut n = 1u64;
    let mut next_cid = || {
        let cid = lab_cid_for(n);
        n += 1;
        cid
    };
    let mut apps = Vec::new();
    let mut pins = serde_json::Map::new();
    for i in 0..128 {
        let active = next_cid();
        let previous = next_cid();
        let declined = next_cid();
        let pending = next_cid();
        for root in [&active, &previous, &declined, &pending] {
            let members: Vec<_> = (0..15).map(|_| json!([next_cid(), key.did()])).collect();
            pins.insert(root.clone(), json!(members));
        }
        apps.push(json!({
            "publisher_did": key.did(),
            "app_name": format!("app-{i:03}"),
            "active_cid": active,
            "active_version": "0.1.0",
            "approved_asks": [],
            "previous_cid": previous,
            "pending_update": {
                "cid": pending,
                "version": "0.2.0",
                "asks": [{"resource":"localhost://Users/self/Documents/*","actions":["write"]}]
            },
            "declined_cid": declined,
            "install_number": i + 1,
            "updated_at": 1
        }));
    }
    let ledger = json!({
        "schema": "elastos.apps.installed-ledger/v1",
        "apps": apps,
        "pins": pins,
        "number": 128
    });
    let list = data.join("ElastOS/System/Auth/installed-apps.json");
    fs::write(&list, serde_json::to_vec_pretty(&ledger)?)?;
    assert_eq!(list_installed_apps(data)?.len(), 128);
    let removal = Removal {
        publisher_did: key.did().into(),
        app_name: "app-000".into(),
        install_number: 1,
    };
    begin_removal(data, &removal)?;
    end_removal(data, &removal)?;
    assert_eq!(list_installed_apps(data)?.len(), 127);

    let mut too_big = fs::read(&list)?;
    too_big.resize(2 * 1024 * 1024 + 1, b' ');
    fs::write(&list, &too_big)?;
    let err = list_installed_apps(data).unwrap_err();
    assert_eq!(err.to_string(), "Installed app ledger too large");
    Ok(())
}

/// Without a time the other process holds the lock until its input ends: when
/// the test stops it, or is gone itself.
fn hold_signature_lock_in_another_process(
    data: &Path,
    hold: Option<std::time::Duration>,
) -> Result<std::process::Child> {
    const CHILD: &str = "ELASTOS_TEST_STAGE_LOCK_HOME";
    const HOLD: &str = "ELASTOS_TEST_STAGE_LOCK_MS";
    if let (Ok(path), Ok(ms)) = (std::env::var(CHILD), std::env::var(HOLD)) {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(Path::new(&path).join(".provider-bundle.lock"))?;
        file.lock()?;
        match ms.parse() {
            Ok(ms) => std::thread::sleep(std::time::Duration::from_millis(ms)),
            Err(_) => drop(std::io::copy(&mut std::io::stdin(), &mut std::io::sink())),
        }
        std::process::exit(0);
    }
    let mut child = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "cc4_update_revoke_tests::stage_bundle_waits_for_the_signature_lock",
            "--nocapture",
        ])
        .env(CHILD, data)
        .env(
            HOLD,
            hold.map_or("until told".into(), |hold| hold.as_millis().to_string()),
        )
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let lock = data.join(".provider-bundle.lock");
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(5) {
        if lock.exists() {
            if let Ok(file) = fs::OpenOptions::new().read(true).write(true).open(&lock) {
                if file.try_lock().is_err() {
                    return Ok(child);
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
    anyhow::bail!("the other process did not take the signature lock");
}

struct KillChild(std::process::Child);
impl Drop for KillChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Staging waits for another process that holds the signature lock.
#[tokio::test]
async fn stage_bundle_waits_for_the_signature_lock() -> Result<()> {
    const CHILD: &str = "ELASTOS_TEST_STAGE_LOCK_HOME";
    if std::env::var_os(CHILD).is_some() {
        let _ = hold_signature_lock_in_another_process(Path::new(""), None)?;
        return Ok(());
    }
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, _, _, _) = homes(remote, data).await?;
    let folder = remote.join("wait-helper");
    write_component(&folder, "wait-helper", "0.1.0", false, None)?;
    let signed = crate::publisher_key::sign_bundle(remote, &folder, None)?;
    let hold = Some(std::time::Duration::from_millis(800));
    let mut child = KillChild(hold_signature_lock_in_another_process(data, hold)?);
    stage_bundle(&rt, data, &folder, &signed.signature_file).await?;
    let _ = child.0.wait();
    Ok(())
}

/// A signature lock that stays busy past the wait is a plain refusal.
#[tokio::test]
async fn stage_bundle_refuses_when_the_signature_lock_stays_busy() -> Result<()> {
    const CHILD: &str = "ELASTOS_TEST_STAGE_LOCK_HOME";
    if std::env::var_os(CHILD).is_some() {
        let _ = hold_signature_lock_in_another_process(Path::new(""), None)?;
        return Ok(());
    }
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, _, _, _) = homes(remote, data).await?;
    let folder = remote.join("busy-helper");
    write_component(&folder, "busy-helper", "0.1.0", false, None)?;
    let signed = crate::publisher_key::sign_bundle(remote, &folder, None)?;
    let mut child = KillChild(hold_signature_lock_in_another_process(data, None)?);
    let started = std::time::Instant::now();
    let err = stage_bundle(&rt, data, &folder, &signed.signature_file)
        .await
        .unwrap_err();
    assert!(started.elapsed() >= std::time::Duration::from_secs(10));
    assert_eq!(
        err,
        BundleRefusal::Store("Home is busy with other files. Try again.".into())
    );
    let _ = child.0.kill();
    let _ = child.0.wait();
    Ok(())
}

#[tokio::test]
async fn pins_follow_pending_declined_and_previous_versions() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, key, _, _) = homes(remote, data).await?;
    let helper = remote.join("helper");
    write_component(&helper, "helper", "0.1.0", false, None)?;
    let signed = sign_without_record(remote, &helper, None)?;
    let pin = stage_bundle(&rt, data, &helper, &signed.signature_file)
        .await?
        .cid;
    let other = data.join("other.sig.json");
    sign_without_record(data, &helper, Some(&other))?;
    let update = async |version: &str, wide: bool| -> Result<String> {
        let folder = remote.join(version);
        write_component(
            &folder,
            "notes-app",
            version,
            wide,
            wide.then_some(("helper", pin.as_str())),
        )?;
        let signed = sign_without_record(remote, &folder, None)?;
        let root = stage_bundle(&rt, data, &folder, &signed.signature_file)
            .await?
            .cid;
        install_or_update_staged_app(&rt, data, &root).await?;
        Ok(root)
    };
    let protected = async || {
        let err = stage_bundle(&rt, data, &helper, &other).await.unwrap_err();
        assert_eq!(err, BundleRefusal::InstalledFromAnotherPublisher);
    };
    update("0.1.0", false).await?;
    let wide = update("0.2.0", true).await?;
    protected().await;
    clear_pending_app_update(data, &wide)?;
    protected().await;
    install_or_update_staged_app(&rt, data, &wide).await?;
    approve_pending_app_update(&rt, data, &wide).await?;
    update("0.3.0", false).await?;
    protected().await;

    let list = data.join("ElastOS/System/Auth/installed-apps.json");
    let good = fs::read(&list)?;
    let mut ledger: Value = serde_json::from_slice(&good)?;
    let count = crate::bundle_admission::CLOSURE_MAX_MEMBERS;
    for (root, pins, code) in [
        ("..", json!([]), "bundle_cid_form_invalid"),
        (
            wide.as_str(),
            json!([["?", key.did()]]),
            "bundle_cid_form_invalid",
        ),
        (
            wide.as_str(),
            json!([[pin, ""]]),
            "bundle_signature_unparsed",
        ),
        (
            wide.as_str(),
            json!(vec![(pin.as_str(), key.did()); count]),
            "bundle_closure_too_many",
        ),
    ] {
        ledger["pins"] = json!({(root): pins});
        fs::write(&list, ledger.to_string())?;
        let err = stage_bundle(&rt, data, &helper, &other).await.unwrap_err();
        assert_eq!(err.code(), code);
        assert_eq!(fs::read_to_string(&list)?, ledger.to_string());
    }
    fs::write(&list, good)?;
    update("0.4.0", false).await?;
    let ledger: Value = serde_json::from_slice(&fs::read(&list)?)?;
    assert!(ledger["pins"].get(&wide).is_none());
    stage_bundle(&rt, data, &helper, &other).await?;
    Ok(())
}

/// Storing files and installing them can overlap. Whatever comes first, the
/// list and the stored signature name the same publisher, and the app opens.
#[tokio::test]
async fn overlapping_store_and_install_leave_an_app_that_opens() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, key, _, _) = homes(remote, data).await?;
    let old = publish(remote, "0.1.0", false)?;
    install(data, &rt, remote, &old).await?;
    let opens = async |expected: &str| -> Result<()> {
        let app = list_installed_apps(data)?.remove(0);
        assert_eq!(
            (app.active_cid.as_str(), app.publisher_did.as_str()),
            (expected, key.did())
        );
        let who = Some(BridgePrincipal::for_test("person:local:notes"));
        let (copy, accepted) = rt.start_resident_by_bundle(data, expected, who).await?;
        assert_eq!(accepted.signer_did, key.did());
        rt.stop_capsule_by_id(copy.id.as_str()).await?;
        Ok(())
    };
    // The same files, signed by their publisher and by this Home's own key.
    let signed = |version: &str| -> Result<(String, [std::path::PathBuf; 2])> {
        let entry = publish_without_record(remote, version)?;
        let theirs = data.join(format!("{version}.first.json"));
        fs::write(&theirs, &entry.bundle_signature_json)?;
        let other = data.join(format!("{version}.other.json"));
        sign_without_record(data, &remote.join(version), Some(&other))?;
        Ok((entry.bundle_cid, [theirs, other]))
    };

    // The other signature arrives after the update was checked and before it is
    // written down. The update is refused, and the old version still opens.
    let (next, [theirs, other]) = signed("0.2.0")?;
    let files = remote.join("0.2.0");
    stage_bundle(&rt, data, &files, &theirs).await?;
    let checked = rt.admit_app_install(data, &next).await?;
    stage_bundle(&rt, data, &files, &other).await?;
    let request = crate::app_install::Request::Owner(None);
    let refused = install_admitted(data, &next, checked, request).await;
    let refused = refused.unwrap_err();
    assert!(
        matches!(
            refused.downcast_ref(),
            Some(BundleRefusal::PublisherChanged(_))
        ),
        "{refused:#}"
    );
    opens(&old.bundle_cid).await?;
    // The same publisher's name on another signature is not enough either.
    stage_bundle(&rt, data, &files, &theirs).await?;
    let checked = rt.admit_app_install(data, &next).await?;
    let stored = crate::bundle_admission::bundle_signature_path(data, &next.parse()?);
    let good = fs::read_to_string(&stored)?;
    let mut changed: Value = serde_json::from_str(&good)?;
    changed["signature"] = "0".repeat(128).into();
    fs::write(&stored, changed.to_string())?;
    let request = crate::app_install::Request::Owner(None);
    let refused = install_admitted(data, &next, checked, request).await;
    assert!(refused.is_err(), "a changed signature was installed");
    opens(&old.bundle_cid).await?;
    fs::write(&stored, good)?;

    // The request is cancelled while the list is written down. The work goes on
    // and keeps its lock, so nobody stores another signature in between.
    let (entered, is_in) = std::sync::mpsc::channel();
    let (go, may_go) = std::sync::mpsc::channel();
    let hook: crate::auth_state_files::AuthStateWriteHook = Box::new(move |_| {
        entered.send(())?;
        may_go.recv()?;
        Ok(())
    });
    let list = data.join("ElastOS/System/Auth/installed-apps.json");
    let hooks = crate::auth_state_files::AUTH_STATE_WRITE_HOOKS.get_or_init(Default::default);
    hooks.lock().unwrap().insert(list, hook);
    let request = tokio::spawn({
        let (rt, data, next) = (rt.clone(), data.to_owned(), next.clone());
        async move { install_or_update_staged_app(&rt, &data, &next).await }
    });
    let limit = std::time::Duration::from_secs(20);
    tokio::time::timeout(limit, async {
        while is_in.try_recv().is_err() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await?;
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    let lock = crate::provider_install::lock_lifecycle(data);
    let early = tokio::time::timeout(std::time::Duration::from_millis(300), lock).await;
    assert!(early.is_err(), "the lock was free during the install");
    go.send(())?;
    let refused = stage_bundle(&rt, data, &files, &other).await.unwrap_err();
    assert_eq!(refused, BundleRefusal::InstalledFromAnotherPublisher);
    opens(&next).await?;

    // Both at the same time, again and again.
    let mut active = next;
    for minor in 3..9 {
        let version = format!("0.{minor}.0");
        let (cid, [theirs, other]) = signed(&version)?;
        let files = remote.join(&version);
        stage_bundle(&rt, data, &files, &theirs).await?;
        let (installed, stored) = tokio::join!(
            install_or_update_staged_app(&rt, data, &cid),
            stage_bundle(&rt, data, &files, &other),
        );
        assert!(installed.is_err() || stored.is_err(), "both went through");
        if installed.is_ok() {
            active = cid;
        }
        opens(&active).await?;
    }
    Ok(())
}

/// A list from an earlier test version is read. One that cannot be read leaves
/// Home working, and Inbox says what is wrong.
#[tokio::test]
async fn an_older_list_is_read_and_a_broken_one_is_told() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, _key, _, _) = homes(publisher.path(), data).await?;
    let old = publish(publisher.path(), "0.1.0", false)?;
    install(data, &rt, publisher.path(), &old).await?;
    let list = data.join("ElastOS/System/Auth/installed-apps.json");
    let mut text: Value = serde_json::from_slice(&fs::read(&list)?)?;
    text["kept_data"] = json!([{"publisher_did": "did:key:zA", "app_name": "notes-app"}]);
    text["kept_data_incomplete"] = json!(false);
    fs::write(&list, text.to_string())?;
    let app = list_installed_apps(data)?.remove(0);
    assert_eq!(app.active_cid, old.bundle_cid);
    let grant = auth::load_auth_state(data)?.sessions.remove(0).grant;
    let cards = async || {
        let binding = Some(grant.proof_binding_id.as_str());
        let human = auth::PrincipalKind::Human;
        inbox_request_entries_for_test(data, &grant.principal_id, binding, human).await
    };
    let told = |cards: &[(String, String, String)]| {
        cards
            .iter()
            .any(|(id, _, _)| id == "installed-apps-unreadable")
    };
    assert!(!told(&cards().await));
    fs::write(&list, "{")?;
    assert!(list_installed_apps(data).is_err());
    assert!(told(&cards().await));
    Ok(())
}

/// A start from the folder of a staged bundle is the start of that app: the
/// installed list decides, and Home knows whose app it is.
#[tokio::test]
async fn a_start_from_the_staged_folder_is_held_like_any_other() -> Result<()> {
    use elastos_runtime::signature::{hash_content, sign_capsule};
    let home = tempfile::tempdir()?;
    let dir = home.path();
    let rt = runtime(dir).await?;
    let key = open_publisher_key(dir)?;
    // A folder start asks for a signature inside the manifest. Somebody else
    // gave that one here. The app is its publisher's all the same.
    let signer = crate::bundle_admission::tests::key(143);
    let keys = [key.signing_key(), &signer].map(|k| hex::encode(k.verifying_key().to_bytes()));
    rt.configure_capsule_admission(dir, &keys, false).await?;
    let stage = async |version: &str, inside: bool| -> Result<String> {
        publish(dir, version, false)?;
        let folder = dir.join(version);
        if inside {
            let path = folder.join("capsule.json");
            let mut app: elastos_common::CapsuleManifest =
                serde_json::from_slice(&fs::read(&path)?)?;
            let wasm = fs::read(folder.join("app.component.wasm"))?;
            app.window_policy = Some(elastos_common::CapsuleWindowPolicy::Single);
            sign_capsule(&signer, &mut app, &hash_content(&wasm))?;
            fs::write(path, serde_json::to_vec(&app)?)?;
        }
        let sig = dir.join("slot.sig.json");
        sign_without_record(dir, &folder, Some(&sig))?;
        let staged = stage_bundle(&rt, dir, &folder, &sig).await?;
        Ok(staged.cid)
    };
    let start = async |cid: &str| {
        let slot = dir.join("capsules/by-cid").join(cid);
        let who = Some(BridgePrincipal::for_test("person:local:notes"));
        rt.start_local_with_signer(&slot, vec![], who, None, None)
            .await
    };
    let first = stage("0.1.0", true).await?;
    let (handle, _) = start(&first).await?;
    let asking = rt.asking_app(handle.id.as_str(), "elastos://x/y").await;
    assert_eq!(asking.publisher_did, key.did());
    assert_eq!(asking.app, "notes-app");
    wait_capsule_running(&rt, handle.id.as_str()).await;

    // This app has one window, so a second start joins the running copy.
    assert_eq!(start(&first).await?.0.id, handle.id);

    // The very same files, signed by another publisher, are another app.
    let sig = dir.join("other.sig.json");
    fs::write(
        &sig,
        crate::bundle_admission::tests::signed(&first, &signer),
    )?;
    let staged = stage_bundle(&rt, dir, &dir.join("0.1.0"), &sig).await?;
    assert_eq!(staged.cid, first);
    let (stranger, _) = start(&first).await?;
    assert_ne!(stranger.id, handle.id);
    let asking = rt.asking_app(stranger.id.as_str(), "elastos://x/y").await;
    assert_ne!(asking.publisher_did, key.did());
    wait_capsule_running(&rt, stranger.id.as_str()).await;
    assert_eq!(start(&first).await?.0.id, stranger.id);

    // Other files of the same publisher do not join either.
    let newer = stage("0.1.6", true).await?;
    let (newer_copy, _) = start(&newer).await?;
    assert_ne!(newer_copy.id, handle.id);
    assert_ne!(newer_copy.id, stranger.id);
    wait_capsule_running(&rt, newer_copy.id.as_str()).await;

    // The list decides before a running copy is looked for. This one still
    // runs, but another version is installed by now.
    let second = stage("0.2.0", false).await?;
    install_or_update_staged_app(&rt, dir, &second).await?;
    let still = rt.get_capsule(newer_copy.id.as_str()).await.unwrap();
    assert!(still.ended_at.is_none(), "the copy to join is gone");
    let refused = start(&newer).await.unwrap_err().to_string();
    assert!(refused.contains("bundle_not_active_version"), "{refused}");

    // The list says these files are the app of the first publisher. Stored
    // under the other signature they do not start from their folder either.
    let list = dir.join("ElastOS/System/Auth/installed-apps.json");
    let mut text: Value = serde_json::from_slice(&fs::read(&list)?)?;
    text["apps"][0]["active_cid"] = first.as_str().into();
    fs::write(&list, text.to_string())?;
    let refused = start(&first).await.unwrap_err().to_string();
    assert!(refused.contains("bundle_publisher_changed"), "{refused}");
    Ok(())
}

// A folder has a manifest signer as well as a slot signer. Withdraw only the
// slot so the launch reaches the by-CID check with a valid manifest.
#[tokio::test]
async fn revoked_slot_refuses_a_signed_folder() -> Result<()> {
    use elastos_runtime::signature::{hash_content, sign_capsule};
    let home = tempfile::tempdir()?;
    let dir = home.path();
    let rt = runtime(dir).await?;
    let key = open_publisher_key(dir)?;
    let signer = crate::bundle_admission::tests::key(143);
    let keys = [key.signing_key(), &signer].map(|k| hex::encode(k.verifying_key().to_bytes()));
    rt.configure_capsule_admission(dir, &keys, false).await?;
    publish(dir, "0.1.0", false)?;
    let folder = dir.join("0.1.0");
    let path = folder.join("capsule.json");
    let mut app = serde_json::from_slice(&fs::read(&path)?)?;
    let wasm = fs::read(folder.join("app.component.wasm"))?;
    sign_capsule(&signer, &mut app, &hash_content(&wasm))?;
    fs::write(path, serde_json::to_vec(&app)?)?;
    let sig = sign_without_record(dir, &folder, None)?;
    let staged = stage_bundle(&rt, dir, &folder, &sig.signature_file).await?;
    let slot = dir.join("capsules/by-cid").join(&staged.cid);
    let start = || {
        rt.start_local_with_signer(
            &slot,
            vec![],
            Some(BridgePrincipal::for_test("person:local:notes")),
            None,
            None,
        )
    };
    let (handle, _) = start().await?;
    rt.stop_capsule_by_id(handle.id.as_str()).await?;
    record_revocations(dir, &[withdrawal(key.signing_key(), &staged.cid)])?;
    // The by-CID check names the withdrawal, not only a folder it does not know.
    let err = start().await.unwrap_err().to_string();
    assert!(
        err.contains("bundle_revoked") && err.contains(&staged.cid),
        "{err}"
    );
    Ok(())
}

/// An app that has one of Home's own names from before stays installed and
/// closed, and the launcher says which name it is about.
#[tokio::test]
async fn an_app_with_homes_own_name_says_why_it_stays_closed() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (remote, data) = (publisher.path(), home.path());
    let (rt, _key, _other, _) = homes(remote, data).await?;
    let offer = publish(remote, "0.1.0", false)?;
    install(data, &rt, remote, &offer).await?;
    let mut app = list_installed_apps(data)?.remove(0);
    app.app_name = "Wallet".into();
    list_app_for_test(data, app)?;
    let catalog = capsule_catalog_snapshot(data);
    let rows = catalog["capsules"].as_array().unwrap();
    let row = rows.iter().find(|row| row["name"] == "Wallet").unwrap();
    assert_eq!(row["launchable"], false, "{row}");
    let told = row["description"].as_str().unwrap();
    assert!(
        told.starts_with("One of Home's own apps has this name"),
        "{told}"
    );
    Ok(())
}

/// The owner stops trusting a publisher. His apps that run stop at once, their
/// rights end, and Home does not offer to open them. The other's go on.
#[tokio::test]
async fn an_app_stops_when_its_publisher_is_revoked() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (remote, data) = (publisher.path(), home.path());
    let (rt, key, other, _) = homes(remote, data).await?;
    let offer = publish(remote, "0.1.0", false)?;
    install(data, &rt, remote, &offer).await?;
    let (app, shell, _, _) = server(&rt, data, None).await;
    let launch = || Box::pin(APP_RUNTIME.scope((app.clone(), shell.clone()), open(data)));
    let reply = launch().await?;
    let id = reply["output"]["capsule_id"].as_str().unwrap().to_owned();
    wait_capsule_running(&rt, &id).await;
    crate::api::agent_plane::plant_retiring_runtime(data, rt.clone());
    let revoke = |did: &str| {
        let did = json!({"did": did});
        Box::pin(provider_lifecycle_for_start_test(
            data,
            "publisher-trust/revoke",
            did,
        ))
    };

    revoke(other.did()).await;
    assert!(rt.get_capsule(&id).await.unwrap().ended_at.is_none());
    revoke(key.did()).await;
    let ended = rt.get_capsule(&id).await.unwrap();
    assert!(ended.ended_at.is_some() && ended.authority_settled);
    assert_eq!(ended.cause.as_deref(), Some("revoked"));
    assert_eq!(rt.ceiling_of(&id), None);
    let catalog = capsule_catalog_snapshot(data);
    let rows = catalog["capsules"].as_array().unwrap();
    let row = rows.iter().find(|row| row["name"] == "notes-app").unwrap();
    assert_eq!(row["launchable"], false, "{row}");
    let told = row["description"].as_str().unwrap();
    assert!(told.contains("no longer approve"), "{told}");
    write_desktop(data)?;
    let reply = launch().await?;
    assert_eq!(reply["code"], "publisher_not_approved", "{reply}");
    crate::api::agent_plane::release_idle_retiring(data).await;
    Ok(())
}

pub(crate) async fn running_with_stored_withdrawal(data: &Path) -> Result<(Arc<Runtime>, String)> {
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let (rt, key, _, _) = homes(remote, data).await?;
    let old = publish(remote, "0.1.0", false)?;
    install(data, &rt, remote, &old).await?;
    let (app, shell, _, _) = server(&rt, data, None).await;
    let reply = APP_RUNTIME.scope((app, shell), open(data)).await?;
    let id = reply["output"]["capsule_id"].as_str().unwrap().to_owned();
    wait_capsule_running(&rt, &id).await;
    record_revocations(data, &[withdrawal(key.signing_key(), &old.bundle_cid)])?;
    assert!(rt.get_capsule(&id).await.unwrap().ended_at.is_none());
    Ok((rt, id))
}

#[tokio::test]
async fn catalog_refresh_stops_revoked_agent_on_another_process_plane() -> Result<()> {
    assert_agent_plane_stop(false).await
}

#[tokio::test]
async fn gateway_start_stops_revoked_agent_on_another_process_plane() -> Result<()> {
    assert_agent_plane_stop(true).await
}

async fn assert_agent_plane_stop(restart: bool) -> Result<()> {
    use crate::api::agent_plane;
    use crate::api::server::{build_router, ServerConfig};
    use crate::runtime_control::{write_runtime_coords, RuntimeCoords};
    let publisher = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let remote = publisher.path();
    let data = home.path();
    let (cli, key, _other, source) = homes(remote, data).await?;
    let old = publish(remote, "0.1.0", false)?;
    install(data, &cli, remote, &old).await?;
    let agent = runtime(data).await?;
    let secret = hex::encode(rand::random::<[u8; 32]>());
    let audit = Arc::new(AuditLog::new());
    let sessions = Arc::new(SessionRegistry::new(audit.clone()));
    let store = Arc::new(elastos_runtime::capability::CapabilityStore::new());
    let caps = Arc::new(CapabilityManager::new(
        store.clone(),
        audit.clone(),
        Arc::new(MetricsManager::new()),
    ));
    let pending = Arc::new(PendingRequestStore::new(audit));
    let providers = Arc::new(ProviderRegistry::new());
    agent
        .set_provider_registry(
            providers.clone(),
            caps.clone(),
            pending.clone(),
            data.into(),
        )
        .await;
    let user = auth::load_auth_state(data)?.sessions[0]
        .grant
        .principal_id
        .clone();
    let (handle, _) = agent
        .start_resident_by_bundle(
            data,
            &old.bundle_cid,
            Some(BridgePrincipal::for_test(&user)),
        )
        .await?;
    wait_capsule_running(&agent, handle.id.as_str()).await;
    let app = build_router(ServerConfig {
        runtime: agent.clone(),
        session_registry: sessions,
        capability_manager: caps,
        capability_store: store,
        pending_store: pending,
        namespace_store: None,
        provider_registry: None,
        audit_log: None,
        identity_state: None,
        docs_dir: None,
        addr: "127.0.0.1:0".into(),
        capsule_dir: None,
        data_dir: Some(data.into()),
        local_apps_dir: Some(data.into()),
        tls_config: None,
        supervisor: None,
        ready_tx: None,
        attach_secret: Some(secret.clone()),
        host_helpers: Vec::new(),
        agents_only: true,
        listener: None,
    })?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let local = listener.local_addr()?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let sleeper = std::process::Command::new("sleep").arg("180").spawn()?;
    let sleeper_pid = sleeper.id();
    struct Stop {
        server: tokio::task::JoinHandle<std::io::Result<()>>,
        sleeper: std::process::Child,
    }
    impl Drop for Stop {
        fn drop(&mut self) {
            self.server.abort();
            let _ = self.sleeper.kill();
            let _ = self.sleeper.wait();
        }
    }
    let _stop = Stop { server, sleeper };
    let client = crate::tls_provider::reqwest_client_builder()
        .timeout(std::time::Duration::from_secs(2))
        .no_proxy()
        .build()?;
    let health = format!("http://{local}/api/health");
    let mut up = false;
    for _ in 0..50 {
        if client
            .get(&health)
            .send()
            .await
            .ok()
            .is_some_and(|response| response.status().is_success())
        {
            up = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    anyhow::ensure!(up, "agent plane did not accept connections");
    let coords = RuntimeCoords {
        api_url: format!("http://{local}"),
        attach_secret: secret,
        pid: sleeper_pid,
        runtime_kind: "agent".into(),
        binary_sha256: String::new(),
        policy_sha256: String::new(),
        dependency_sha256: String::new(),
        generation: String::new(),
        process_start: String::new(),
        home_url: String::new(),
    };
    write_runtime_coords(&agent_plane::coords_path(data), &coords)?;
    assert!(agent_plane::watched_runtimes(data).is_empty());
    let catalog = publish_catalog_revocation(remote, &old.bundle_cid, "Withdrawn")?;
    if restart {
        record_revocations(data, &catalog.revocations)?;
        let addr = "127.0.0.1:0";
        let _lock = crate::host_lock::start_host_for_agents(data, "gateway", addr, |_| Ok(()))?;
        let gateway = start_gateway_server_with_ready(
            addr,
            None,
            Default::default(),
            data.into(),
            data.into(),
            None,
        );
        let wait_for_stop = async {
            while agent
                .get_capsule(handle.id.as_str())
                .await
                .unwrap()
                .ended_at
                .is_none()
            {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        };
        tokio::select! {
            result = gateway => anyhow::bail!("gateway exited during startup: {result:?}"),
            result = tokio::time::timeout(std::time::Duration::from_secs(10), wait_for_stop) => {
                anyhow::ensure!(result.is_ok(), "startup left the revoked agent running");
            }
        }
    } else {
        CATALOG_LOOPBACK
            .scope(
                remote.to_owned(),
                refresh_publisher_catalog(&cli, data, key.did(), [&source]),
            )
            .await?;
    }
    let row = agent.get_capsule(handle.id.as_str()).await.unwrap();
    assert_eq!(row.cause.as_deref(), Some("revoked"), "{row:?}");
    assert!(row.ended_at.is_some(), "{row:?}");
    assert!(agent_plane::coords_path(data).is_file());
    Ok(())
}

/// A publisher change that lands after the capsule is registered stops it
/// and names that cause. It does not claim the revocation store is unreadable.
#[tokio::test]
async fn a_detached_recheck_names_a_changed_publisher() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, _, other_key, _) = homes(publisher.path(), data).await?;
    fs::write(
        data.join("components.json"),
        r#"{"external":{},"capsules":{},"profiles":{}}"#,
    )?;
    let old = publish_without_record(publisher.path(), "0.1.0")?;
    let sig = data.join("signature.json");
    fs::write(&sig, &old.bundle_signature_json)?;
    stage_bundle(&rt, data, &publisher.path().join("0.1.0"), &sig).await?;
    install_or_update_staged_app(&rt, data, &old.bundle_cid).await?;
    let pause = rt.arm_live_run_await("register");
    let start = {
        let rt = rt.clone();
        let data = data.to_path_buf();
        let cid = old.bundle_cid.clone();
        async move {
            rt.start_resident_by_bundle(
                &data,
                &cid,
                Some(BridgePrincipal::for_test("person:local:notes")),
            )
            .await
        }
    };
    let swapped = async {
        pause.entered.notified().await;
        let app = list_installed_apps(data)?.remove(0);
        let removal = Removal {
            publisher_did: app.publisher_did,
            app_name: app.app_name,
            install_number: app.install_number,
        };
        begin_removal(data, &removal)?;
        end_removal(data, &removal)?;
        let files = publisher.path().join("0.1.0");
        let other = data.join("other.sig.json");
        sign_without_record(data, &files, Some(&other))?;
        stage_bundle(&rt, data, &files, &other).await?;
        install_or_update_staged_app(&rt, data, &old.bundle_cid).await?;
        pause.release.notify_one();
        Ok::<_, anyhow::Error>(())
    };
    let (result, swapped) = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        tokio::join!(start, swapped)
    })
    .await?;
    swapped?;
    assert_eq!(
        result.unwrap_err(),
        BundleRefusal::PublisherChanged(other_key.fingerprint().into())
    );
    let rows = rt.list_capsules().await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].cause.as_deref(), Some("publisher changed"));
    assert_ne!(
        rows[0].cause.as_deref(),
        Some("revocation store unreadable")
    );
    assert_eq!(rows[0].status, crate::runtime::CAPSULE_STOPPED);
    Ok(())
}

/// A service of another maker comes only when the owner installs it. After that
/// a refresh brings its updates and its withdrawal, as it does for apps.
#[tokio::test]
async fn a_refresh_updates_and_withdraws_a_service() -> Result<()> {
    use crate::outside_services::{self as services, kept, tests::fake_program, tests::settle};
    use crate::service_kit::tests::bundle;
    let (publisher, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let (remote, data) = (publisher.path(), home.path());
    let (rt, key, _, source) = homes(remote, data).await?;
    let refresh = || {
        Box::pin(CATALOG_LOOPBACK.scope(
            remote.into(),
            refresh_publisher_catalog(&rt, data, key.did(), [&source]),
        ))
    };
    let folder = |version: &str| remote.join(format!("weather-{version}"));
    let publish = |version: &str, operations: Value| -> Result<CatalogAppEntry> {
        let program = fake_program();
        bundle(
            &folder(version),
            key.did(),
            ("weather", version),
            &program,
            |it| {
                // What it says of itself has each operation, by its name.
                let methods = it["interfaces"][0]["methods"].as_array_mut().unwrap();
                for name in operations.as_array().unwrap() {
                    if methods.iter().all(|method| method["id"] != *name) {
                        let mut method = methods[0].clone();
                        let resource = method["resource"].as_str().unwrap();
                        let service = resource.rsplit_once('/').unwrap().0;
                        method["resource"] = format!("{service}/{}", name.as_str().unwrap()).into();
                        (method["id"], method["operation"]) = (name.clone(), name.clone());
                        methods.push(method);
                    }
                }
                methods.sort_by_key(|method| method["id"].to_string());
                it["authority"]["capabilities"][0]["operations"] = operations;
            },
        );
        Ok(publish_catalog_app(remote, &folder(version))?
            .entries
            .pop()
            .unwrap())
    };
    let name = services::full_name(key.did(), "weather")?;
    let here = || kept::here(data).map(|mut here| here.remove(&name).unwrap_or_default());
    let state = || services::shown(data, |_| false).map(|mut rows| rows.remove(0).state);

    let first = publish("0.1.0", json!(["recall"]))?;
    assert!(first.is_service(), "{}", first.archive_path);
    refresh().await?;
    assert_eq!(
        here()?,
        kept::Bundles::default(),
        "a refresh brought a new service"
    );
    // An app cannot take the place of the service in the catalog, nor the other way.
    let app = remote.join("app-of-that-name");
    write_component(&app, "weather", "0.9.0", false, None)?;
    let refused = publish_catalog_app(remote, &app).unwrap_err().to_string();
    assert!(refused.contains("under one name"), "{refused}");

    let signature = data.join("signature.json");
    fs::write(&signature, &first.bundle_signature_json)?;
    // A terminal stores it when a refresh knows where to ask its maker, and Home
    // goes on knowing that when the owner's list of sources no longer says it.
    let ask = || services::may_come_from_terminal(data, &folder("0.1.0"), &signature);
    let refused = ask().unwrap_err().to_string();
    assert!(
        refused.ends_with("Nothing was stored. Install this service from Marketplace."),
        "{refused}"
    );
    let sources = crate::sources::trusted_sources_path(data);
    let mut named = json!({"sources": [source]});
    fs::write(&sources, named.to_string())?;
    assert!(ask().is_err(), "a source without an address");
    named["sources"][0]["connect_ticket"] = json!("ticket");
    fs::write(&sources, named.to_string())?;
    ask()?;
    stage_bundle(&rt, data, &folder("0.1.0"), &signature).await?;
    assert_eq!(
        services::stored_from_terminal(data, &first.bundle_cid)?,
        Some("This is a service. Home asks you in Inbox if you want to use it.")
    );
    fs::remove_file(&sources)?;
    let known = refresh_source(data, key.did())?.expect("no address for updates");
    assert_eq!(known.connect_ticket, "ticket");
    approve_bundle_for_start_test(data, &first.bundle_cid).await;

    // The same rights: no new yes. More rights: the owner decides.
    let second = publish("0.2.0", json!(["recall"]))?;
    refresh().await?;
    let now = here()?;
    assert_eq!(
        (now.active, now.waiting),
        (Some(second.bundle_cid.clone()), None)
    );
    settle(data);
    let third = publish("0.3.0", json!(["recall", "list_all"]))?;
    refresh().await?;
    assert_eq!(here()?.waiting, Some(third.bundle_cid.clone()));
    let card = bundle_card_for_start_test(data).await;
    assert_eq!(card["title"], "Update the service \"weather\" to 0.3.0");
    let body = card["body"].as_str().unwrap();
    assert!(
        body.starts_with("New in this version: list all.\nThe version you have goes on"),
        "{body}"
    );
    assert!(
        body.contains("it cannot open your files or your keys"),
        "{body}"
    );
    assert!(
        body.ends_with(&format!("Its publisher has the key {}.", key.fingerprint())),
        "{body}"
    );
    for word in ["scheme", "rights", "did:key", "bafy", "Bundle"] {
        assert!(!body.contains(word), "{word}: {body}");
    }
    decide_bundle_for_start_test(data, &third.bundle_cid, false).await;
    assert!(!data
        .join("capsules/by-cid")
        .join(&third.bundle_cid)
        .exists());
    refresh().await?;
    let now = here()?;
    assert_eq!(
        (now.active, now.waiting),
        (Some(second.bundle_cid.clone()), None),
        "asked again"
    );

    // A newer request takes the place of one that still waits.
    let fourth = publish("0.4.0", json!(["recall", "list_all"]))?;
    refresh().await?;
    assert_eq!(here()?.waiting, Some(fourth.bundle_cid.clone()));
    let fifth = publish("0.5.0", json!(["recall", "list_all", "count"]))?;
    refresh().await?;
    assert_eq!(here()?.waiting, Some(fifth.bundle_cid.clone()));
    assert!(!data
        .join("capsules/by-cid")
        .join(&fourth.bundle_cid)
        .exists());

    // The version in use is withdrawn, and a repaired one follows.
    assert_eq!(state()?, "stopped");
    publish_catalog_revocation(remote, &second.bundle_cid, "It has a fault")?;
    refresh().await?;
    assert_eq!(state()?, "withdrawn");
    let sixth = publish("0.6.0", json!(["recall"]))?;
    refresh().await?;
    assert_eq!(here()?.active, Some(sixth.bundle_cid.clone()));
    assert_eq!(state()?, "stopped");
    let (code, _) = home_apps(
        data,
        "remove",
        json!({"publisher_did": key.did(),
        "app_name": "weather", "install_number": 0}),
    )
    .await?;
    assert_eq!(code, 404, "a service is no app");
    services::remove(data, &name).await?;
    assert_eq!(here()?, kept::Bundles::default());
    Ok(())
}
