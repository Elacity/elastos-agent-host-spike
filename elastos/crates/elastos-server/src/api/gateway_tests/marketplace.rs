use super::*;

#[cfg(unix)]
#[tokio::test]
async fn marketplace_and_model_detail_share_one_installed_release_read_during_startup() {
    use crate::api::capsule_inventory::tests::{
        model_catalog_fixture, write_model_catalog_fixture,
    };
    use crate::installed_release::MARKETPLACE_DIGESTS;
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    let data = fs::canonicalize(dir.path()).unwrap();
    let state = test_state_without_source_mode(&data);
    let model = model_catalog_fixture();
    write_model_catalog_fixture(&data, &model);
    write_test_capsule_manifest(&data, MARKETPLACE_CAPSULE_ID);
    write_test_wasm_entrypoint(&data, MARKETPLACE_CAPSULE_ID);
    crate::setup::release_closure_tests::sign_installed_route_capsules(
        &data,
        &[MARKETPLACE_CAPSULE_ID],
    );
    let token = issue_home_launch_token(&data, MARKETPLACE_CAPSULE_ID).unwrap();
    let app = gateway_router(state);
    let runtime = data.join("fixture-runtime-bin");
    MARKETPLACE_DIGESTS
        .set((runtime.clone(), Default::default()))
        .unwrap();
    let reads = || {
        MARKETPLACE_DIGESTS
            .get()
            .unwrap()
            .1
            .load(std::sync::atomic::Ordering::SeqCst)
    };
    let request = |route: &'static str| {
        let response = app.clone().oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(route)
                .header("x-elastos-home-token", token.as_str())
                .body(Body::empty())
                .unwrap(),
        );
        async move {
            let response = response.await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
                .await
                .unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()
        }
    };
    let catalog = || request("/api/capsules/catalog");
    let interfaces = || request("/api/capsules/interfaces");
    let publisher = |reply: &Value| {
        let rows = reply["capsules"].as_array().unwrap();
        let signed = rows
            .iter()
            .find(|row| row["cid"] == model["entries"][0]["cid"])
            .unwrap();
        assert_eq!(signed["signature_state"], "catalog-signature-verified");
        assert!(signed["publisher_did"].is_string());
        rows.iter()
            .find(|row| row["name"] == MARKETPLACE_CAPSULE_ID)
            .unwrap()["publisher_did"]
            .clone()
    };

    // Marketplace loads both routes while the journey reads its own projection.
    // Opening the model repeats both reads after Home releases its start lock.
    crate::setup::wait_until_browser_stamps_are_stable(&data);
    let start_lock = data.join("managed-runtime-start.lock");
    fs::write(&start_lock, b"starting").unwrap();
    let (store, _, projection) = tokio::join!(catalog(), interfaces(), catalog());
    fs::remove_file(start_lock).unwrap();
    let (detail, _) = tokio::join!(catalog(), interfaces());
    let did =
        crate::crypto::encode_signing_key_did(&ed25519_dalek::SigningKey::from_bytes(&[0x71; 32]));
    for reply in [&store, &projection, &detail] {
        assert_eq!(publisher(reply), did);
    }
    assert_eq!(reads(), 1, "unchanged catalogue reads rehashed the runtime");

    let launch = || crate::setup::verify_installed_launch_closure(&data, MARKETPLACE_CAPSULE_ID);
    launch().await.unwrap();
    launch().await.unwrap();
    assert_eq!(reads(), 3, "each launch verifies independently");
    let original = fs::read(&runtime).unwrap();
    fs::write(&runtime, b"changed runtime").unwrap();
    assert_eq!(publisher(&catalog().await), Value::Null);
    assert_eq!(reads(), 4, "changed runtime was not checked");
    assert_eq!(publisher(&catalog().await), Value::Null);
    assert_eq!(reads(), 5, "failed verification was cached");
    assert_eq!(
        launch().await.unwrap_err().to_string(),
        "A part of Home was changed or is damaged: elastos. Close Home and start it again. If this message stays, run the installer again."
    );
    assert_eq!(reads(), 6);

    // The repaired runtime can name its publisher again. Even a harmless
    // whitespace edit to the signed components must invalidate that result.
    fs::write(&runtime, original).unwrap();
    crate::setup::wait_until_browser_stamps_are_stable(&data);
    assert_eq!(publisher(&catalog().await), did);
    assert_eq!(reads(), 7);
    let manifest = data.join("components.json");
    let mut bytes = fs::read(&manifest).unwrap();
    bytes.push(b' ');
    fs::write(manifest, bytes).unwrap();
    assert_eq!(publisher(&catalog().await), Value::Null);
    assert_eq!(reads(), 8);
}

