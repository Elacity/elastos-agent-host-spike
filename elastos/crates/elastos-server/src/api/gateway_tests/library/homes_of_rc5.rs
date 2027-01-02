//! A buyer of the 2.1.0-rc.5 candidate opens what was bought there.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use elastos_protected_content_contracts::{Digest32, RightsRequestV2, WalletSignedRightsRequestV2};

use super::*;
use crate::home_of_2_1_fixture::HomeOf21;
use crate::protected_content_runtime as pcr;
use crate::protected_content_runtime::tests::{
    connect_describing_test_pool, restart_kept_custody_nodes_for_test,
};

/// The buyer's wallet. It signs the rights requests of a pool item.
struct BuyerWallet {
    inner: RecordingWalletProvider,
    account: String,
    address: String,
    hold: AtomicBool,
    signed: Mutex<Vec<RightsRequestV2>>,
    /// Content that goes away once the wallet has signed.
    lost: Mutex<Option<TwoRuntimeContentStore>>,
}

#[async_trait::async_trait]
impl Provider for BuyerWallet {
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        self.inner.handle(request).await
    }

    fn schemes(&self) -> Vec<&'static str> {
        self.inner.schemes()
    }

    fn name(&self) -> &'static str {
        self.inner.name()
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        if request["op"] != WALLET_BUS_OPERATION {
            return self.inner.send_raw(request).await;
        }
        let bytes = serde_json::to_vec(&request["request"]).unwrap();
        let issued_at = request["request"]["issued_at"].as_u64().unwrap();
        let asked = WalletProviderRequestV2::decode_at(&bytes, issued_at).unwrap();
        let WalletProviderOperationV2::RequestProtectedContentRightsSignature {
            account_id,
            canonical_rights_request_hex,
            ..
        } = &asked.operation
        else {
            return self.inner.send_raw(request).await;
        };
        self.inner.requests.lock().await.push(request.clone());
        assert_eq!(account_id, &self.account);
        let rights = RightsRequestV2::from_canonical_bytes(
            &hex::decode(canonical_rights_request_hex).unwrap(),
        )
        .unwrap();
        let data = if self.hold.load(Ordering::SeqCst) {
            json!({
                "approval_request": {
                    "schema": "elastos.wallet.approval_request/v1",
                    "request_id": asked.request_id,
                    "status": "pending",
                },
                "requires_approval": true,
                "signature": Value::Null,
            })
        } else {
            let key = mock_managed_evm_key_for_address(&self.address)?;
            let (signature, recovery) = key
                .sign_prehash_recoverable(&rights.signing_hash().unwrap())
                .unwrap();
            let mut signature = signature.to_bytes().to_vec();
            signature.push(recovery.to_byte());
            let signed = WalletSignedRightsRequestV2::new(rights.clone(), signature).unwrap();
            self.signed.lock().unwrap().push(rights);
            if let Some(store) = self.lost.lock().unwrap().take() {
                store.lock().unwrap().clear();
            }
            serde_json::to_value(
                elastos_wallet_contract::ProtectedContentRightsSignatureResultV1::new(
                    account_id.clone(),
                    self.address.clone(),
                    hex::encode(signed.canonical_bytes().unwrap()),
                )
                .unwrap(),
            )
            .unwrap()
        };
        let response = WalletProviderResponseV2::for_request(&asked, WalletResultV2::Ok { data });
        Ok(json!({"status": "ok", "data": response}))
    }
}

struct Buyer {
    home: HomeOf21,
    mint: Digest32,
    package: pcr::RuntimePortableListingPackage,
    registry: Arc<ProviderRegistry>,
    content: Arc<TwoRuntimeContentProvider>,
    wallet: Arc<BuyerWallet>,
    app: axum::Router,
    player: String,
    system: String,
    principal: String,
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_os = "macos", target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    authority: TestPasskeyAuthority,
}

