use super::*;
use elastos_protected_content_contracts::PQ_HYBRID_WRAP_PUBLIC_KEY_BYTES;
use x_wing::kem::Decapsulator as _;
use x_wing::KeyExport as _;

fn xwing(seed: u8) -> [u8; PQ_HYBRID_WRAP_PUBLIC_KEY_BYTES] {
    let secret = x_wing::DecapsulationKey::from([seed; x_wing::DECAPSULATION_KEY_SIZE]);
    secret.encapsulation_key().to_bytes().into()
}

#[cfg(unix)]
mod component_bridge {
    use super::*;
    use crate::resource_bridge::{
        handle_component_resource_request, handle_v2_component_resource_request, BridgeContext,
    };
    use elastos_common::{AskAction, AuthorityBound};
    use elastos_protected_content_contracts::test_fixtures::{key_envelope_for, pool_bundle};
    use elastos_protected_content_contracts::{
        CanonicalContract, Digest32, EncryptedContentIdentityV1, RightsPolicyIdentityV1,
    };
    use elastos_protected_content_provider_contracts::{
        ChunkedPayloadObjectIdentityV1, PROTECTION,
    };
    use elastos_protected_content_runtime::RuntimeContentIdentityV1;
    use elastos_runtime::capability::{
        pending::PendingRequestStore, Action, CapabilityManager, CapabilityStore, ResourceId,
        TokenConstraints,
    };
    use elastos_runtime::primitives::{audit::AuditLog, metrics::MetricsManager};
    use elastos_runtime::provider::{Provider, ProviderError, ProviderRegistry, ResourceRequest};
    const CATALOG_LIST: &str = "elastos://catalog/list";
    const MARKET_BUY: &str = "elastos://marketplace/buy";

    fn bridge(dir: &std::path::Path, principal: &str) -> BridgeContext {
        let audit = Arc::new(AuditLog::new());
        BridgeContext {
            provider_registry: Arc::new(ProviderRegistry::new()),
            capability_manager: Arc::new(CapabilityManager::new(
                Arc::new(CapabilityStore::new()),
                audit.clone(),
                Arc::new(MetricsManager::new()),
            )),
            pending_store: Arc::new(PendingRequestStore::new(audit)),
            capsule_id: "marketplace".into(),
            session_id: "marketplace-session".into(),
            principal_id: Some(principal.into()),
            manifest_capabilities: vec![
                AuthorityBound {
                    resource: "elastos://catalog/*".into(),
                    actions: Some(vec![AskAction::Read]),
                },
                AuthorityBound {
                    resource: "elastos://marketplace/*".into(),
                    actions: Some(vec![AskAction::Read, AskAction::Write]),
                },
            ],
            data_dir: Some(dir.into()),
            launch: None,
            model_token_ceiling: None,
            model_budget: None,
            stop: None,
            host_state: None,
            plan_book: None,
        }
    }

    async fn invoke(
        ctx: &BridgeContext,
        uri: &str,
        op: &str,
        body: Value,
        action: Action,
    ) -> Value {
        let token = ctx.capability_manager.grant(
            &ctx.capsule_id,
            ResourceId::new(uri),
            action,
            TokenConstraints::default(),
            None,
        );
        let line = json!({"id": 1, "request": {
            "type": "resource_invoke", "uri": uri, "operation": op,
            "token": token.to_base64().unwrap(), "body": body,
        }});
        handle_v2_component_resource_request(&line.to_string(), ctx.clone())
            .await
            .unwrap()["response"]
            .take()
    }

    const FIXTURE_KID: &str = "0xabababababababababababababababab";
    const FIXTURE_LEDGER: &str = "0x00000000000000000000000000000000000000cc";
    const FIXTURE_OPERATIVE: &str = "0x00000000000000000000000000000000000000aa";
    const FIXTURE_FOLDER: &str = "QmcKGaG3CsCw93bc5JgDehrQTM7h1LMF1BQQiLXCvPvfz2";

    fn unresolved_key_envelope_bytes() -> Vec<u8> {
        let bundle = pool_bundle(xwing, 2_000_000_000);
        let key_envelope = key_envelope_for(
            &bundle,
            &EncryptedContentIdentityV1::new(Digest32::new([0x2b; 32]), 4096).unwrap(),
        );
        key_envelope.canonical_bytes().unwrap()
    }

    fn content_identity_base64() -> String {
        let encrypted = EncryptedContentIdentityV1::new(Digest32::new([0x2b; 32]), 164).unwrap();
        let object =
            ChunkedPayloadObjectIdentityV1::new(encrypted, "application/octet-stream", 100, 64)
                .unwrap();
        let identity = RuntimeContentIdentityV1::Object(object);
        base64::engine::general_purpose::STANDARD.encode(identity.canonical_bytes().unwrap())
    }

    fn shared_metadata_bytes() -> Vec<u8> {
        let envelope = unresolved_key_envelope_bytes();
        let envelope_b64 = base64::engine::general_purpose::STANDARD.encode(&envelope);
        let rights = RightsPolicyIdentityV1::new(Digest32::new([0x11; 32]), 32).unwrap();
        let rights_b64 =
            base64::engine::general_purpose::STANDARD.encode(rights.canonical_bytes().unwrap());
        let content_b64 = content_identity_base64();
        let protection = json!({
            "protectionType": PROTECTION.writer().scheme,
            "threshold": 1,
            "node_count": 1,
            "rights_policy_identity_base64": rights_b64,
            "key_envelope_identity_base64": envelope_b64,
            "content_key_commitment_base64": "Y29tbWl0bWVudA==",
            "content_identity_base64": content_b64,
        });
        serde_json::to_vec(&json!({
            "name": "Fixture item",
            "kid": FIXTURE_KID,
            "media": {
                "uri": "ipfs://fixture-content",
                "mimeType": "application/octet-stream",
            },
            "properties": {
                "publisher": "0x00000000000000000000000000000000000000bb",
                "chainId": 8453,
            },
            "asset": { "protections": [protection] },
        }))
        .unwrap()
    }

