#![cfg(unix)]

use crate::{
    api::{gateway::*, server::tests::test_server},
    app_catalog::{publish_catalog_app, publish_catalog_revocation, CatalogAppEntry},
    app_catalog_sync::{refresh_publisher_catalog, RefreshError},
    app_install::*,
    auth,
    bundle_admission::{BundleRefusal, BUNDLE_WALK_BUDGET},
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

async fn open(data: &Path) -> Result<Value> {
    let router = gateway_router(GatewayState {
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
    });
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
    match std::env::var("CC4_PROCESS") {
        Ok(role) => Box::pin(process(&role)).await,
        Err(_) => Box::pin(journey()).await,
    }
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
    let fresh = runtime(data).await?;
    let who = || Some(BridgePrincipal::for_test(&grant.principal_id));
    let refusal = fresh
        .start_resident_by_bundle(data, cid, who())
        .await
        .unwrap_err();
    assert_eq!(refusal.code(), "bundle_revoked");
    assert_eq!(
        fresh
            .run_by_bundle(data, cid, vec![], None)
            .await
            .unwrap_err(),
        refusal
    );
    let slot = data.join("capsules/by-cid").join(cid);
    assert_eq!(
        run_staged_folder(&fresh, data, &slot, vec![])
            .await
            .unwrap_err(),
        refusal
    );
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
    approve_pending_app_update(&rt, data, &wide).await?;
    assert_eq!(active(), wide);
    let fresh = runtime(data).await?;
    let race = fresh
        .start_resident_by_bundle_observed(data, &wide, who(), BUNDLE_WALK_BUDGET, |_| {
            record_revocations(data, &[withdrawal(key.signing_key(), &wide)]).unwrap()
        })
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
    let err = start().await.unwrap_err();
    assert!(err.to_string().contains("not a by-CID bundle"), "{err}");
    Ok(())
}

// The integration driver starts this test executable for each Home role.
// Keep test keys, passkey provisioning and Runtime setup out of the product CLI.
async fn process(role: &str) -> Result<()> {
    use crate::{carrier, runtime_control::*, sources::*};
    let data = default_data_dir();
    let remote = std::path::PathBuf::from(std::env::var_os("CC4_PUBLISHER").unwrap());
    anyhow::ensure!(data != remote && data.join("cc4-fixture").is_file());
    let ready = || fs::write(data.join(format!("{role}.ready")), []);
    let addr = "127.0.0.1:0";
    if role == "gateway" {
        let _lock = crate::host_lock::start_host_for_agents(&data, "gateway", addr, |_| Ok(()))?;
        return start_gateway_server_with_ready(
            addr,
            None,
            Default::default(),
            data.clone(),
            data,
            Some(|_| {
                fs::write(default_data_dir().join("gateway.ready"), []).unwrap();
            }),
        )
        .await;
    }
    if role == "publisher" {
        let key = open_publisher_key(&remote)?;
        let entry = publish(&remote, "0.1.0", false)?;
        let signed = withdrawal(key.signing_key(), &entry.bundle_cid);
        fs::write(remote.join("withdrawal.json"), serde_json::to_vec(&signed)?)?;
        let (device, did) = elastos_identity::load_or_create_did(&remote)?;
        let node = carrier::start_carrier_node_with_registry_bound(
            &device,
            &did,
            remote,
            None,
            Some(addr.parse()?),
            &[],
        )
        .await?;
        carrier::tests::wait_for_direct_endpoint_addr(&node.endpoint).await;
        let mut config = TrustedSourcesConfig::empty();
        let ticket = carrier::local_carrier_connect_ticket(&node.endpoint);
        let source = serde_json::from_value(json!({
            "name": "publisher", "publisher_dids": [key.did()],
            "publisher_node_id": node.endpoint.id().to_string(), "connect_ticket": ticket
        }))?;
        let routes = carrier::source_carrier_addrs(&source);
        assert!(!routes.is_empty() && routes.iter().all(|a| a.starts_with("127.0.0.1:")));
        config.upsert_source(source);
        save_trusted_sources(&data, &config)?;
        fs::write(
            data.join("config.toml"),
            format!(
                "[[trusted_publishers]]\ndid={:?}\nfingerprint={:?}\napproved_at=1\n",
                key.did(),
                key.fingerprint()
            ),
        )?;
        ready()?;
        return std::future::pending().await;
    }
    let rt = runtime(&data).await?;
    if role == "initial" {
        let file = publisher_root_path(&remote).join("app-catalog.json");
        let old = crate::app_catalog::verify_catalog_envelope(&fs::read(file)?)?
            .entries
            .remove(0);
        install(&data, &rt, &remote, &old).await?;
    }
    let secret = hex::encode(rand::random::<[u8; 32]>());
    let (app, shell, _, _) = server(&rt, &data, Some(secret.clone())).await;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let coords = serde_json::from_value(
        json!({"pid":std::process::id(),"runtime_kind":RUNTIME_KIND_MANAGED_HOME,
        "api_url":format!("http://{}",listener.local_addr()?),"attach_secret":secret}),
    )?;
    write_runtime_coords(&home_runtime_coord_path(&data), &coords)?;
    let result = APP_RUNTIME.scope((app.clone(), shell), open(&data)).await?;
    let installed = list_installed_apps(&data)?.remove(0);
    if role == "restart" {
        assert_eq!(result["code"], "bundle_revoked");
        let user = &auth::load_auth_state(&data)?.sessions[0].grant.principal_id;
        let who = Some(BridgePrincipal::for_test(user));
        let err = rt
            .start_resident_by_bundle(&data, &installed.active_cid, who)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "bundle_revoked");
        return state(&data, false);
    }
    let id = result["output"]["capsule_id"].as_str().unwrap();
    wait_capsule_running(&rt, id).await;
    let row = rt.get_capsule(id).await.unwrap();
    assert_eq!(row.bundle_cid.as_ref(), Some(&installed.active_cid));
    state(&data, role == "initial")?;
    if role == "initial" {
        // Simulate a gateway exit after durable recording and before the POST.
        let signed = serde_json::from_slice(&fs::read(remote.join("withdrawal.json"))?)?;
        record_revocations(&data, &[signed])?;
    }
    ready()?;
    axum::serve(listener, app).await?;
    Ok(())
}