impl Buyer {
    async fn of(name: &str) -> Self {
        reset_mock_chain_raw_requests();
        reset_mock_protected_content_chain_mode();
        reset_mock_protected_content_purchase_fixture();
        set_mock_protected_content_purchase_native();
        let home = HomeOf21::open_rc5(name);
        let dir = home.dir.as_path();
        let [listing] = home
            .names("protected-content/runtime-listings")
            .try_into()
            .unwrap();
        let id = hex::decode(listing.trim_end_matches(".json")).unwrap();
        let mint = Digest32::new(id.try_into().unwrap());
        let package = pcr::load_runtime_custody_listing(dir, mint)
            .unwrap()
            .unwrap()
            .package;
        let state = library_test_state_with_content(dir, false).await;
        let registry = state.provider_registry.clone().unwrap();
        let authority = passkey_authority_with_name_role_credential(
            dir,
            Some("market-asset-buyer"),
            crate::auth::RuntimePrincipalRole::Admin,
            "gateway-test-passkey-market-asset-buyer",
        );
        let principal = authority.principal_id.clone();
        let purchase = pcr::load_runtime_custody_purchase(dir, &principal, mint)
            .unwrap()
            .expect("the same person holds the purchase");
        let inner = RecordingWalletProvider::new(MockWalletProvider::default());
        let account = inner
            .provider
            .seed_managed_evm_account_for_principal_with_index(&principal, 2)
            .await;
        assert_eq!(account, purchase.account_id);
        assert_eq!(mock_managed_evm_address(2).unwrap(), purchase.address);
        let wallet = Arc::new(BuyerWallet {
            inner,
            account,
            address: purchase.address,
            hold: AtomicBool::new(false),
            signed: Mutex::default(),
            lost: Mutex::default(),
        });
        let store = TwoRuntimeContentStore::default();
        for (path, bytes) in HomeOf21::open_rc5(&format!("{name}-content")).files() {
            let cid = path.iter().next().unwrap().to_str().unwrap();
            let file = path.strip_prefix(cid).unwrap().to_str().unwrap();
            store
                .lock()
                .unwrap()
                .entry(cid.to_owned())
                .or_default()
                .insert(file.to_owned(), bytes);
        }
        let content = TwoRuntimeContentProvider::new(0x5b, store);
        registry
            .register_sub_provider("wallet", wallet.clone())
            .await
            .unwrap();
        registry
            .register_sub_provider(
                "chain",
                Arc::new(AdoptionMarketChain {
                    revert_receipts: Default::default(),
                    kid_binding_unavailable: Default::default(),
                    ledger: package.ledger.clone(),
                    token_id: package.token_id.clone(),
                    operative: package.operative.clone(),
                    token_uri: format!(
                        "ipfs://{}/0000000000000000000000000000000000000000000000000000000000000001.json",
                        package.metadata_cid
                    ),
                    kid: package.content_access_id.clone(),
                }),
            )
            .await
            .unwrap();
        registry
            .register_sub_provider(
                "content",
                Arc::new(PublisherBindingContentProvider {
                    inner: content.clone(),
                    typed_missing_paths: true,
                    ensured: Mutex::new(BTreeMap::new()),
                }),
            )
            .await
            .unwrap();
        let player = projection_launch_token_for_authority_context(
            dir,
            ELACITY_PLAYER_CAPSULE_ID_FOR_TEST,
            &authority,
        );
        Self {
            app: gateway_router(state),
            home,
            mint,
            package,
            registry,
            content,
            wallet,
            player,
            system: authority.system_token.clone(),
            principal,
            #[cfg(all(
                not(elastos_unsupported_os_check),
                any(target_os = "macos", target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            ))]
            authority,
        }
    }

    async fn open(&self) -> Value {
        let body = json!({"mint_id": self.package.mint_id});
        let (status, answer) =
            post_library(self.app.clone(), &self.player, "open_viewer", body).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        answer
    }

    async fn wallet_ops(&self) -> Vec<WalletOperationKind> {
        self.wallet.inner.recorded_v2_operation_kinds().await
    }

    fn record_path(&self) -> std::path::PathBuf {
        runtime_custody_viewer_record_path_for_test(&self.home.dir, &self.principal, self.mint)
    }

    fn record(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.record_path()).unwrap()).unwrap()
    }

    fn play_bindings(&self) -> Vec<std::path::PathBuf> {
        let folder = self
            .home
            .dir
            .join("protected-content/runtime-open")
            .join(&self.package.mint_id)
            .join("viewer-play-bindings");
        std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect()
    }

    async fn close(&self, opened: &Value) {
        let (_, closed) = post_library(
            self.app.clone(),
            &self.player,
            "close_viewer",
            json!({
                "mint_id": self.package.mint_id,
                "viewer_session_handle": opened["data"]["viewer_session_handle"],
            }),
        )
        .await;
        assert_eq!(closed["status"], "ok", "{closed}");
    }
}