    struct FolderContent {
        metadata: Vec<u8>,
    }

    #[async_trait::async_trait]
    impl Provider for FolderContent {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<elastos_runtime::provider::ResourceResponse, ProviderError> {
            Err(ProviderError::Provider(
                "fixture does not implement ResourceRequest".into(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["content"]
        }

        fn name(&self) -> &'static str {
            "folder-content"
        }

        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            let path = request.get("path").and_then(Value::as_str).unwrap_or("");
            if request.get("op").and_then(Value::as_str) == Some("fetch") && path == "metadata.json"
            {
                return Ok(json!({
                    "status": "ok",
                    "data": {
                        "data": base64::engine::general_purpose::STANDARD.encode(&self.metadata),
                    },
                }));
            }
            Ok(json!({
                "status": "error",
                "code": "not_found",
                "message": "not_found",
            }))
        }
    }

    struct KidBinding;

    #[async_trait::async_trait]
    impl Provider for KidBinding {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<elastos_runtime::provider::ResourceResponse, ProviderError> {
            Err(ProviderError::Provider(
                "fixture does not implement ResourceRequest".into(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["chain"]
        }

        fn name(&self) -> &'static str {
            "kid-binding"
        }

        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            let network = request
                .get("network")
                .and_then(Value::as_str)
                .unwrap_or("base-mainnet");
            match request.get("op").and_then(Value::as_str) {
                Some("describe_protected_content_creator_mint_source") => Ok(mint_source_answer()),
                Some("resolve_protected_content_item") => Ok(json!({
                    "status": "ok",
                    "data": {
                        "schema": "elastos.chain.protected-content-item/v1",
                        "network": network,
                        "chain_id": 8453,
                        "ledger": request.get("ledger").cloned().unwrap_or(json!(FIXTURE_LEDGER)),
                        "token_id": request.get("token_id").cloned().unwrap_or(json!("0x1")),
                        "operative": FIXTURE_OPERATIVE,
                        "token_uri": format!("ipfs://{FIXTURE_FOLDER}/metadata.json"),
                        "finalized_block_number": 1,
                    }
                })),
                Some("resolve_protected_content_kid_binding") => Ok(json!({
                    "status": "ok",
                    "data": {
                        "schema": "elastos.chain.protected-content-kid-binding/v1",
                        "network": network,
                        "chain_id": 8453,
                        "content_access_id": FIXTURE_KID,
                        "ledger": FIXTURE_LEDGER,
                        "token_id": "0x1",
                        "finalized_block_number": 1,
                    },
                })),
                _ => Ok(json!({
                    "status": "error",
                    "code": "unsupported",
                    "message": "unsupported",
                })),
            }
        }
    }

    fn buy_item() -> Value {
        json!({
            "chain_namespace": "eip155:8453",
            "network": "base-mainnet",
            "ledger": FIXTURE_LEDGER,
            "token_id": "0x1",
        })
    }

    fn mint_fixture_entry(value: &Value) -> Option<&Value> {
        if value.get("pay_token").is_some() && value.get("abi").is_some() {
            return Some(value);
        }
        match value {
            Value::Object(map) => map.values().find_map(mint_fixture_entry),
            Value::Array(items) => items.iter().find_map(mint_fixture_entry),
            _ => None,
        }
    }

    fn mint_source_answer() -> Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/chain-base-restart.json");
        let fixture: Value =
            serde_json::from_str(&std::fs::read_to_string(path).expect("mint fixture")).unwrap();
        let mint = mint_fixture_entry(&fixture).expect("mint fixture abi");
        json!({
            "status": "ok",
            "data": {
                "schema": "elastos.chain.protected-content-creator-mint-source/v1",
                "network": "base-mainnet",
                "chain_namespace": "eip155:8453",
                "pay_tokens": [{
                    "symbol": "native",
                    "address": mint["pay_token"],
                    "decimals": 18,
                }],
                "abi": mint["abi"],
                "function": "mint(string,uint16,bytes,bytes)"
            }
        })
    }

