#![cfg(unix)]

use crate::{
    api::{gateway::*, server::tests::test_server},
    app_catalog::{publish_catalog_app, publish_catalog_revocation, CatalogAppEntry},
    app_catalog_sync::{refresh_publisher_catalog, RefreshError},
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
use anyhow::{Context, Result};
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
use std::{fs, path::Path, sync::Arc};
use tower::ServiceExt;

fn publish(dir: &Path, version: &str, wide: bool) -> Result<CatalogAppEntry> {
    let folder = dir.join(version);
    fs::create_dir_all(&folder)?;
    let mut manifest: Value =
        serde_json::from_str(&crate::runtime::tests::component_manifest_json("notes-app"))?;
    manifest["version"] = version.into();
    manifest["bus_contract"] = elastos_common::ELASTOS_BUS_V2_CONTRACT.into();
    manifest["wit_world_sha256"] = elastos_common::elastos_bus_v2_wit_sha256().into();
    if wide {
        manifest["asks"] =
            json!([{"resource":"localhost://Users/self/Documents/*","actions":["write"]}]);
    }

    let wasm = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))?;
    fs::write(folder.join("capsule.json"), manifest.to_string())?;
    fs::write(folder.join("app.component.wasm"), wasm)?;
    Ok(publish_catalog_app(dir, &folder)?.entries.pop().unwrap())
}