#[tokio::test]
async fn rc5_local_item_opens_without_another_payment() {
    let _guard = enter_heavy_protected_content_gateway_mock_test_guard().await;
    for (name, local) in [("buyer-v3", true), ("buyer-v2", false)] {
        let buyer = Buyer::of(name).await;
        let dir = buyer.home.dir.as_path();
        assert!(pcr::protected_content_enabled(dir));
        let before = buyer.home.files();
        let nodes = HomeOf21::open_rc5(&format!("{name}-nodes"));
        let (pool, descriptor) =
            restart_kept_custody_nodes_for_test(&nodes.dir, dir, &buyer.registry).await;
        connect_describing_test_pool(&pool, &descriptor, &buyer.registry, buyer.content.clone())
            .await;

        // The person confirms in the wallet, and the same open goes on.
        buyer.wallet.hold.store(true, Ordering::SeqCst);
        let pending = buyer.open().await;
        assert_eq!(
            pending["open_progress"]["stage"], "rights_approval",
            "{name}: {pending}"
        );
        buyer.wallet.hold.store(false, Ordering::SeqCst);
        let opened = buyer.open().await;
        assert_eq!(opened["status"], "ok", "{name}: {opened}");
        let record = buyer.record();
        let [binding] = <[_; 1]>::try_from(buyer.play_bindings()).unwrap();
        let binding: Value = serde_json::from_slice(&std::fs::read(binding).unwrap()).unwrap();
        assert!(binding["player_pin"].is_array(), "{binding}");
        assert!(binding["play_receipt_issuer"].is_string(), "{binding}");
        assert_eq!(
            record.get("pool").is_none_or(Value::is_null),
            local,
            "{record}"
        );
        let signed = buyer.wallet.signed.lock().unwrap().clone();
        assert_eq!(signed.len(), 1);
        assert_eq!(signed[0].delivery_key().is_none(), local);

        let handle = opened["data"]["viewer_session_handle"].as_str().unwrap();
        assert_runtime_custody_dash_media_reads(
            &buyer.app,
            &buyer.player,
            &buyer.package.mint_id,
            handle,
            json!({}),
        )
        .await;
        let receipts = dir.join("protected-content/play-receipts");
        assert!(std::fs::read_dir(receipts).unwrap().next().is_some());
        buyer.close(&opened).await;
        assert_eq!(
            buyer.wallet_ops().await,
            vec![WalletOperationKind::RequestProtectedContentRightsSignature; 2]
        );

        // A release that waited for the wallet before the update starts again.
        buyer.wallet.hold.store(true, Ordering::SeqCst);
        let waiting = buyer.open().await;
        assert_eq!(waiting["open_progress"]["stage"], "rights_approval");
        let mut stale = buyer.record();
        if local {
            stale["pending_release"]["local_pool"] = json!(true);
        }
        stale["pending_release"]["release_operation_hash_hex"] = json!("00".repeat(32));
        stale["pending_release"]["release_operation_expires_at"] = json!(crate::auth::now_ts());
        std::fs::write(buyer.record_path(), serde_json::to_vec(&stale).unwrap()).unwrap();
        for binding in buyer.play_bindings() {
            std::fs::remove_file(binding).unwrap();
        }
        buyer.wallet.hold.store(false, Ordering::SeqCst);
        let again = buyer.open().await;
        assert_eq!(again["status"], "ok", "{name}: {again}");
        assert_ne!(
            buyer.record()["audit_request_id"],
            stale["audit_request_id"]
        );
        buyer.close(&again).await;
        assert_eq!(
            buyer.wallet_ops().await,
            vec![WalletOperationKind::RequestProtectedContentRightsSignature; 4]
        );
        if local {
            // Playback fails after the approval: Retry, and no payment.
            let store = buyer.content.objects.clone();
            let kept = store.lock().unwrap().clone();
            *buyer.wallet.lost.lock().unwrap() = Some(store.clone());
            let failed = buyer.open().await;
            assert_eq!(
                failed["code"],
                pcr::RuntimeCustodyPoolContentUnavailable::CODE,
                "{failed}"
            );
            assert_eq!(
                buyer.wallet_ops().await,
                vec![WalletOperationKind::RequestProtectedContentRightsSignature; 5]
            );
            *store.lock().unwrap() = kept;
        }
        pcr::tests::assert_no_unresolved_runtime_custody_release_for_test(dir);
        assert_eq!(
            crate::custody_pool_resolver::resolved_pool_descriptors(dir),
            vec![descriptor]
        );
        let after = buyer.home.files();
        for (path, bytes) in &before {
            let path_text = path.to_str().unwrap();
            if path_text.contains("-purchases/")
                || path_text.contains("runtime-listings/")
                || path_text.ends_with(".ddrm")
                || path_text == "config.toml"
            {
                assert_eq!(after.get(path), Some(bytes), "{path_text}");
            }
        }
        drop(pool);
    }
}