/// What Marketplace gets before Get, on an unchanged Ubuntu 24.04 and after the step
/// of the install guide.
#[cfg(unix)]
#[tokio::test]
async fn marketplace_gets_the_ubuntu_warning_on_the_row_of_a_model() {
    use crate::api::capsule_inventory::tests::{
        model_catalog_fixture, write_model_catalog_fixture,
    };
    let dir = tempfile::tempdir().unwrap();
    let model = model_catalog_fixture();
    write_model_catalog_fixture(dir.path(), &model);
    let app = gateway_router(test_state(dir.path()));
    let token = issue_home_launch_token(dir.path(), MARKETPLACE_CAPSULE_ID).unwrap();

    let system = tempfile::tempdir().unwrap();
    let write = |path: &str, text: &str| {
        let file = system.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    write(
        "proc/sys/kernel/apparmor_restrict_unprivileged_userns",
        "1\n",
    );
    let host = (system.path().to_str().unwrap().to_string(), false);
    for (label, expected) in [
        (
            "unconfined\n",
            serde_json::json!("unprivileged_user_namespaces"),
        ),
        ("elastos (unconfined)\n", Value::Null),
    ] {
        write("proc/self/attr/current", label);
        let (status, catalog) = super::super::gateway_capsule_catalog::TEST_MODEL_HOST
            .scope(
                host.clone(),
                super::home_system::home_test_get_json(
                    &app,
                    "/api/capsules/catalog",
                    &token,
                    "null",
                ),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{catalog}");
        let row = catalog["capsules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["cid"] == model["entries"][0]["cid"])
            .unwrap();
        assert_eq!(row["state"], "unprepared", "{row}");
        assert_eq!(row["model_start_blocked_by"], expected, "{label:?}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_marketplace_uses_canonical_catalog_and_alias_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));

    let denied = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/capsules/catalog")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);

    let token = issue_home_launch_token(dir.path(), MARKETPLACE_CAPSULE_ID).unwrap();
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/capsules/catalog")
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["schema"], "elastos.capsules.catalog/v1");
    assert!(
        payload["capsules"]
            .as_array()
            .unwrap()
            .iter()
            .all(|capsule| capsule["name"] != "bus-v1-conformance"
                && capsule["name"] != "marketplace")
    );

    let marketplace_scoped_response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/marketplace/catalog")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(marketplace_scoped_response.status(), StatusCode::NOT_FOUND);
}
#[cfg(unix)]
#[tokio::test]
async fn model_consumers_can_read_catalog_with_current_scoped_authority() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    for consumer in ["home-agent", "assistant"] {
        let token = app_token_for_authority(dir.path(), consumer, &authority);
        let request = test_browser_request("localhost:61180", "null")
            .header("x-elastos-home-token", token.as_str())
            .body(Body::empty())
            .unwrap();
        let context = super::super::gateway_home_token::require_home_launch_token_context(
            dir.path(),
            request.headers(),
            consumer,
        )
        .unwrap();
        let expired =
            super::super::gateway_home_token::issue_expired_home_launch_token_with_context(
                dir.path(),
                consumer,
                &context,
            )
            .unwrap();
        let unrelated = app_token_for_authority(dir.path(), "documents", &authority);
        for route in ["/api/capsules/catalog", "/api/capsules/interfaces"] {
            for (candidate, origin, expected) in [
                (Some(token.as_str()), "null", StatusCode::OK),
                (
                    Some(token.as_str()),
                    "https://unrelated.example",
                    StatusCode::FORBIDDEN,
                ),
                (Some(expired.as_str()), "null", StatusCode::FORBIDDEN),
                (Some(unrelated.as_str()), "null", StatusCode::FORBIDDEN),
                (None, "null", StatusCode::FORBIDDEN),
            ] {
                let mut request = test_browser_request("localhost:61180", origin).uri(route);
                if let Some(token) = candidate {
                    request = request.header("x-elastos-home-token", token);
                }
                let response = app
                    .clone()
                    .oneshot(request.body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                assert_eq!(response.status(), expected, "{consumer} {route} {origin}");
            }
        }
    }
}

/// Plan B T4.7: Marketplace routes a buy to the item's pool. Buy is allowed
/// for an item of any pool this Home can reach, and refused before payment
/// only when the pool cannot be resolved.
mod plan_b_custody_route {
    use super::*;
    use elastos_protected_content_contracts::test_fixtures::{
        key_envelope_for, pool_bundle, pool_descriptor_with, pool_did, runtime_issuer,
    };
    use elastos_protected_content_contracts::{
        Digest32, EncryptedContentIdentityV1, KeyEnvelopeIdentityV1, PoolAddressV2,
        PoolMemberRouteV2, ServePolicyV1, SignedPoolDescriptorAnyV1,
        PQ_HYBRID_WRAP_PUBLIC_KEY_BYTES,
    };
    use x_wing::kem::Decapsulator as _;
    use x_wing::KeyExport as _;

    const NOW: u64 = 2_000_000_000;

    const LISTING_SOURCE: &str = concat!(
        include_str!("../gateway_marketplace_listing.rs"),
        include_str!("../gateway_marketplace_listing_card.rs"),
    );
    const BUY_SOURCE: &str = include_str!("../gateway_marketplace_buy.rs");
    const RUNTIME_SOURCE: &str = concat!(
        include_str!("../../protected_content_runtime.rs"),
        include_str!("../../protected_content_runtime/custody.rs"),
        include_str!("../../protected_content_runtime/creator.rs"),
        include_str!("../../protected_content_runtime/library_publish.rs"),
        include_str!("../../protected_content_runtime/listing.rs"),
        include_str!("../../protected_content_runtime/viewer.rs"),
        include_str!("../../protected_content_runtime/viewer_wallet.rs"),
    );

    fn xwing(seed: u8) -> [u8; PQ_HYBRID_WRAP_PUBLIC_KEY_BYTES] {
        let secret = x_wing::DecapsulationKey::from([seed; x_wing::DECAPSULATION_KEY_SIZE]);
        secret.encapsulation_key().to_bytes().into()
    }

    /// A fixture pool's descriptor (v3, WCI-operated: #388 A2), and the key
    /// envelope of an item its epoch keeps.
    fn pool_item() -> (SignedPoolDescriptorAnyV1, KeyEnvelopeIdentityV1) {
        let bundle = pool_bundle(xwing, NOW);
        let descriptor = pool_descriptor_with(
            &bundle,
            1,
            ServePolicyV1::DEFAULT,
            None,
            runtime_issuer(0x43),
            NOW,
        )
        .into();
        let key_envelope = key_envelope_for(
            &bundle,
            &EncryptedContentIdentityV1::new(Digest32::new([0x2b; 32]), 4096).unwrap(),
        );
        (descriptor, key_envelope)
    }

    /// A Home with no custody pool of its own and no known pool.
    fn empty_home() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = crate::protected_content_config::tests::safe_ancestor_tempdir();
        let data_dir = dir.path().join("home");
        crate::protected_content_config::tests::owner_only_dir(&data_dir);
        (dir, data_dir)
    }

    async fn add_known_pool(data_dir: &std::path::Path, descriptor: &SignedPoolDescriptorAnyV1) {
        let address = crate::custody_pool_descriptor::encode_pool_address(
            &PoolAddressV2::new(
                pool_did(),
                PoolMemberRouteV2::new("did:key:z6MkPoolNode01".to_string()).unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
        let write = crate::custody_consent::lock_custody_writes().await;
        crate::custody_pool_resolver::keep_known_pool_for_test(
            &write, data_dir, &address, descriptor, NOW,
        )
        .unwrap();
    }

    /// What the listing and the buy guard read for `key_envelope` on this
    /// Home, through the one cached route check. The registry has no
    /// provider at all, so nothing here can reach Carrier.
    fn custody_of(
        data_dir: &std::path::Path,
        key_envelope: &KeyEnvelopeIdentityV1,
    ) -> MarketItemCustody {
        market_item_custody_from_route(
            crate::protected_content_runtime::runtime_custody_pool_route_for_key_envelope(
                data_dir,
                &std::sync::Arc::new(ProviderRegistry::new()),
                key_envelope,
                NOW,
            ),
        )
    }

    fn refusal_code(error: &anyhow::Error) -> Option<&'static str> {
        error
            .downcast_ref::<RuntimeMarketBuyRefusal>()
            .map(RuntimeMarketBuyRefusal::code)
    }

    /// The text of `fn <name>(` up to its closing brace at column 0.
    fn fn_body<'a>(source: &'a str, name: &str) -> &'a str {
        let start = source
            .find(&format!("fn {name}("))
            .unwrap_or_else(|| panic!("fn {name} is missing"));
        let end = source[start..]
            .find("\n}\n")
            .unwrap_or_else(|| panic!("fn {name} has no end"));
        &source[start..start + end]
    }

    #[tokio::test]
    async fn buy_guard_allows_item_of_a_known_pool() {
        let (_dir, data_dir) = empty_home();
        let (descriptor, key_envelope) = pool_item();
        // Before the pool is added: unresolved, refused as `custody_elsewhere`.
        assert_eq!(
            custody_of(&data_dir, &key_envelope),
            MarketItemCustody::Unresolved
        );

        add_known_pool(&data_dir, &descriptor).await;
        let custody = custody_of(&data_dir, &key_envelope);
        assert_eq!(custody, MarketItemCustody::Pool);
        runtime_market_buy_custody_verdict(custody).expect("a known pool's item can be bought");
        // An item this Home would not hold at all keeps buying as before.
        runtime_market_buy_custody_verdict(MarketItemCustody::NotHeldHere)
            .expect("a foreign asset can be bought");
    }

    #[test]
    fn buy_guard_refuses_unresolved_before_wallet() {
        let refused = runtime_market_buy_custody_verdict(MarketItemCustody::Unresolved)
            .expect_err("an unresolved pool is refused");
        // The wire code stays; only its words change.
        assert_eq!(refusal_code(&refused), Some("custody_elsewhere"));
        // Custody that cannot be compared now is `unavailable`: the same Buy
        // tries again, and it is not `custody_elsewhere`.
        let unknown = runtime_market_buy_custody_verdict(MarketItemCustody::Unknown)
            .expect_err("unknown custody fails closed");
        assert_eq!(refusal_code(&unknown), None);
        assert_eq!(
            crate::protected_content_runtime::RUNTIME_CUSTODY_ELSEWHERE_MESSAGE,
            "This item's hosting pool cannot be reached from this Home yet. Add the hosting pool in Custody."
        );
        // The guard runs before the purchase is driven, which is where the
        // Wallet is first asked (the end-to-end case is
        // `library::foreign_pool_market_buy_is_refused_before_payment`).
        let buy = fn_body(BUY_SOURCE, "runtime_custody_buy_offer_via_gateway")
            .split_whitespace()
            .collect::<String>()
            .replace(",)", ")");
        let guard = buy
            .find("runtime_market_buy_custody_guard(state,&item,&asset_uri).await?")
            .expect("buy_offer runs the custody guard");
        let drive = buy
            .find("drive_runtime_market_purchase(")
            .expect("buy_offer drives the purchase");
        assert!(buy[drive..].starts_with(
            "drive_runtime_market_purchase(state,authority,registry,purchase,buyer_account,resuming)"
        ));
        assert!(
            guard < drive,
            "the custody guard must run before any Wallet request"
        );
    }

    #[test]
    fn listing_states_custody_route() {
        assert_eq!(market_custody_route(&MarketItemCustody::Pool), Some("pool"));
        assert_eq!(
            market_custody_route(&MarketItemCustody::Unresolved),
            Some("unresolved")
        );
        // Stated only when proven.
        assert_eq!(market_custody_route(&MarketItemCustody::NotHeldHere), None);
        assert_eq!(market_custody_route(&MarketItemCustody::Unknown), None);

        let listing = fn_body(LISTING_SOURCE, "build_market_listing_object");
        assert!(
            listing.contains(r#"object["custody_route"]"#),
            "the listing states custody_route"
        );
        assert!(
            !LISTING_SOURCE.contains(r#"object["custody_elsewhere"]"#),
            "custody_route replaces the custody_elsewhere flag"
        );
    }

    #[tokio::test]
    async fn listing_resolves_from_cached_sources_only() {
        let (_dir, data_dir) = empty_home();
        let (descriptor, key_envelope) = pool_item();
        add_known_pool(&data_dir, &descriptor).await;
        // The kept descriptor alone resolves the item: no member is asked.
        assert_eq!(
            custody_of(&data_dir, &key_envelope),
            MarketItemCustody::Pool
        );

        // The listing reads the sync, cached route check, never the async
        // resolver (which may `describe` or refresh over Carrier).
        let custody = fn_body(LISTING_SOURCE, "verified_market_item_custody");
        assert!(custody.contains("runtime_custody_pool_route_for_shared_dataset("));
        assert!(!custody.contains(".await"));
        for name in [
            "runtime_custody_pool_route_for_shared_dataset",
            "runtime_custody_pool_route_for_key_envelope",
            "runtime_custody_pool_for_key_envelope_cached",
        ] {
            // Sync: it cannot wait on Carrier.
            assert!(
                RUNTIME_SOURCE.contains(&format!("pub(crate) fn {name}(")),
                "{name}"
            );
            let body = fn_body(RUNTIME_SOURCE, name);
            for forbidden in [
                ".await",
                "home_pool_resolver",
                "refresh_known_pools",
                "runtime_custody_pool_for_key_envelope(",
            ] {
                assert!(!body.contains(forbidden), "{name} must not use {forbidden}");
            }
        }
        assert!(fn_body(
            RUNTIME_SOURCE,
            "runtime_custody_pool_route_for_key_envelope"
        )
        .contains("runtime_custody_pool_for_key_envelope_cached("));
    }
}

/// Home's service `catalog`: a look at the coins that failed is told as one, so
/// an app keeps the coins it knows and a price stays readable.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn the_catalog_service_says_when_the_coins_of_prices_could_not_be_read() {
    use super::gateway_catalog_service::{answer, Why};
    use super::listing_object::{ListingChainFixture, ListingEnv};
    let env = ListingEnv::new(ListingChainFixture::default(), Default::default()).await;
    let who = &env.authority;
    let person = HomeLaunchTokenContext::for_test(
        who.principal_id.clone(),
        who.session_id.clone(),
        Some(who.proof_binding_id.clone()),
        who.grant_id.clone(),
        crate::auth::PrincipalKind::Human,
    );
    let prices = || answer(&env.state, &person, "prices", json!({}), None);
    let told = prices().await.unwrap();
    assert_eq!(told["coins"][0]["symbol"], "USDC");
    assert_eq!(told["coins"][0]["decimals"], 6);
    env.chain.lock().unwrap().mint_source_unavailable = true;
    assert_eq!(prices().await.unwrap_err().kind, Why::Unavailable);
    env.chain.lock().unwrap().mint_source_unavailable = false;
    assert_eq!(prices().await.unwrap(), told);
}

/// Home's service `catalog`: the owner's yes to the addresses that Home named,
/// with a passkey step that is good for that one launch and those hosts.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_catalog_service_allows_addresses_only_with_the_owners_own_passkey(
) -> anyhow::Result<()> {
    use super::gateway_catalog_service::{answer, launch, question, Proof, Why};
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let state = test_state(home);
    let owner = passkey_authority(home);
    let role = crate::auth::RuntimePrincipalRole::Guest;
    let guest = passkey_authority_with_name_role(home, Some("Guest"), role);
    let context = |who: &TestPasskeyAuthority| {
        HomeLaunchTokenContext::for_test(
            who.principal_id.clone(),
            who.session_id.clone(),
            Some(who.proof_binding_id.clone()),
            who.grant_id.clone(),
            crate::auth::PrincipalKind::Human,
        )
    };
    let (owner, guest) = (context(&owner), context(&guest));
    MARKET_DIRECTORY.store_policy(home, "owner", 1)?;
    let ask = "allow-access";
    let told = question(&state, &owner, ask, json!({})).await.unwrap();
    let (operation, intent) = told.passkey.unwrap();
    assert_eq!(
        (operation, &intent["hosts"]),
        ("web-access.allow", &json!(told.says))
    );
    let allowed = || crate::carrier_www::allows_host(home, &told.says[0]);

    let none = answer(&state, &owner, ask, json!({}), None).await;
    assert_eq!(none.unwrap_err().kind, Why::Denied);
    let of_guest = question(&state, &guest, ask, json!({})).await;
    assert_eq!(of_guest.unwrap_err().kind, Why::Denied);

    // The same for the default hosting pool.
    let pool = question(&state, &guest, "connect-pool", json!({})).await;
    assert_eq!(pool.unwrap_err().kind, Why::Denied);
    let pool = question(&state, &owner, "connect-pool", json!({})).await;
    assert_eq!(
        pool.unwrap().passkey.unwrap(),
        (
            "protected_content.default_pool.connect",
            json!({"schema": "elastos.protected-content.default-pool.connect/v1"})
        )
    );
    let none = answer(&state, &owner, "connect-pool", json!({}), None).await;
    assert_eq!(none.unwrap_err().kind, Why::Denied);

    let mine = launch(&state, &owner).unwrap();
    let step = |request: &serde_json::Value| {
        step_up_token_for_app_context(home, MARKETPLACE_CAPSULE_ID, &mine, operation, request)
    };
    let (good, other) = (step(&intent), step(&json!({"hosts": ["example.com"]})));
    let elsewhere = launch(&state, &owner).unwrap();
    for (launch, step_up_token) in [(&elsewhere, &good), (&mine, &other)] {
        let proof = Proof {
            launch,
            step_up_token,
        };
        let refused = answer(&state, &owner, ask, json!({}), Some(&proof)).await;
        assert_eq!(refused.unwrap_err().kind, Why::Denied);
        assert!(!allowed());
    }
    let proof = Proof {
        launch: &mine,
        step_up_token: &good,
    };
    answer(&state, &owner, ask, json!({}), Some(&proof))
        .await
        .unwrap();
    assert!(allowed());
    let after = answer(&state, &owner, "access", json!({}), None)
        .await
        .unwrap();
    assert!(!after["needs"].to_string().contains(&told.says[0]));
    Ok(())
}
