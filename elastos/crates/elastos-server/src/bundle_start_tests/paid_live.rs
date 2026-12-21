//! scripts/paid-launch-live.py builds the guest, CLI and providers, then runs
//! this test in a fresh process so the worker sees the managed Home root.
use super::*;
use elastos_runtime::provider::{BridgeProviderConfig, CapsuleProvider, ProviderBridge};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;

fn paid_manifest() -> String {
    let asks = json!([{"resource":"localhost://launch/access-proof","actions":["read"]}]);
    let mut app: Value = serde_json::from_str(&v2_manifest("paid", asks)).unwrap();
    app["access"] = paid_access();
    app.to_string()
}

#[tokio::test]
async fn paid_resident_binds_home_device() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let publisher = key(137);
    let home = Home::trusting(&[&publisher]).await;
    if let Some(target) = std::env::var_os("ELASTOS_TEST_PAID_TARGET") {
        paid_resident_verifies_home_proof(&home, Path::new(&target), &publisher).await;
        return;
    }

    // Ordinary unit runs need no provider executables. Check what the
    // admitted guest sees, with distinct keys in the two Home directories.
    let data = home.data();
    empty_installed_inventory(&data);
    let (_, signer) = elastos_identity::load_or_create_did(&data).unwrap();
    let child = crate::runtime_control::managed_home_child_data_dir(&data);
    assert_ne!(
        signer,
        elastos_identity::load_or_create_did(&child).unwrap().1
    );
    let probe = wat::parse_str(include_str!(
        "../../../../tests/fixtures/components/v2-context.wat"
    ))
    .unwrap();
    let cid = home
        .staged("paid", &paid_manifest(), &probe, &publisher)
        .await;
    let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(&data);
    let rt = &home.runtime;
    rt.set_access_gate(Arc::new(PaidGate(true))).await;
    let (handle, _) = rt
        .start_resident_by_bundle(
            &child,
            &cid,
            Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON)),
        )
        .await
        .unwrap();
    let id = handle.id.as_str();
    wait_capsule_running(rt, id).await;
    rt.component_guests()
        .unwrap()
        .deliver_grant_revoked(&handle.id, "context-probe")
        .await
        .unwrap();
    for _ in 0..12 {
        let entry = rt.get_capsule(id).await.unwrap();
        if entry.ended_at.is_some() {
            assert!(entry
                .cause
                .unwrap()
                .contains(&format!("{cid}|{id}|{id}|{signer}")));
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("context probe did not finish");
}

async fn provider(
    registry: &ProviderRegistry,
    target: &Path,
    root: &Path,
    scheme: &str,
    extra: Value,
) -> Arc<ProviderBridge> {
    let path = target.join(format!("debug/{scheme}-provider"));
    let executable = crate::test_support::fixture_executable(&path);
    let config = BridgeProviderConfig {
        base_path: root.display().to_string(),
        extra,
        ..Default::default()
    };
    let bridge = Arc::new(ProviderBridge::spawn(&executable, config).await.unwrap());
    let provider = CapsuleProvider::with_scheme(bridge.clone(), scheme);
    registry
        .register_sub_provider(scheme, Arc::new(provider))
        .await
        .unwrap();
    bridge
}

async fn account(wallet: &ProviderBridge, person: &str) -> String {
    use elastos_wallet_contract::*;
    let id = format!("wallet-request:{:032x}", rand::random::<u128>());
    let ctx = VerifiedWalletInvocationContext::new(person, &id, None, &id, "runtime", &id).unwrap();
    let op = WalletProviderOperationV2::CreateManagedAccount {
        chain_namespace: "eip155:8453".into(),
        label: Some("Test: paid 🏠".into()),
        create_new: true,
    };
    let now = crate::auth::now_ts();
    let req =
        WalletProviderRequestV2::new(&ctx, id, now, now + MAX_INVOCATION_TTL_SECS, op).unwrap();
    let mut reply = wallet
        .send_raw(&json!({"op":WALLET_BUS_OPERATION,"request":req}))
        .await
        .unwrap();
    let answer: WalletProviderResponseV2 = serde_json::from_value(reply["data"].take()).unwrap();
    answer.validate_for_request(&req).unwrap();
    let WalletResultV2::Ok { data } = answer.result else {
        panic!("account creation refused")
    };
    data["account"]["address"]
        .as_str()
        .unwrap()
        .to_ascii_lowercase()
}

async fn chain_config(holder: &str, other: &str, publisher: &SigningKey) -> Value {
    use axum::{routing::post, Json, Router};
    let call = |address: &str| {
        format!(
            "0xcf56b4eb{:0>64}{:0>64}{:064x}",
            &address[2..],
            "ab".repeat(20),
            7
        )
    };
    let yes = call(holder);
    let no = call(other);
    assert_ne!(yes, no);
    let hash = format!("0x{}", "aa".repeat(32));
    let block =
        json!({"number":"0x2c","timestamp":format!("0x{:x}",crate::auth::now_ts()),"hash":hash});
    let gateway = format!("0x{:040x}", 1);
    let address = gateway.clone();
    let rpc = Router::new().route(
        "/",
        post(move |Json(q): Json<Value>| {
            let result = match q["method"].as_str().unwrap() {
                "eth_chainId" => json!("0x2105"),
                "eth_getBlockByNumber" if q["params"] == json!(["latest", false]) => block.clone(),
                "eth_call" => {
                    assert_eq!(q["params"][0]["to"], address);
                    assert_eq!(q["params"][1]["blockHash"], hash);
                    let data = &q["params"][0]["data"];
                    assert!(data == yes.as_str() || data == no.as_str());
                    json!(format!("0x{:064x}", u8::from(data == yes.as_str())))
                }
                _ => panic!("unexpected RPC"),
            };
            async move { Json(json!({"jsonrpc":"2.0","id":q["id"],"result":result})) }
        }),
    );
    let rpc = rpc.layer(axum::extract::DefaultBodyLimit::max(4096));
    let oversized = Request::post("/")
        .header("content-type", "application/json")
        .body(Body::from(vec![b' '; 4097]))
        .unwrap();
    let response = rpc.clone().oneshot(oversized).await.unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // Two independent loopback origins for corroboration. The current-thread
    // test runtime drops both listeners when this single test ends.
    let mut urls = Vec::new();
    for _ in 0..2 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        urls.push(format!("http://{}", listener.local_addr().unwrap()));
        let app = rpc.clone();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    }
    json!({"protected_content_runtime_issuer":format!("0x{}",hex::encode(publisher.verifying_key().as_bytes())),
        "protected_content_network":{"id":"base-mainnet","display_name":"Base","kind":"evm_json_rpc",
        "chain_id":8453,"native_symbol":"ETH","provider":"test","mainnet":false,"rpc_url":urls[0],
        "rights_methods":[{"id":"has_access_by_content_id","contract":gateway,
        "abi":"has_access_by_content_id_address_bytes16","selector":"0x12345678",
        "protected_content_policies":[{"action":"view","evidence_rpc_urls":urls}]}],
        "protected_content_creator_mint":{"ledger":paid_access()["contract"],"pay_token":format!("0x{:040x}",2),
        "asset_created_emitter":format!("0x{:040x}",3),"abi":"elacity_mint_v1"},
        "protected_content_market":{"authority_gateway_contract":gateway,"evidence_rpc_urls":urls}}})
}