/// The kept descriptor has ended and the members name no newer one. Each
/// member is asked once, and the item opens through the kept pool.
#[tokio::test]
async fn rc5_item_opens_when_its_ended_pool_descriptor_has_no_successor() {
    use crate::custody_pool_resolver::resolved_pool_descriptors;
    let _guard = enter_heavy_protected_content_gateway_mock_test_guard().await;
    for name in ["buyer-v3", "buyer-v2"] {
        let buyer = Buyer::of(name).await;
        let dir = buyer.home.dir.as_path();
        let [kept] = <[_; 1]>::try_from(resolved_pool_descriptors(dir)).unwrap();
        let now = crate::auth::now_ts();
        assert!(kept.verify(now).is_err());
        let members = kept.verify_for_release_continuity(now).unwrap();
        let members = members.members().len();
        let nodes = HomeOf21::open_rc5(&format!("{name}-nodes"));
        let (pool, _) = restart_kept_custody_nodes_for_test(&nodes.dir, dir, &buyer.registry).await;
        let asked =
            connect_describing_test_pool(&pool, &kept, &buyer.registry, buyer.content.clone())
                .await;
        let opened = buyer.open().await;
        assert_eq!(opened["status"], "ok", "{name}: {opened}");
        assert_eq!(asked.load(Ordering::SeqCst), members, "{name}");
        let handle = opened["data"]["viewer_session_handle"].as_str().unwrap();
        assert_runtime_custody_dash_media_reads(
            &buyer.app,
            &buyer.player,
            &buyer.package.mint_id,
            handle,
            json!({}),
        )
        .await;
        buyer.close(&opened).await;
        assert_eq!(resolved_pool_descriptors(dir), vec![kept]);
        pcr::tests::assert_no_unresolved_runtime_custody_release_for_test(dir);
        drop(pool);
    }
}