    #[tokio::test]
    async fn component_bridge_serves_catalog_and_refuses_unresolved_buy_custody() {
        let dir = crate::protected_content_config::tests::safe_ancestor_tempdir();
        let data_dir = dir.path().join("home");
        crate::protected_content_config::tests::owner_only_dir(&data_dir);
        let mut state = test_state(&data_dir);
        std::fs::write(data_dir.join("config.toml"), "protected_content = true\n").unwrap();
        crate::api::capsule_inventory::tests::write_model_catalog_fixture(
            &data_dir,
            &crate::api::capsule_inventory::tests::model_catalog_fixture(),
        );
        let authority = passkey_authority(&data_dir);
        let token = app_token_for_authority(&data_dir, MARKETPLACE_CAPSULE_ID, &authority);
        let mut ctx = bridge(&data_dir, &authority.principal_id);
        ctx.provider_registry
            .register_sub_provider(
                "content",
                Arc::new(FolderContent {
                    metadata: shared_metadata_bytes(),
                }),
            )
            .await
            .expect("content fixture");
        ctx.provider_registry
            .register_sub_provider("chain", Arc::new(KidBinding))
            .await
            .expect("chain fixture");
        state.provider_registry = Some(ctx.provider_registry.clone());
        let app = gateway_router(state);

        let home_catalog = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .uri("/api/capsules/catalog")
                    .header("x-elastos-home-token", token.as_str())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(home_catalog.status(), StatusCode::OK);
        let expected_catalog: Value = serde_json::from_slice(
            &axum::body::to_bytes(home_catalog.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(
            expected_catalog["capsules"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["name"] == "model-fixture" && row.get("model_runtime").is_some()),
            "seeded model row with runtime projection must appear in Home catalog: {expected_catalog}"
        );

        let catalog = invoke(&ctx, CATALOG_LIST, "list", json!({}), Action::Read).await;
        assert_eq!(catalog["type"], "resource_result", "{catalog}");
        assert_eq!(catalog["result"]["data"], expected_catalog);

        let home_interfaces = app
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .uri("/api/capsules/interfaces")
                    .header("x-elastos-home-token", token.as_str())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(home_interfaces.status(), StatusCode::OK);
        let expected_interfaces: Value = serde_json::from_slice(
            &axum::body::to_bytes(home_interfaces.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        let interfaces = invoke(
            &ctx,
            "elastos://catalog/interfaces",
            "interfaces",
            json!({}),
            Action::Read,
        )
        .await;
        assert_eq!(interfaces["type"], "resource_result", "{interfaces}");
        assert_eq!(interfaces["result"]["data"], expected_interfaces);

        let audit = invoke(
            &ctx,
            "elastos://catalog/contract_audit",
            "contract_audit",
            json!({}),
            Action::Read,
        )
        .await;
        assert_eq!(audit["code"], "invalid_resource_invoke", "{audit}");
        assert!(
            audit.get("use_spent").is_none(),
            "pre-spend refusal must not mark a grant spent: {audit}"
        );
        let content_use = invoke(
            &ctx,
            "elastos://marketplace/content_use",
            "content_use",
            json!({}),
            Action::Write,
        )
        .await;
        assert_eq!(
            content_use["code"], "invalid_resource_invoke",
            "{content_use}"
        );

        let buy = invoke(
            &ctx,
            MARKET_BUY,
            "buy",
            json!({
                "asset_uri": format!("elastos://{FIXTURE_FOLDER}"),
                "item": buy_item(),
                "key_envelope": [1, 2, 3],
            }),
            Action::Write,
        )
        .await;
        assert_eq!(buy["code"], "custody_elsewhere", "{buy}");
        assert_eq!(
            buy["use_spent"], true,
            "a failed post-spend JSON invoke must stamp use_spent: {buy}"
        );
        assert!(
            buy["message"]
                .as_str()
                .unwrap_or_default()
                .contains("Add the pool in Custody."),
            "{buy}"
        );

        let use_grant_probe = invoke(
            &ctx,
            MARKET_BUY,
            "buy",
            json!({ "use_grant": true }),
            Action::Write,
        )
        .await;
        assert_eq!(
            use_grant_probe["type"], "error",
            "use_grant shortcut is read-only and must not bypass marketplace/buy: {use_grant_probe}"
        );
        assert_eq!(use_grant_probe["use_spent"], true, "{use_grant_probe}");

        let guest_only = invoke(
            &ctx,
            MARKET_BUY,
            "buy",
            json!({"key_envelope": unresolved_key_envelope_bytes()}),
            Action::Write,
        )
        .await;
        assert_ne!(
            guest_only["code"], "custody_elsewhere",
            "guest key_envelope bytes are not custody: {guest_only}"
        );

        // Sending operative on buy violates RuntimeMarketBuyItemClaim's schema.
        let mut with_operative = buy_item();
        with_operative["operative"] = json!(FIXTURE_OPERATIVE);
        let rejected_operative = invoke(
            &ctx,
            MARKET_BUY,
            "buy",
            json!({
                "asset_uri": format!("elastos://{FIXTURE_FOLDER}"),
                "item": with_operative,
            }),
            Action::Write,
        )
        .await;
        assert_eq!(
            rejected_operative["code"], "unavailable",
            "unexpected operative field fails closed: {rejected_operative}"
        );

        // Manifest ceiling still binds catalog reads.
        ctx.manifest_capabilities
            .retain(|bound| bound.resource != "elastos://catalog/*");
        let denied = invoke(&ctx, CATALOG_LIST, "list", json!({}), Action::Read).await;
        assert_eq!(denied["code"], "manifest_capability_denied");
    }

    #[tokio::test]
    async fn component_bridge_buy_refuses_a_folder_the_chain_does_not_name() {
        let dir = crate::protected_content_config::tests::safe_ancestor_tempdir();
        let data_dir = dir.path().join("home");
        crate::protected_content_config::tests::owner_only_dir(&data_dir);
        std::fs::write(data_dir.join("config.toml"), "protected_content = true\n").unwrap();
        let ctx = bridge(&data_dir, "person:marketplace-buyer");
        ctx.provider_registry
            .register_sub_provider(
                "content",
                Arc::new(FolderContent {
                    metadata: shared_metadata_bytes(),
                }),
            )
            .await
            .expect("content fixture");
        ctx.provider_registry
            .register_sub_provider("chain", Arc::new(KidBinding))
            .await
            .expect("chain fixture");

        let substituted = invoke(
            &ctx,
            MARKET_BUY,
            "buy",
            json!({
                "asset_uri": "elastos://QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG",
                "item": buy_item(),
            }),
            Action::Write,
        )
        .await;
        assert_eq!(substituted["code"], "asset_mismatch", "{substituted}");
        // The guest hears this sentence with `Invalid`: it names the remedy.
        assert_eq!(
            substituted["message"],
            "This item does not match its listing. Refresh the listing and try again.",
            "{substituted}"
        );
        assert_ne!(
            substituted["code"], "custody_elsewhere",
            "a substituted folder is not a custody verdict: {substituted}"
        );

        for asset_uri in [
            "",
            "elastos://",
            "ELASTOS://QmcKGaG3CsCw93bc5JgDehrQTM7h1LMF1BQQiLXCvPvfz2",
            "elastos://QmcKGaG3CsCw93bc5JgDehrQTM7h1LMF1BQQiLXCvPvfz2?x=1",
            "elastos://QmcKGaG3CsCw93bc5JgDehrQTM7h1LMF1BQQiLXCvPvfz2#meta",
            "elastos://../QmcKGaG3CsCw93bc5JgDehrQTM7h1LMF1BQQiLXCvPvfz2",
            "elastos://.",
            "elastos://..",
        ] {
            let refused = invoke(
                &ctx,
                MARKET_BUY,
                "buy",
                json!({ "asset_uri": asset_uri, "item": buy_item() }),
                Action::Write,
            )
            .await;
            assert_eq!(refused["code"], "asset_mismatch", "{asset_uri}: {refused}");
        }

        // An invalid chain namespace or mismatched network matches Home's
        // `buy_offer` and refuses as `asset_mismatch`, not `unavailable`.
        for (field, bad_value) in [("chain_namespace", "not-a-chain"), ("network", "wrong-net")] {
            let mut bad_item = buy_item();
            bad_item[field] = json!(bad_value);
            let refused = invoke(
                &ctx,
                MARKET_BUY,
                "buy",
                json!({
                    "asset_uri": format!("elastos://{FIXTURE_FOLDER}"),
                    "item": bad_item,
                }),
                Action::Write,
            )
            .await;
            assert_eq!(
                refused["code"], "asset_mismatch",
                "{field}={bad_value}: {refused}"
            );
        }
    }

    #[tokio::test]
    async fn component_bridge_buy_refuses_when_protected_content_is_off() {
        let dir = crate::protected_content_config::tests::safe_ancestor_tempdir();
        let data_dir = dir.path().join("home");
        crate::protected_content_config::tests::owner_only_dir(&data_dir);
        let ctx = bridge(&data_dir, "person:marketplace-buyer");
        ctx.provider_registry
            .register_sub_provider(
                "content",
                Arc::new(FolderContent {
                    metadata: shared_metadata_bytes(),
                }),
            )
            .await
            .expect("content fixture");
        ctx.provider_registry
            .register_sub_provider("chain", Arc::new(KidBinding))
            .await
            .expect("chain fixture");
        let refused = invoke(
            &ctx,
            MARKET_BUY,
            "buy",
            json!({
                "asset_uri": format!("elastos://{FIXTURE_FOLDER}"),
                "item": buy_item(),
            }),
            Action::Write,
        )
        .await;
        assert_eq!(refused["code"], "unavailable", "{refused}");
        assert_eq!(
            refused["message"],
            "Protected content is turned off on this Home. Ask the Home operator to turn it on to buy protected items.",
            "{refused}"
        );
        assert_ne!(
            refused["code"], "custody_elsewhere",
            "content off is not a custody verdict: {refused}"
        );
    }

    #[tokio::test]
    async fn component_bridge_catalog_refuses_missing_principal_uri_and_remote() {
        let dir = crate::protected_content_config::tests::safe_ancestor_tempdir();
        let data_dir = dir.path().join("home");
        crate::protected_content_config::tests::owner_only_dir(&data_dir);
        crate::api::capsule_inventory::tests::write_model_catalog_fixture(
            &data_dir,
            &crate::api::capsule_inventory::tests::model_catalog_fixture(),
        );
        let ctx = bridge(&data_dir, "person:marketplace-buyer");
        let catalog = invoke(&ctx, CATALOG_LIST, "list", json!({}), Action::Read).await;
        let model = catalog["result"]["data"]["capsules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == "model-fixture")
            .unwrap_or_else(|| panic!("seeded model row missing: {catalog}"));
        assert!(
            model.get("model_runtime").is_some(),
            "catalog list must project model runtime: {model}"
        );

        let mut missing = bridge(&data_dir, "person:marketplace-buyer");
        missing.principal_id = None;
        let refused = invoke(&missing, CATALOG_LIST, "list", json!({}), Action::Read).await;
        assert_eq!(refused["code"], "principal_context_required", "{refused}");

        let mut blank = bridge(&data_dir, "person:marketplace-buyer");
        blank.principal_id = Some("   ".into());
        let refused = invoke(&blank, CATALOG_LIST, "list", json!({}), Action::Read).await;
        assert_eq!(refused["code"], "principal_context_required", "{refused}");

        let mut no_dir = bridge(&data_dir, "person:marketplace-buyer");
        no_dir.data_dir = None;
        let refused = invoke(&no_dir, CATALOG_LIST, "list", json!({}), Action::Read).await;
        assert_eq!(refused["code"], "principal_context_required", "{refused}");

        let mismatched = invoke(&ctx, CATALOG_LIST, "interfaces", json!({}), Action::Read).await;
        assert_eq!(
            mismatched["code"], "invalid_resource_invoke",
            "{mismatched}"
        );

        let token = ctx.capability_manager.grant(
            &ctx.capsule_id,
            ResourceId::new(CATALOG_LIST),
            Action::Read,
            TokenConstraints::new(0, false, None, Some(1)),
            None,
        );
        let bad = json!({"id": 1, "request": {
            "type": "resource_invoke", "uri": CATALOG_LIST, "operation": "contract_audit",
            "token": token.to_base64().unwrap(), "body": {},
        }});
        let refused = handle_v2_component_resource_request(&bad.to_string(), ctx.clone())
            .await
            .unwrap()["response"]
            .take();
        assert_eq!(refused["code"], "invalid_resource_invoke", "{refused}");
        let kept = json!({"id": 2, "request": {
            "type": "resource_invoke", "uri": CATALOG_LIST, "operation": "list",
            "token": token.to_base64().unwrap(), "body": {},
        }});
        let listed = handle_v2_component_resource_request(&kept.to_string(), ctx.clone())
            .await
            .unwrap()["response"]
            .take();
        assert_eq!(listed["type"], "resource_result", "{listed}");

        let remote = crate::resource_bridge::handle_remote_request_with_audit_dir(
            &json!({"id": 3, "request": {
                "type": "resource_invoke", "uri": CATALOG_LIST, "operation": "list",
                "token": "tok", "body": {},
            }})
            .to_string(),
            "http://127.0.0.1:9",
            "client-token",
            "marketplace",
            &ctx.manifest_capabilities,
            Some("person:marketplace-buyer"),
            Some(data_dir.as_path()),
        )
        .await
        .unwrap();
        assert_eq!(
            remote["response"]["code"], "principal_context_required",
            "{remote}"
        );

        // Unmapped catalog/marketplace names are not grantable via local or
        // remote request_capability even under wildcard manifest ceilings.
        for (resource, action) in [
            ("elastos://catalog/contract_audit", "read"),
            ("elastos://catalog/*", "read"),
            ("elastos://Catalog/list", "read"),
            ("elastos://catalog/list?x=1", "read"),
            ("elastos://marketplace/content_use", "write"),
            ("elastos://marketplace/listing", "read"),
            ("elastos://marketplace/channels", "read"),
            ("elastos://marketplace/buy", "read"),
            ("elastos://marketplace/*", "write"),
        ] {
            let line = json!({"id": 4, "request": {
                "type": "request_capability",
                "resource": resource,
                "action": action,
                "reason": "test",
            }})
            .to_string();
            let local_refused = handle_v2_component_resource_request(&line, ctx.clone())
                .await
                .unwrap()["response"]
                .take();
            assert_eq!(
                local_refused["code"], "invalid_resource_invoke",
                "local request_capability {resource} {action}: {local_refused}"
            );
            let mut remote_refused = crate::resource_bridge::handle_remote_request_with_audit_dir(
                &line,
                "http://127.0.0.1:9",
                "client-token",
                "marketplace",
                &ctx.manifest_capabilities,
                Some("person:marketplace-buyer"),
                Some(data_dir.as_path()),
            )
            .await
            .unwrap();
            let remote_refused = remote_refused["response"].take();
            assert_eq!(
                remote_refused["code"], "invalid_resource_invoke",
                "remote request_capability {resource} {action}: {remote_refused}"
            );
        }
        assert!(
            ctx.pending_store.list_pending().await.is_empty(),
            "unmapped capability requests must never enqueue pending grants"
        );
    }

    /// Catalog and marketplace capability requests need a Home launch
    /// principal on Bus v2, and the remote bridge refuses them because remote
    /// invoke always refuses. Deleting either guard lets a pending grant
    /// appear, or lets the remote path forward the ask.
    #[tokio::test]
    async fn component_bridge_catalog_capability_requires_home_principal() {
        const PRINCIPAL_MSG: &str = "Open this app from your Home to use catalog and marketplace.";
        let dir = crate::protected_content_config::tests::safe_ancestor_tempdir();
        let data_dir = dir.path().join("home");
        crate::protected_content_config::tests::owner_only_dir(&data_dir);
        let ctx = bridge(&data_dir, "person:marketplace-buyer");

        let cap_line = |resource: &str, action: &str| {
            json!({"id": 1, "request": {
                "type": "request_capability",
                "resource": resource,
                "action": action,
                "reason": "principal probe",
            }})
            .to_string()
        };

        for (resource, action) in [
            (CATALOG_LIST, "read"),
            ("elastos://catalog/interfaces", "read"),
            (MARKET_BUY, "write"),
        ] {
            let line = cap_line(resource, action);
            for (label, mutate) in [
                (
                    "missing principal",
                    (|ctx: &mut BridgeContext| ctx.principal_id = None) as fn(&mut BridgeContext),
                ),
                ("blank principal", |ctx: &mut BridgeContext| {
                    ctx.principal_id = Some("   ".into());
                }),
                ("missing data_dir", |ctx: &mut BridgeContext| {
                    ctx.data_dir = None;
                }),
            ] {
                let mut missing = ctx.clone();
                mutate(&mut missing);
                let refused = tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    handle_v2_component_resource_request(&line, missing.clone()),
                )
                .await
                .unwrap_or_else(|_| panic!("{label} {resource} must refuse before approval wait"))
                .unwrap()["response"]
                    .take();
                assert_eq!(
                    refused["code"], "principal_context_required",
                    "{label} {resource}: {refused}"
                );
                assert_eq!(
                    refused["message"], PRINCIPAL_MSG,
                    "{label} {resource}: {refused}"
                );
                assert!(
                    missing.pending_store.list_pending().await.is_empty(),
                    "{label} {resource} must not enqueue a pending grant"
                );
            }

            let mut remote_refused = crate::resource_bridge::handle_remote_request_with_audit_dir(
                &line,
                "http://127.0.0.1:9",
                "client-token",
                "marketplace",
                &ctx.manifest_capabilities,
                Some("person:marketplace-buyer"),
                Some(data_dir.as_path()),
            )
            .await
            .unwrap();
            let remote_refused = remote_refused["response"].take();
            assert_eq!(
                remote_refused["code"], "principal_context_required",
                "remote request_capability {resource}: {remote_refused}"
            );
            assert_eq!(
                remote_refused["message"], PRINCIPAL_MSG,
                "remote request_capability {resource}: {remote_refused}"
            );
        }
        assert!(
            ctx.pending_store.list_pending().await.is_empty(),
            "refused catalog capability requests must leave the pending store empty"
        );

        // A Bus v2 ask with a usable Home principal still reaches approval.
        let pending = ctx.pending_store.clone();
        let line = cap_line(CATALOG_LIST, "read");
        let wait_ctx = ctx.clone();
        let waiter =
            tokio::spawn(
                async move { handle_v2_component_resource_request(&line, wait_ctx).await },
            );
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if !pending.list_pending().await.is_empty() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("a principal-scoped catalog capability request still reaches pending");
        waiter.abort();
        let _ = waiter.await;
    }

    /// Bus v1 (and microVM / non-v2) bridge callers cannot request capabilities
    /// for or invoke catalog/marketplace operations even when authorized by
    /// manifest ceiling, principal, and a valid one-use token. Deleting either
    /// `!bus_v2` guard in `resource_bridge.rs` fails this test.
    #[tokio::test]
    async fn component_bridge_refuses_bus_v1_catalog_and_marketplace() {
        let dir = crate::protected_content_config::tests::safe_ancestor_tempdir();
        let data_dir = dir.path().join("home");
        crate::protected_content_config::tests::owner_only_dir(&data_dir);
        let ctx = bridge(&data_dir, "person:marketplace-buyer");

        for (uri, op, action_str, action) in [
            (CATALOG_LIST, "list", "read", Action::Read),
            (
                "elastos://catalog/interfaces",
                "interfaces",
                "read",
                Action::Read,
            ),
            (MARKET_BUY, "buy", "write", Action::Write),
        ] {
            let cap_line = json!({"id": 1, "request": {
                "type": "request_capability",
                "resource": uri,
                "action": action_str,
                "reason": "v1 probe",
            }})
            .to_string();
            let cap_resp = handle_component_resource_request(&cap_line, ctx.clone())
                .await
                .unwrap()["response"]
                .take();
            assert_eq!(cap_resp["code"], "unavailable", "v1 cap {uri}: {cap_resp}");
            assert_eq!(
                cap_resp["message"], "Catalog and marketplace require ElastOS Bus v2.",
                "v1 cap {uri}: {cap_resp}"
            );

            let token = ctx.capability_manager.grant(
                &ctx.capsule_id,
                ResourceId::new(uri),
                action,
                TokenConstraints::new(0, false, None, Some(1)),
                None,
            );
            let invoke_line = json!({"id": 2, "request": {
                "type": "resource_invoke",
                "uri": uri,
                "operation": op,
                "token": token.to_base64().unwrap(),
                "body": {},
            }})
            .to_string();
            let invoke_resp = handle_component_resource_request(&invoke_line, ctx.clone())
                .await
                .unwrap()["response"]
                .take();
            assert_eq!(
                invoke_resp["code"], "unavailable",
                "v1 invoke {uri}/{op}: {invoke_resp}"
            );
            assert_eq!(
                invoke_resp["message"], "Catalog and marketplace require ElastOS Bus v2.",
                "v1 invoke {uri}/{op}: {invoke_resp}"
            );
            assert!(
                invoke_resp.get("use_spent").is_none(),
                "pre-spend v1 refusal must not mark a grant spent: {invoke_resp}"
            );
            assert!(
                ctx.capability_manager
                    .can_still_validate_for_caller(&token, &ctx.capsule_id)
                    .await,
                "pre-spend v1 refusal must leave one-use token unspent"
            );
        }
        assert!(
            ctx.pending_store.list_pending().await.is_empty(),
            "v1 catalog/marketplace requests must never enqueue pending grants"
        );
    }

    /// Leading empty and `.` segments normalize to `catalog`/`marketplace` in
    /// `ResourceId::matches`, so the bridge must classify and refuse them
    /// before manifest matching, principal checks, and pending approval on
    /// Bus v2, Bus v1, and the remote bridge.
    #[tokio::test]
    async fn component_bridge_refuses_dot_and_empty_segment_catalog_capabilities() {
        let dir = crate::protected_content_config::tests::safe_ancestor_tempdir();
        let data_dir = dir.path().join("home");
        crate::protected_content_config::tests::owner_only_dir(&data_dir);
        let ctx = bridge(&data_dir, "person:marketplace-buyer");
        let mut no_principal = ctx.clone();
        no_principal.principal_id = None;

        for (resource, action) in [
            ("elastos:///catalog/list", "read"),
            ("elastos://./catalog/list", "read"),
            ("elastos://./catalog/*", "read"),
            ("elastos:////./catalog/interfaces", "read"),
            ("elastos:///marketplace/buy", "write"),
            ("elastos://./marketplace/buy", "write"),
            ("elastos://./marketplace/*", "write"),
        ] {
            let line = json!({"id": 7, "request": {
                "type": "request_capability",
                "resource": resource,
                "action": action,
                "reason": "normalization probe",
            }})
            .to_string();

            let v2_refused = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                handle_v2_component_resource_request(&line, ctx.clone()),
            )
            .await
            .unwrap_or_else(|_| panic!("v2 {resource} must refuse before approval wait"))
            .unwrap()["response"]
                .take();
            assert_eq!(
                v2_refused["code"], "invalid_resource_invoke",
                "v2 {resource} {action}: {v2_refused}"
            );

            let v2_no_principal = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                handle_v2_component_resource_request(&line, no_principal.clone()),
            )
            .await
            .unwrap_or_else(|_| panic!("v2 no-principal {resource} must refuse before wait"))
            .unwrap()["response"]
                .take();
            assert_eq!(
                v2_no_principal["code"], "invalid_resource_invoke",
                "v2 no-principal {resource} {action}: {v2_no_principal}"
            );

            let v1_refused = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                handle_component_resource_request(&line, ctx.clone()),
            )
            .await
            .unwrap_or_else(|_| panic!("v1 {resource} must refuse before approval wait"))
            .unwrap()["response"]
                .take();
            assert_eq!(
                v1_refused["code"], "invalid_resource_invoke",
                "v1 {resource} {action}: {v1_refused}"
            );

            let mut remote_refused = crate::resource_bridge::handle_remote_request_with_audit_dir(
                &line,
                "http://127.0.0.1:9",
                "client-token",
                "marketplace",
                &ctx.manifest_capabilities,
                Some("person:marketplace-buyer"),
                Some(data_dir.as_path()),
            )
            .await
            .unwrap();
            let remote_refused = remote_refused["response"].take();
            assert_eq!(
                remote_refused["code"], "invalid_resource_invoke",
                "remote {resource} {action}: {remote_refused}"
            );
        }
        assert!(
            ctx.pending_store.list_pending().await.is_empty(),
            "non-canonical catalog/marketplace capability asks must never enqueue pending grants"
        );
        assert!(
            no_principal.pending_store.list_pending().await.is_empty(),
            "non-canonical asks without principal must never enqueue pending grants"
        );
    }

    /// End-to-end live guest proof through `Runtime::set_provider_registry`:
    /// - A live Bus v2 guest (`v2-json-invoke.wat`) requests `elastos://catalog/list`
    ///   and invokes `list` against the real server-side catalog dispatch.
    ///   Deleting the server-side catalog dispatch makes this live guest fail.
    /// - Through the exact same `Runtime` wiring, Bus v1 (`set_bus_hostcall`)
    ///   is refused for all three catalog/marketplace operations even with a
    ///   manifest ceiling and a valid token.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn runtime_bridge_serves_live_v2_catalog_guest_and_refuses_v1() {
        let dir = crate::protected_content_config::tests::safe_ancestor_tempdir();
        let data_dir = dir.path().join("home");
        crate::protected_content_config::tests::owner_only_dir(&data_dir);
        crate::api::capsule_inventory::tests::write_model_catalog_fixture(
            &data_dir,
            &crate::api::capsule_inventory::tests::model_catalog_fixture(),
        );
        let authority = passkey_authority(&data_dir);

        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(data_dir.join("storage"))
                .await
                .unwrap(),
        );
        let component = Arc::new(elastos_compute::providers::ComponentProvider::new());
        let runtime = crate::runtime::Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            Some(component.clone()),
        );
        let audit = Arc::new(AuditLog::new());
        let capabilities = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            audit.clone(),
            Arc::new(MetricsManager::new()),
        ));
        let pending = Arc::new(PendingRequestStore::new(audit.clone()));
        let registry = Arc::new(ProviderRegistry::new());
        runtime
            .set_provider_registry(
                registry,
                capabilities.clone(),
                pending.clone(),
                data_dir.clone(),
            )
            .await;
        runtime
            .configure_capsule_admission(&data_dir, &[], true)
            .await
            .unwrap();

        let capsule_dir = dir.path().join("v2-catalog-guest");
        std::fs::create_dir_all(&capsule_dir).unwrap();
        let wasm = wat::parse_str(include_str!(
            "../../../../../tests/fixtures/components/v2-json-invoke.wat"
        ))
        .unwrap();
        std::fs::write(capsule_dir.join("app.wasm"), &wasm).unwrap();
        std::fs::write(
            capsule_dir.join("capsule.json"),
            serde_json::to_string(&json!({
                "schema": "elastos.capsule/v1",
                "name": "v2-catalog-probe",
                "version": "0.1.0",
                "role": "app",
                "type": "wasm",
                "execution": "component",
                "runtime_abi": "elastos.component/v1",
                "bus_contract": elastos_common::ELASTOS_BUS_V2_CONTRACT,
                "wit_world_sha256": elastos_common::elastos_bus_v2_wit_sha256(),
                "entrypoint": "app.wasm",
                "asks": [
                    { "resource": "elastos://catalog/*", "actions": ["read"] },
                    { "resource": "elastos://marketplace/*", "actions": ["write"] }
                ]
            }))
            .unwrap(),
        )
        .unwrap();

        let (handle, _) = runtime
            .start_local_with_signer(
                &capsule_dir,
                Vec::new(),
                Some(crate::resource_bridge::BridgePrincipal::for_test(
                    &authority.principal_id,
                )),
                None,
                None,
            )
            .await
            .unwrap();

        // Approve the live v2 guest's capability request just as Home's shell
        // does, and while the capsule's manifest bounds are live, verify that
        // the Bus v1 hostcall on this exact Runtime refuses catalog/marketplace.
        let pending_req = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(req) = pending
                    .list_pending()
                    .await
                    .into_iter()
                    .find(|req| req.session_id.0 == handle.id.0)
                {
                    break req;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("v2 guest requested catalog capability");
        assert_eq!(pending_req.resource.as_str(), CATALOG_LIST);
        assert_eq!(pending_req.action, Action::Read);

        for (uri, op, action_str, action) in [
            (CATALOG_LIST, "list", "read", Action::Read),
            (
                "elastos://catalog/interfaces",
                "interfaces",
                "read",
                Action::Read,
            ),
            (MARKET_BUY, "buy", "write", Action::Write),
        ] {
            let cap_line = json!({"id": 10, "request": {
                "type": "request_capability",
                "resource": uri,
                "action": action_str,
                "reason": "v1 check",
            }})
            .to_string();
            let v1_cap = {
                let component = component.clone();
                let capsule = handle.id.0.clone();
                let principal = authority.principal_id.clone();
                tokio::task::spawn_blocking(move || {
                    component.call_bus_hostcall_for_test(&cap_line, &capsule, Some(&principal))
                })
                .await
                .unwrap()
                .unwrap()
            };
            let v1_cap: Value = serde_json::from_str(&v1_cap).unwrap();
            assert_eq!(
                v1_cap["response"]["code"], "unavailable",
                "Runtime v1 hostcall cap {uri}: {v1_cap}"
            );

            let v1_token = capabilities.grant(
                &handle.id.0,
                ResourceId::new(uri),
                action,
                TokenConstraints::new(0, false, None, Some(1)),
                None,
            );
            let invoke_line = json!({"id": 11, "request": {
                "type": "resource_invoke",
                "uri": uri,
                "operation": op,
                "token": v1_token.to_base64().unwrap(),
                "body": {},
            }})
            .to_string();
            let v1_invoke = {
                let component = component.clone();
                let capsule = handle.id.0.clone();
                let principal = authority.principal_id.clone();
                tokio::task::spawn_blocking(move || {
                    component.call_bus_hostcall_for_test(&invoke_line, &capsule, Some(&principal))
                })
                .await
                .unwrap()
                .unwrap()
            };
            let v1_invoke: Value = serde_json::from_str(&v1_invoke).unwrap();
            assert_eq!(
                v1_invoke["response"]["code"], "unavailable",
                "Runtime v1 hostcall invoke {uri}/{op}: {v1_invoke}"
            );
            assert!(
                capabilities
                    .can_still_validate_for_caller(&v1_token, &handle.id.0)
                    .await,
                "Runtime v1 refusal must not spend the token"
            );
        }

        let grant = capabilities.grant(
            &handle.id.0,
            pending_req.resource.clone(),
            pending_req.action,
            TokenConstraints::new(0, false, None, Some(1)),
            None,
        );
        pending
            .grant_request(
                pending_req.id.as_str(),
                grant,
                elastos_runtime::capability::pending::GrantDuration::Once,
            )
            .await
            .unwrap();

        let ended = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(info) = runtime.get_capsule(&handle.id.0).await {
                    if info.ended_at.is_some() {
                        break info;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("live v2 catalog guest finishes");
        assert_eq!(ended.status, "stopped", "{ended:?}");
        assert_eq!(ended.cause.as_deref(), Some("completed"), "{ended:?}");
        assert!(
            audit.recent_events(100).iter().any(|event| {
                matches!(
                    event,
                    elastos_runtime::primitives::audit::AuditEvent::Custom {
                        event_type,
                        details,
                    } if event_type == "component.invoke.completed"
                        && details["capsule_id"] == handle.id.0
                        && details["resource"] == CATALOG_LIST
                        && details["operation"] == "list"
                        && details["outcome"] == "ok"
                )
            }),
            "server-side catalog invoke must complete with ok in audit log"
        );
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

/// The Home gateway route refuses catalog and marketplace with the same
/// sentence as the session proxy for an admitted caller, in any case. A
/// caller without a launch token is refused earlier. Deleting the gateway refusal turns these into `404 Gateway provider
/// not found` and this test fails.
#[cfg(unix)]
#[tokio::test]
async fn gateway_provider_route_refuses_catalog_and_marketplace() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), MARKETPLACE_CAPSULE_ID, &authority);
    for route in [
        "/api/provider/catalog/list",
        "/api/provider/catalog/interfaces",
        "/api/provider/marketplace/buy",
        "/api/provider/Catalog/list",
        "/api/provider/MARKETPLACE/buy",
    ] {
        for candidate in [None, Some(token.as_str())] {
            let mut request = test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(route)
                .header(CONTENT_TYPE, "application/json");
            if let Some(token) = candidate {
                request = request.header("x-elastos-home-token", token);
            }
            let response = app
                .clone()
                .oneshot(request.body(Body::from("{}")).unwrap())
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::FORBIDDEN,
                "{route} token={}",
                candidate.is_some()
            );
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let message = String::from_utf8(body.to_vec()).unwrap();
            if candidate.is_none() {
                // Without a launch token the gateway's caller check refuses
                // first; the route handler is never reached.
                continue;
            }
            assert_eq!(
                message,
                crate::api::handlers::provider::CATALOG_MARKETPLACE_PRINCIPAL_REFUSAL,
                "{route}"
            );
        }
    }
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
    };

    const NOW: u64 = 2_000_000_000;

    const LISTING_SOURCE: &str = include_str!("../gateway_marketplace_listing.rs");
    const BUY_SOURCE: &str = include_str!("../gateway_marketplace_buy.rs");
    const RUNTIME_SOURCE: &str = concat!(
        include_str!("../../protected_content_runtime.rs"),
        include_str!("../../protected_content_runtime/custody.rs"),
        include_str!("../../protected_content_runtime/creator.rs"),
        include_str!("../../protected_content_runtime/library_publish.rs"),
        include_str!("../../protected_content_runtime/listing.rs"),
        include_str!("../../protected_content_runtime/viewer.rs"),
    );

    /// A fixture pool's descriptor (v3, WCI-operated: #388 A2), and the key
    /// envelope of an item its epoch keeps.
    #[cfg(unix)]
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

    /// A Home with no custody pool of its own and no known pool. Unix only:
    /// the owner-only directory helpers it calls are Unix only.
    #[cfg(unix)]
    fn empty_home() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = crate::protected_content_config::tests::safe_ancestor_tempdir();
        let data_dir = dir.path().join("home");
        crate::protected_content_config::tests::owner_only_dir(&data_dir);
        (dir, data_dir)
    }

    #[cfg(unix)]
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
    #[cfg(unix)]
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

    #[cfg(unix)]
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
            "This item's pool cannot be reached from this Home yet. Add the pool in Custody."
        );
        // The guard runs before the purchase is driven, which is where the
        // Wallet is first asked (the end-to-end case is
        // `library::foreign_pool_market_buy_is_refused_before_payment`).
        let guard = BUY_SOURCE
            .find("runtime_market_buy_custody_guard(state, &item, &asset_uri).await?")
            .expect("buy_offer runs the custody guard");
        let drive = BUY_SOURCE
            .find("drive_runtime_market_purchase(state, authority, registry, purchase, buyer_account)")
            .expect("buy_offer drives the purchase");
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

    #[cfg(unix)]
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