async fn paid_resident_verifies_home_proof(home: &Home, target: &Path, publisher: &SigningKey) {
    use elastos_compute::providers::bus2_ui::Block;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    const OTHER: &str = "person:local:other";
    let data =
        PathBuf::from(std::env::var_os("ELASTOS_HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR").unwrap());
    let scratch = PathBuf::from(std::env::var_os("HOME").unwrap());
    assert_eq!(data, crate::sources::default_data_dir());
    assert!(data.starts_with(&scratch));
    assert!(!data.join("identity").exists());
    assert!(!data.join("components.json").exists());
    assert!(scratch.join("src/lib.rs").is_file());
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    let mut config = fs::OpenOptions::new()
        .append(true)
        .open(data.join("config.toml"))
        .unwrap();
    writeln!(
        config,
        "\ntrusted_keys = [\"{}\"]",
        hex::encode(publisher.verifying_key().to_bytes())
    )
    .unwrap();
    drop(config);
    let core =
        fs::read(target.join("wasm32-unknown-unknown/release/elastos_bus_v2_conformance.wasm"))
            .unwrap();
    let guest = wit_component::ComponentEncoder::default()
        .module(&core)
        .unwrap()
        .validate(true)
        .encode()
        .unwrap();
    let folder = home.bundle("paid", &paid_manifest(), &guest);
    let cid = bundle_cid(&folder).unwrap();
    let sig = home.dir.path().join("paid.sig.json");
    fs::write(&sig, signed(&cid, publisher)).unwrap();
    let stage = std::process::Command::new(target.join("debug/elastos"))
        .arg("stage-bundle")
        .arg(folder)
        .arg("--signature")
        .arg(sig)
        .output()
        .unwrap();
    assert!(
        stage.status.success(),
        "{}",
        String::from_utf8_lossy(&stage.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&stage.stdout).unwrap()["cid"],
        cid
    );
    empty_installed_inventory(&data);
    let (_, signer) = elastos_identity::load_or_create_did(&data).unwrap();
    for id in [PERSON, OTHER] {
        crate::collaboration_profile_authority::tests::write_test_profile(&data, id, "Test Person");
    }
    let holder =
        crate::protected_content_runtime::load_runtime_custody_profile_did(&data, PERSON).unwrap();
    let child = crate::runtime_control::managed_home_child_data_dir(&data);
    assert_ne!(
        signer,
        elastos_identity::load_or_create_did(&child).unwrap().1
    );
    let registry = Arc::new(ProviderRegistry::new());
    let wallet = provider(&registry, target, &data, "wallet", Value::Null).await;
    let owner = account(&wallet, PERSON).await;
    let other = account(&wallet, OTHER).await;
    let extra = chain_config(&owner, &other, publisher).await;
    let chain = provider(&registry, target, &data, "chain", extra).await;
    let gateway = crate::api::gateway_local_control::start_gateway_local_control(&data, registry)
        .await
        .unwrap();
    let rt = &home.runtime;
    let caps = CapabilityManager::new(Arc::default(), Arc::default(), Arc::default());
    let pending = Arc::new(PendingRequestStore::new(caps.audit_log().clone()));
    rt.set_provider_registry(
        Arc::new(ProviderRegistry::new()),
        caps.into(),
        pending.clone(),
        child.clone(),
    )
    .await;
    let guests = rt.component_guests().unwrap();
    let start = |id| {
        rt.start_resident_by_bundle(
            &child,
            &cid,
            Some(crate::resource_bridge::BridgePrincipal::for_test(id)),
        )
    };
    // ComponentProvider swaps this bit just before spawning the v2 thread.
    // An empty list alone would miss a worker that started and already ended.
    guests.panic_next_v2.store(true, Ordering::SeqCst);
    assert_eq!(
        start(OTHER).await.unwrap_err(),
        BundleRefusal::AccessDenied("this person does not hold the paid item".into())
    );
    assert!(guests.panic_next_v2.swap(false, Ordering::SeqCst));
    assert!(rt.list_capsules().await.is_empty());
    println!("Non-holder refused before worker start");
    let (handle, _) = start(PERSON).await.unwrap();
    let id = handle.id.as_str();
    wait_capsule_running(rt, id).await;
    let message = serde_json::to_vec(&(signer, holder, crate::auth::now_ts())).unwrap();
    guests
        .deliver_launch_selector(&handle.id, PERSON, message)
        .await
        .unwrap();
    let mut frame = None;
    for _ in 0..12 {
        frame = guests.read_v2_frame(Some(PERSON), id).await;
        if frame.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let stopped = rt.stop_capsule_by_id(id).await.unwrap().unwrap();
    gateway.shutdown().await.unwrap();
    chain.shutdown().await.unwrap();
    wallet.shutdown().await.unwrap();
    assert!(pending.list_pending().await.is_empty());
    assert!(rt.bridge_tables_for_test(id).launch.is_none());
    assert_eq!(stopped.status, crate::runtime::CAPSULE_STOPPED);
    assert_eq!(frame.unwrap().nodes, vec![Block::text("Paid item 7")]);
    println!("Paid item 7 verified in WASM");
}