/// `held::card_custody`: the card of a film bought in the 2.1.0-rc.5
/// candidate offers Open through the pool kept for it, to its buyer only.
#[tokio::test]
async fn rc5_item_card_offers_open_through_its_kept_pool() {
    use crate::api::gateway::gateway_tests::home_system::home_test_post_json;
    let _guard = protected_content_gateway_mock_test_guard().lock().await;
    for name in ["buyer-v3", "buyer-v2"] {
        let buyer = Buyer::of(name).await;
        let dir = buyer.home.dir.as_path();
        let item = json!({"ledger": buyer.package.ledger, "token_id": buyer.package.token_id});
        let route = async |token: &str| {
            let (status, card) = home_test_post_json(
                &buyer.app,
                "/api/apps/marketplace/listing",
                token,
                "null",
                json!({"start": {"item": item}}),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{name}: {card}");
            card["custody_route"].clone()
        };
        assert_eq!(route(&buyer.system).await, "pool", "{name}");
        let other = passkey_authority_with_name_role_credential(
            dir,
            Some("another-person"),
            crate::auth::RuntimePrincipalRole::Admin,
            "gateway-test-passkey-another-person",
        );
        assert_eq!(route(&other.system_token).await, "unresolved", "{name}");
        std::fs::remove_file(dir.join("protected-content/custody-resolved-pools.json")).unwrap();
        assert_eq!(route(&buyer.system).await, "unresolved", "{name}");
    }
}

/// What the operating system says of the decrypt provider `pid`: Runtime's
/// box holds it, and it has closed itself in.
#[cfg(all(
    not(elastos_unsupported_os_check),
    target_os = "macos",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn assert_fenced(pid: u32) {
    unsafe extern "C" {
        fn sandbox_check(
            pid: libc::pid_t,
            operation: *const libc::c_char,
            filter: libc::c_int,
            ...
        ) -> libc::c_int;
    }
    let pid = pid as libc::pid_t;
    // SAFETY: without an operation the call takes no further argument.
    let sandboxed = unsafe { sandbox_check(pid, std::ptr::null(), 0) };
    assert_eq!(sandboxed, 1, "decrypt provider {pid} is outside its box");
    let mut entries = [libc::proc_fdinfo {
        proc_fd: 0,
        proc_fdtype: 0,
    }; 16];
    // SAFETY: the buffer holds `size_of_val` bytes for the call to fill.
    let bytes = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDLISTFDS,
            0,
            entries.as_mut_ptr().cast(),
            std::mem::size_of_val(&entries) as i32,
        )
    };
    let count = usize::try_from(bytes).unwrap() / std::mem::size_of::<libc::proc_fdinfo>();
    let open: Vec<_> = entries[..count].iter().map(|entry| entry.proc_fd).collect();
    assert_eq!(
        open,
        [0, 1, 2],
        "decrypt provider {pid} keeps only its pipes"
    );
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn assert_fenced(pid: u32) {
    let read = |path: String| std::fs::read_to_string(path).unwrap();
    let field = |status: &str, name: &str| -> u32 {
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        line.unwrap_or_else(|| panic!("{name} in {status}"))
            .trim()
            .parse()
            .unwrap()
    };
    let status = read(format!("/proc/{pid}/status"));
    let own = read("/proc/self/status".into());
    assert_eq!(field(&status, "NoNewPrivs:"), 1, "{status}");
    assert_eq!(field(&status, "Seccomp:"), 2, "{status}");
    // Runtime's filter and the provider's own.
    let filters = field(&status, "Seccomp_filters:") - field(&own, "Seccomp_filters:");
    assert!(filters >= 2, "{status}");
    let limits = read(format!("/proc/{pid}/limits"));
    let files = limits
        .lines()
        .find_map(|line| line.strip_prefix("Max open files"))
        .unwrap();
    let files: Vec<_> = files.split_whitespace().take(2).collect();
    assert_eq!(files, ["0", "0"], "{limits}");
}