async fn runtime(data: &Path) -> Result<Arc<Runtime>> {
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
    let uri = format!("{root}/.AppData/notes-app/state.json");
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
    rt.set_provider_registry(
        Arc::new(ProviderRegistry::new()),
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
    let body = json!({"request_id":"open","capsule":"home-gui","interface":"elastos.shell.gui",
        "method":"capsule.open","input":{"target":"notes-app"}});
    let request = Request::post("/api/capsules/interfaces/invoke")
        .header("host", "localhost")
        .header("origin", "null")
        .header(
            "x-elastos-home-token",
            test_app_token(data, "home-gui", grant)?,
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
    grant.apps.push("home-gui".into());
    auth::store_session_grant(data, grant)?;
    fs::create_dir_all(data.join("capsules/home-gui"))?;
    fs::write(
        data.join("capsules/home-gui/capsule.json"),
        include_bytes!("../../../../capsules/home-gui/capsule.json"),
    )?;
    fs::write(
        data.join("components.json"),
        r#"{"external":{"home-gui":{"install_path":"capsules/home-gui","platforms":{}}},"capsules":{},"profiles":{}}"#,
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

async fn homes(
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
            refresh_publisher_catalog(&rt, data, key.did(), &source),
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
            refresh_publisher_catalog(&rt, data, key.did(), &source),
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
    assert!(
        cards
            .iter()
            .any(|(id, _, body)| id == &format!("app-update-request:{wide}")
                && body.contains("write"))
    );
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

async fn remove(data: &Path, did: &str, delete: bool) -> Result<(u16, Value)> {
    let grant = &auth::load_auth_state(data)?.sessions[0].grant;
    let apps = list_installed_apps(data)?;
    let app = apps.iter().find(|app| app.publisher_did == did);
    let body = json!({"publisher_did":did,"app_name":"notes-app","delete_saved_state":delete,
        "install_number":app.map_or(0, |app| app.install_number)});
    let request = Request::post("/api/home/apps/remove")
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
            refresh_publisher_catalog(&rt, data, did, &source),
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
    let (status, body) = remove(data, did, false).await?;
    assert_eq!(
        (status, &body["saved_state"]),
        (200, &json!("kept")),
        "{body}"
    );
    assert!(list_installed_apps(data)?.is_empty());
    state(data, false)?;
    assert_eq!(
        remove(data, did, false).await?.1["code"],
        "app_not_installed"
    );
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

    // Installed again, it opens with the same data. Deleting is a choice.
    install_or_update_staged_app(&rt, data, &next).await?;
    state(data, false)?;
    let root = auth::principal_localhost_root(&user);
    let folder =
        |name: &str| rooted_localhost_fs_path(data, &format!("{root}/.AppData/{name}")).unwrap();
    fs::create_dir_all(folder("ElastOS"))?;
    fs::write(folder("ElastOS").join("mine"), b"kept")?;
    let (status, body) = remove(data, did, true).await?;
    assert_eq!(
        (status, &body["saved_state"]),
        (200, &json!("deleted")),
        "{body}"
    );
    assert!(!folder("notes-app").exists());
    assert_eq!(fs::read(folder("ElastOS").join("mine"))?, b"kept");

    // The removal finishes, and deletes what was asked, when the caller leaves.
    install_or_update_staged_app(&rt, data, &next).await?;
    fs::create_dir_all(folder("notes-app"))?;
    tokio::select! {
        biased;
        done = remove(data, did, true) => panic!("not interrupted: {done:?}"),
        () = tokio::task::yield_now() => {}
    }
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while folder("notes-app").exists() || !list_installed_apps(data).unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await?;

    // A withdrawal outlives the removal.
    install_or_update_staged_app(&rt, data, &next).await?;
    publish_catalog_revocation(remote, &next, "Withdrawn")?;
    refresh().await?;
    assert_eq!(remove(data, did, false).await?.0, 200);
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
    let refresh = refresh_publisher_catalog(&rt, data, did, &source);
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

#[tokio::test]
async fn deleting_app_data_never_reaches_another_owner() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, key, other, _) = homes(publisher.path(), data).await?;
    let did = key.did();
    let old = publish(publisher.path(), "0.1.0", false)?;
    install(data, &rt, publisher.path(), &old).await?;
    let user = auth::load_auth_state(data)?.sessions[0]
        .grant
        .principal_id
        .clone();
    // What the install command shows before anyone approves.
    let told = describe_staged_app(data, &old.bundle_cid)?;
    assert!(told.starts_with("notes-app 0.1.0 "), "{told}");
    let absent = describe_staged_app(&data.join("empty"), &old.bundle_cid);
    assert!(absent.unwrap_err().to_string().contains("stage-bundle"));
    let folder = |app: &str| saved_state_folder(data, &user, did, app);
    assert!(folder("notes-app")?.ends_with(".AppData/notes-app"));
    for name in [
        "elastos",
        "ElastOS",
        "agents",
        "localhost",
        "library",
        "home-gui",
        "wallet",
        "",
        ".",
        "..",
        "a/b",
        "a\\b",
        "Notes",
    ] {
        let refused = folder(name).unwrap_err();
        assert_eq!(refused.to_string(), SHARED_DATA, "{name}");
    }
    // A link in place of the folder is not followed.
    state(data, true)?;
    let path = folder("notes-app")?;
    let elsewhere = data.join("elsewhere");
    fs::rename(&path, &elsewhere)?;
    std::os::unix::fs::symlink(&elsewhere, &path)?;
    assert_eq!(remove(data, did, true).await?.0, 409);
    assert!(elsewhere.join("state.json").exists());
    assert_eq!(list_installed_apps(data)?.len(), 1);
    fs::remove_file(&path)?;
    fs::rename(&elsewhere, &path)?;
    // Another publisher's app of the same name keeps its data in that folder.
    let mine = list_installed_apps(data)?.remove(0);
    let mut twin = mine.clone();
    twin.publisher_did = other.did().into();
    let twin_removal = list_app_for_test(data, twin.clone())?;
    let (status, body) = remove(data, did, true).await?;
    assert_eq!(
        (status, &body["code"]),
        (409, &json!("saved_state_shared")),
        "{body}"
    );
    assert_eq!(
        list_installed_apps(data)?.len(),
        2,
        "a refusal changed the list"
    );
    // It was removed and its data kept. That still is not this app's to delete,
    // neither before the removal nor when it arrived during one.
    begin_removal(data, &twin_removal, None)?;
    assert_eq!(finish_removal(data, &twin_removal)?, SavedState::Kept);
    assert_eq!(remove(data, did, true).await?.0, 409);
    let removal = Removal {
        publisher_did: did.into(),
        app_name: "notes-app".into(),
        install_number: mine.install_number,
    };
    begin_removal(data, &removal, Some(&user))?;
    assert_eq!(finish_removal(data, &removal)?, SavedState::Kept);
    // The same publisher's "Notes-App" is another app, with the same folder on
    // some systems. It is not installed beside "notes-app". A list that has both
    // already deletes neither one's data.
    install_or_update_staged_app(&rt, data, &old.bundle_cid).await?;
    let (members, mut manifest) = rt.admit_app_install(data, &old.bundle_cid).await?;
    manifest.name = "Notes-App".into();
    let owner = crate::app_install::Request::Owner(None);
    let refused = install_admitted(data, &old.bundle_cid, (members, manifest), owner).await;
    assert_eq!(refused.unwrap_err().to_string(), SAME_NAME);
    let mut capital = mine.clone();
    (capital.app_name, capital.publisher_did) = ("Notes-App".into(), did.into());
    let alone = tempfile::tempdir()?;
    fs::copy(
        data.join("components.json"),
        alone.path().join("components.json"),
    )?;
    let capital = list_app_for_test(alone.path(), capital)?;
    let shared = || saved_state_folder(alone.path(), &user, did, "notes-app").unwrap_err();
    assert_eq!(shared().to_string(), SHARED_DATA);
    begin_removal(alone.path(), &capital, None)?;
    finish_removal(alone.path(), &capital)?;
    assert_eq!(shared().to_string(), SHARED_DATA);
    state(data, false)
}

/// A removal deletes the saved data of the one installation it was approved
/// for. Every install and every removal after it makes it stale.
#[tokio::test]
async fn a_removal_deletes_only_what_it_was_approved_for() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let data = home.path();
    let (rt, key, other, _) = homes(publisher.path(), data).await?;
    let old = publish(publisher.path(), "0.1.0", false)?;
    install(data, &rt, publisher.path(), &old).await?;
    let user = auth::load_auth_state(data)?.sessions[0]
        .grant
        .principal_id
        .clone();
    let own = saved_state_folder(data, &user, key.did(), "notes-app")?;
    let current = || -> Result<Removal> {
        let app = list_installed_apps(data)?.remove(0);
        Ok(Removal {
            publisher_did: app.publisher_did,
            app_name: app.app_name,
            install_number: app.install_number,
        })
    };
    let reinstall = || install_or_update_staged_app(&rt, data, &old.bundle_cid);
    fs::create_dir_all(&own)?;

    // Asked to delete, then installed again: the new copy keeps its note.
    let first = current()?;
    begin_removal(data, &first, Some(&user))?;
    reinstall().await?;
    assert_eq!(finish_removal(data, &first)?, SavedState::Kept);
    assert!(own.exists() && list_installed_apps(data)?.len() == 1);
    // And removed again with its data kept: the first one still is stale.
    let second = current()?;
    assert_ne!(first.install_number, second.install_number);
    begin_removal(data, &second, None)?;
    assert_eq!(finish_removal(data, &first)?, SavedState::Kept);
    assert!(own.exists() && list_installed_apps(data)?.is_empty());
    assert_eq!(finish_removal(data, &second)?, SavedState::Kept);
    assert!(unfinished_removals(data)?.is_empty());

    // An old approval cannot remove the new installation either.
    reinstall().await?;
    let stale = begin_removal(data, &second, Some(&user)).unwrap_err();
    assert_eq!(stale.to_string(), APPS_CHANGED);

    // Home stops right after the removal was written down. While something may
    // still run, or Home cannot tell whose folder it is, nothing is deleted and
    // the removal stays open. The app is not listed again.
    begin_removal(data, &current()?, Some(&user))?;
    let open = || -> Result<bool> {
        Ok(own.exists()
            && unfinished_removals(data)?.len() == 1
            && list_installed_apps(data)?.is_empty())
    };
    assert!(open()?);
    let coords = crate::runtime_control::home_runtime_coord_path(data);
    let components = data.join("components.json");
    let inventory = fs::read(&components)?;
    for unclear in [&coords, &components] {
        fs::write(unclear, b"{")?;
        crate::api::gateway::finish_left_removals(data).await?;
        assert!(open()?, "{}", unclear.display());
        let _ = fs::remove_file(&coords);
        fs::write(&components, &inventory)?;
    }
    // The next start ends it, and a second one finds nothing left to do.
    for _ in 0..2 {
        crate::api::gateway::finish_left_removals(data).await?;
        assert!(!own.exists() && unfinished_removals(data)?.is_empty());
    }
    // This person's copy is gone, so the next app of that name is free for
    // them, and for nobody else.
    saved_state_folder(data, &user, other.did(), "notes-app")?;
    let someone = saved_state_folder(data, "person:local:else", other.did(), "notes-app");
    assert_eq!(someone.unwrap_err().to_string(), SHARED_DATA);

    // A recovered owner keeps the folder of their first Home.
    let mut people = auth::load_auth_state(data)?;
    let person = people
        .principals
        .iter_mut()
        .find(|p| p.principal_id == user);
    person.context("the owner")?.localhost_root =
        auth::principal_localhost_root("person:local:first");
    auth::save_auth_state(data, &people, None)?;
    let recovered = saved_state_folder(data, &user, key.did(), "notes-app")?;
    assert_ne!(recovered, own);

    // An approval to install names the list it was given for. It works once.
    let number = list_number(data)?;
    let cid = &old.bundle_cid;
    install_approved_app(&rt, data, cid, Some(number)).await?;
    begin_removal(data, &current()?, None)?;
    let again = install_approved_app(&rt, data, cid, Some(number)).await;
    assert_eq!(again.unwrap_err().to_string(), APPS_CHANGED);
    assert!(list_installed_apps(data)?.is_empty());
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
    let sig = crate::publisher_key::sign_bundle(dir, &folder, None)?;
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
    agent
        .set_provider_registry(
            Arc::new(ProviderRegistry::new()),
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
                refresh_publisher_catalog(&cli, data, key.did(), &source),
            )
            .await?;
    }
    let row = agent.get_capsule(handle.id.as_str()).await.unwrap();
    assert_eq!(row.cause.as_deref(), Some("revoked"), "{row:?}");
    assert!(row.ended_at.is_some(), "{row:?}");
    assert!(agent_plane::coords_path(data).is_file());
    Ok(())
}