/// From Home's launch of the player through `open_local_pool_viewer` and the
/// real decrypt provider in Runtime's `StdioOnly` fence to the picture of a
/// film bought in the 2.1.0-rc.5 candidate.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[tokio::test]
async fn rc5_item_opens_from_home_through_the_fenced_decrypt_provider() {
    use crate::api::gateway::gateway_tests::home_system::{
        home_test_post_json, launched_or_issued,
    };
    use crate::worker_load_installed_tests::{children, new_children};

    let name = "api::gateway::gateway_tests::library::homes_of_rc5::rc5_item_opens_from_home_through_the_fenced_decrypt_provider";
    if !crate::binaries::run_isolated(name) {
        return;
    }
    let _guard = enter_heavy_protected_content_gateway_mock_test_guard().await;
    let mut buyer = Buyer::of("buyer-v3").await;
    let dir = buyer.home.dir.clone();
    // Home starts the stand-in apps of this test from their folders.
    std::fs::write(dir.join("config.toml"), "dev_mode = true\n").unwrap();
    assert!(pcr::protected_content_enabled(&dir));
    let nodes = HomeOf21::open_rc5("buyer-v3-nodes");
    let (pool, descriptor) =
        restart_kept_custody_nodes_for_test(&nodes.dir, &dir, &buyer.registry).await;
    connect_describing_test_pool(&pool, &descriptor, &buyer.registry, buyer.content.clone()).await;

    let provider = pcr::PROTECTED_CONTENT_DECRYPT_PROVIDER_ID;
    buyer
        .registry
        .unregister_runtime_provider_target(provider)
        .await
        .unwrap();
    let before = children();
    pcr::tests::start_test_decrypt_provider(&dir, &buyer.registry).await;
    let [pid] = <[_; 1]>::try_from(new_children(&before, 1)).unwrap();
    assert_fenced(pid);
    let status =
        pcr::invoke_json_provider(&buyer.registry, provider, "status", json!({"op": "status"}))
            .await
            .unwrap();
    assert_eq!(status["isolation_tier"], "native_sandboxed", "{status}");

    let launch = async |target: &str, query: Value| {
        let (status, launched) = home_test_post_json(
            &buyer.app,
            "/api/apps/home/launch",
            &buyer.authority.home_token,
            "http://localhost:61180",
            json!({"target": target, "query": query}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{target}: {launched}");
        // An app with a browser tab of its own has the name of its opening.
        let opening = launched["opening"].as_str().map(str::to_string);
        opening.unwrap_or_else(|| launched_or_issued(&launched, &dir, target, &buyer.authority))
    };
    let library = launch(LIBRARY_CAPSULE_ID, json!({})).await;
    let market = launch(SYSTEM_CAPSULE_ID, json!({})).await;

    let root = crate::auth::principal_localhost_root(&buyer.principal);
    let (status, shelf) = post_library(
        buyer.app.clone(),
        &library,
        "list",
        json!({"uri": format!("{root}/Videos")}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{shelf}");
    let film = shelf["data"]["objects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|object| object["name"] == "Untitled.ddrm")
        .unwrap_or_else(|| panic!("the film is in Library: {shelf}"));
    let mint_id = film["metadata"]["protected_content"]["mint_id"].clone();
    assert_eq!(mint_id, buyer.package.mint_id.as_str(), "{film}");
    let query = json!({"mint_id": mint_id});
    buyer.player = launch(ELACITY_PLAYER_CAPSULE_ID_FOR_TEST, query).await;
    assert!(buyer.player.starts_with("tab-"), "the player has a tab");

    let item = json!({"ledger": buyer.package.ledger, "token_id": buyer.package.token_id});
    let (status, card) = home_test_post_json(
        &buyer.app,
        "/api/apps/marketplace/listing",
        &market,
        "null",
        json!({"start": {"item": item}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{card}");
    assert_eq!(card["custody_route"], "pool", "{card}");

    let open = async || {
        let body = json!({"mint_id": mint_id});
        let (status, answer) =
            post_library(buyer.app.clone(), &buyer.player, "open_viewer", body).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        answer
    };
    buyer.wallet.hold.store(true, Ordering::SeqCst);
    let pending = open().await;
    assert_eq!(
        pending["open_progress"]["stage"], "rights_approval",
        "{pending}"
    );
    buyer.wallet.hold.store(false, Ordering::SeqCst);
    let opened = open().await;
    assert_eq!(opened["status"], "ok", "{opened}");
    let record = buyer.record();
    assert!(record.get("pool").is_none_or(Value::is_null), "{record}");
    assert!(buyer.wallet.signed.lock().unwrap()[0]
        .delivery_key()
        .is_none());
    let handle = opened["data"]["viewer_session_handle"].as_str().unwrap();
    assert_runtime_custody_dash_media_reads(
        &buyer.app,
        &buyer.player,
        mint_id.as_str().unwrap(),
        handle,
        json!({}),
    )
    .await;
    assert!(
        children().contains(&pid),
        "the same decrypt provider served it"
    );
    assert_fenced(pid);
    buyer.close(&opened).await;
    drop(pool);
}

#[tokio::test]
async fn paid_item_with_unreadable_listing_offers_retry() {
    let _guard = protected_content_gateway_mock_test_guard().lock().await;
    for name in ["buyer-v3", "buyer-v2"] {
        let buyer = Buyer::of(name).await;
        let listing = buyer
            .home
            .dir
            .join("protected-content/runtime-listings")
            .join(format!("{}.json", buyer.package.mint_id));
        std::fs::write(&listing, b"{").unwrap();
        let before = buyer.home.files();
        let answer = buyer.open().await;
        assert_eq!(answer["status"], "error", "{answer}");
        assert_eq!(
            answer["code"],
            pcr::RuntimeCustodyPoolContentUnavailable::CODE,
            "{answer}"
        );
        std::fs::remove_file(&listing).unwrap();
        let answer = buyer.open().await;
        assert_eq!(
            answer["code"],
            pcr::RuntimeCustodyPoolContentUnavailable::CODE,
            "{answer}"
        );
        buyer.wallet.inner.assert_no_requests().await;
        let changed = buyer.home.changed(&before);
        assert!(
            changed
                .iter()
                .all(|path| !path.to_str().unwrap().contains("-purchases/")),
            "{changed:?}"
        );
    }
}
