use super::*;

static MARKETPLACE_CATALOG_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct MarketplaceCatalogEnvRestore {
    previous: Option<String>,
}

impl MarketplaceCatalogEnvRestore {
    fn set(value: &str) -> Self {
        let key = crate::protected_content_config::DEFAULT_CUSTODY_POOL_ADDRESS_ENV;
        let previous = std::env::var(key).ok();
        std::env::set_var(key, value);
        Self { previous }
    }

    fn unset() -> Self {
        let key = crate::protected_content_config::DEFAULT_CUSTODY_POOL_ADDRESS_ENV;
        let previous = std::env::var(key).ok();
        std::env::remove_var(key);
        Self { previous }
    }
}

#[tokio::test]
async fn marketplace_catalog_does_not_apply_the_explicit_connect_default() {
    let _env_lock = MARKETPLACE_CATALOG_ENV_LOCK.lock().await;
    let env = MarketplaceCatalogEnvRestore::unset();
    let data = tempfile::tempdir().unwrap();
    std::fs::write(
        data.path().join("config.toml"),
        "protected_content = true\n",
    )
    .unwrap();

    let payload = request_marketplace_catalog_payload(data.path()).await;
    assert_eq!(payload["schema"], "elastos.capsules.catalog/v1");
    assert!(payload.get("degraded").is_none(), "{payload}");
    assert!(!data.path().join("protected-content").exists());

    drop(env);
}

impl Drop for MarketplaceCatalogEnvRestore {
    fn drop(&mut self) {
        let key = crate::protected_content_config::DEFAULT_CUSTODY_POOL_ADDRESS_ENV;
        match &self.previous {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
    }
}

async fn commerce_request(
    app: &Router,
    token: &str,
    route: &str,
    input: Option<Value>,
) -> (StatusCode, Value) {
    let request = test_browser_request("localhost:61180", "null")
        .uri(route)
        .header("x-elastos-home-token", token);
    let request = if let Some(body) = input {
        request
            .method("POST")
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
    } else {
        request.body(Body::empty())
    };
    let response = app.clone().oneshot(request.unwrap()).await.unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&body).unwrap_or_else(|_| json!(String::from_utf8_lossy(&body))),
    )
}

async fn request_marketplace_catalog_payload(data_dir: &std::path::Path) -> Value {
    let app = gateway_router(test_state(data_dir));
    let token = issue_home_launch_token(data_dir, MARKETPLACE_CAPSULE_ID).unwrap();
    let (status, answer) = commerce_request(&app, &token, "/api/capsules/catalog", None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer
}

const CONNECT: &str = "/api/protected-content/default-pool/connect";

#[tokio::test]
async fn default_pool_connect_route_fails_closed_when_protected_content_is_off() {
    let data = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(data.path()));
    let owner = passkey_authority_with_profile(data.path(), "Owner");
    for actor in [CREATOR_CAPSULE_ID, MARKETPLACE_CAPSULE_ID] {
        let token = projection_launch_token_for_authority_context(data.path(), actor, &owner);
        let (status, answer) = commerce_request(
            &app,
            &token,
            CONNECT,
            Some(json!({
                "schema": gateway_marketplace::DEFAULT_POOL_CONNECT_SCHEMA,
                "step_up_token": "unused-while-off"
            })),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{actor}: {answer}");
        assert_eq!(answer["code"], "protected_content_off", "{actor}");
    }
    assert!(!data.path().join("protected-content").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn default_pool_connect_accepts_one_admin_passkey_approval_per_commerce_launch() {
    use super::wallet_signin::{
        install_real_approver, real_step_up_for_launch, wallet_app_token, PasskeyApproval,
    };
    use crate::auth::{grant_passkey_session, PasskeySessionPurpose, PasskeySessionRequest};
    use crate::custody_pool_resolver::tests::serving_default_pool_for_test;
    use crate::protected_content_config::tests::{owner_only_dir, safe_ancestor_tempdir};

    let _env_lock = MARKETPLACE_CATALOG_ENV_LOCK.lock().await;
    let dir = safe_ancestor_tempdir();
    let data = dir.path().join("buyer");
    let peer = dir.path().join("peer");
    owner_only_dir(&data);
    owner_only_dir(&peer);
    std::fs::write(data.join("config.toml"), "protected_content = true\n").unwrap();
    let (address, registry) = serving_default_pool_for_test(peer).await;
    let _env = MarketplaceCatalogEnvRestore::set(&address);
    let (approver, credential_id) =
        install_real_approver(&data, "person:local:owner", b"commerce-owner");
    let state = GatewayState {
        provider_registry: Some(registry),
        ..test_state(&data)
    };
    let credential = state
        .identity_manager()
        .unwrap()
        .lock()
        .await
        .credentials()
        .into_iter()
        .find(|key| key.credential_id == credential_id)
        .unwrap();
    let session = grant_passkey_session(
        &data,
        PasskeySessionRequest {
            credential: &credential,
            origin: "http://localhost:61180",
            user_verified: true,
            display_name: None,
            profile_display_name: None,
            reason: "commerce fixture sign-in",
            purpose: PasskeySessionPurpose::SignIn,
        },
    )
    .unwrap();
    let home = issue_home_launch_token_for_auth_grant(&data, HOME_CAPSULE_ID, &session).unwrap();
    let app = gateway_router(state);
    let intent = json!({ "schema": gateway_marketplace::DEFAULT_POOL_CONNECT_SCHEMA });
    assert!(crate::custody_pool_resolver::known_pools(&data)
        .unwrap()
        .is_empty());

    for (count, actor) in [(1, CREATOR_CAPSULE_ID), (2, MARKETPLACE_CAPSULE_ID)] {
        let launch = wallet_app_token(&data, actor, &session);
        let approval = real_step_up_for_launch(
            &app,
            &home,
            &launch,
            gateway_marketplace::DEFAULT_POOL_CONNECT_OPERATION,
            &intent,
            PasskeyApproval {
                approver: &approver,
                credential: &credential_id,
                count,
            },
        )
        .await;
        let approved = json!({ "schema": intent["schema"], "step_up_token": approval });
        if count == 2 {
            let before = crate::custody_pool_resolver::known_pools(&data).unwrap();
            let _different_default = MarketplaceCatalogEnvRestore::set(
                crate::protected_content_config::DEFAULT_WCI_RC2_POOL_ADDRESS,
            );
            let (status, result) =
                commerce_request(&app, &launch, CONNECT, Some(approved.clone())).await;
            assert_eq!(status, StatusCode::CONFLICT, "{result}");
            assert_eq!(result["code"], "custom_pool_configured");
            assert!(result["detail"].as_str().unwrap().contains("Open Custody"));
            assert_eq!(
                crate::custody_pool_resolver::known_pools(&data).unwrap(),
                before
            );
        }
        let (status, result) =
            commerce_request(&app, &launch, CONNECT, Some(approved.clone())).await;
        assert_eq!(status, StatusCode::OK, "{actor}: {result}");
        assert_eq!(
            result,
            json!({ "connected": count == 1, "configured": true })
        );
        let kept = crate::custody_pool_resolver::known_pools(&data).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].address, address);

        let (status, result) = commerce_request(&app, &launch, CONNECT, Some(approved)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{actor}: {result}");
        assert!(
            result.as_str().unwrap().contains("already been used"),
            "{result}"
        );
    }
}

#[tokio::test]
async fn creator_recovery_route_reports_only_its_principals_recovery_status() {
    const ROUTE: &str = "/api/apps/creator/recovery";
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority_with_name(data, Some("Owner"));
    let creator = projection_launch_token_for_authority_context(data, CREATOR_CAPSULE_ID, &owner);
    let app = gateway_router(test_state(data));

    for configured in [false, true] {
        if configured {
            crate::auth::store_test_principal_root_protection(data, &owner.principal_id);
        }
        let (status, answer) = commerce_request(&app, &creator, ROUTE, None).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(
            answer,
            json!({
                "recovery_configured": configured,
                "creator_kit_coverage": {
                    "status": "unknown",
                    "finalized_count": 0,
                    "missing_count": 0,
                    "unavailable_count": 0
                }
            })
        );
    }
    for actor in [MARKETPLACE_CAPSULE_ID, INBOX_CAPSULE_ID] {
        let launch = projection_launch_token_for_authority_context(data, actor, &owner);
        let (status, _) = commerce_request(&app, &launch, ROUTE, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{actor}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_marketplace_catalog_is_read_only_and_reports_custody_degradation() {
    use elastos_protected_content_contracts::test_fixtures::pool_did;
    use elastos_protected_content_contracts::{PoolAddressV2, PoolMemberRouteV2};
    use std::os::unix::fs::PermissionsExt as _;

    let _env_lock = MARKETPLACE_CATALOG_ENV_LOCK.lock().await;
    let valid_address = crate::custody_pool_descriptor::encode_pool_address(
        &PoolAddressV2::new(
            pool_did(),
            PoolMemberRouteV2::new("did:key:z6MkPoolNode01".to_string()).unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    let env = MarketplaceCatalogEnvRestore::set(&valid_address);

    let unpinned = tempfile::tempdir().unwrap();
    std::fs::write(
        unpinned.path().join("config.toml"),
        "protected_content = true\n",
    )
    .unwrap();
    let known_pools = unpinned
        .path()
        .join("protected-content/custody-known-pools.json");
    let payload = request_marketplace_catalog_payload(unpinned.path()).await;
    assert_eq!(payload["schema"], "elastos.capsules.catalog/v1");
    assert!(payload["capsules"].is_array());
    assert_eq!(payload["degraded"], true);
    assert!(payload["degradedReason"]
        .as_str()
        .unwrap()
        .contains("not pinned"));
    assert!(payload["remediation"].as_str().unwrap().contains("Custody"));
    assert!(!known_pools.exists(), "a catalog read must not pin a pool");

    std::env::set_var(
        crate::protected_content_config::DEFAULT_CUSTODY_POOL_ADDRESS_ENV,
        "elastos-pool:not-a-valid-address",
    );
    let invalid = tempfile::tempdir().unwrap();
    std::fs::write(
        invalid.path().join("config.toml"),
        "protected_content = true\n",
    )
    .unwrap();
    let payload = request_marketplace_catalog_payload(invalid.path()).await;
    assert_eq!(payload["degraded"], true);
    assert!(payload["degradedReason"]
        .as_str()
        .unwrap()
        .contains("invalid"));

    std::env::set_var(
        crate::protected_content_config::DEFAULT_CUSTODY_POOL_ADDRESS_ENV,
        &valid_address,
    );
    let unreadable = tempfile::tempdir().unwrap();
    std::fs::write(
        unreadable.path().join("config.toml"),
        "protected_content = true\n",
    )
    .unwrap();
    let protected = unreadable.path().join("protected-content");
    std::fs::create_dir(&protected).unwrap();
    std::fs::set_permissions(&protected, std::fs::Permissions::from_mode(0o700)).unwrap();
    let served = protected.join(crate::custody_consent::SERVED_POOLS_FILE);
    std::fs::write(&served, b"{not-json").unwrap();
    std::fs::set_permissions(&served, std::fs::Permissions::from_mode(0o600)).unwrap();
    let before = std::fs::read(&served).unwrap();
    let payload = request_marketplace_catalog_payload(unreadable.path()).await;
    assert_eq!(payload["degraded"], true);
    assert!(payload["degradedReason"]
        .as_str()
        .unwrap()
        .contains("cannot be read"));
    assert_eq!(std::fs::read(&served).unwrap(), before);

    drop(env);
}

/// Shops asks a different question from the Creator's picker, and the
/// difference matters: `access: "mint:0x…"` is the set THIS account may
/// publish into, which as a shop window would show a person their own
/// permissions rather than the market. Shops asks for the channels that exist.
///
/// Pinned because the wrong filter does not fail. It answers with a plausible
/// list of the wrong channels.
#[test]
fn test_market_directory_lists_channels_rather_than_this_account_s_own() {
    assert!(
        !MARKET_CHANNELS_QUERY.contains("access"),
        "Shops must not filter channels by what this account may mint into: {MARKET_CHANNELS_QUERY}"
    );
    assert!(MARKET_CHANNELS_QUERY.contains("fetchChannels"));
    // What a shop card shows. `itemsCount` is the index's arithmetic over
    // chain state -- fine on a card, never a term of a sale.
    for field in ["address", "name", "description", "categories", "itemsCount"] {
        assert!(
            MARKET_CHANNELS_QUERY.contains(field),
            "Shops cards need {field}"
        );
    }
}

/// A refused query is not an empty market, and a row without a usable address
/// is not a channel this Home can show.
#[test]
fn test_market_directory_errors_are_not_an_empty_market() {
    let refused = json!({
        "errors": [{ "message": "Field \"itemsCount\" is not defined by type \"Channel\"." }],
        "data": { "result": null }
    });
    let err = market_channels_from_directory_payload(&refused).unwrap_err();
    assert!(err.to_string().contains("not defined by type"), "{err}");

    let answered = json!({
        "data": { "result": { "total": 2, "data": [
            {
                "address": "0x0EBAC909D31EF0074495E752C0CF4EA49BA13C41",
                "name": "Test CH-3.0-rc7",
                "description": "A channel",
                "categories": ["music", "video"],
                "itemsCount": 40
            },
            { "address": "0x56d2d76a8e3a1c9551efe1201e15b517f77cb9b0", "name": "Non-Media Sandbox" }
        ] } }
    });
    let channels = market_channels_from_directory_payload(&answered).unwrap();
    assert_eq!(channels.len(), 2);
    // Addresses are stored lowercase, so a directory that spells one
    // differently still matches what this Home holds.
    assert_eq!(
        channels[0].address,
        "0x0ebac909d31ef0074495e752c0cf4ea49ba13c41"
    );
    assert_eq!(channels[0].items_count, 40);
    assert_eq!(channels[0].categories, vec!["music", "video"]);
    // Absent fields are absent, not invented.
    assert_eq!(channels[1].description, "");
    assert_eq!(channels[1].items_count, 0);

    let malformed = json!({
        "data": { "result": { "data": [
            { "address": "not-an-address", "name": "Nope" },
            { "name": "No address at all" }
        ] } }
    });
    assert!(market_channels_from_directory_payload(&malformed)
        .unwrap()
        .is_empty());
}

/// A directory is free to answer with a megabyte of prose. The half that
/// decided to ask is the half that refuses it, so a card cannot be handed
/// something no card can hold.
#[test]
fn test_market_directory_bounds_what_the_index_says() {
    let long = "x".repeat(4096);
    let answered = json!({
        "data": { "result": { "data": [{
            "address": "0x56d2d76a8e3a1c9551efe1201e15b517f77cb9b0",
            "name": long,
            "description": long,
            "categories": (0..40).map(|index| format!("c{index}")).collect::<Vec<_>>(),
        }] } }
    });
    let channels = market_channels_from_directory_payload(&answered).unwrap();
    assert_eq!(channels[0].name.chars().count(), 256);
    assert_eq!(channels[0].description.chars().count(), 256);
    assert_eq!(channels[0].categories.len(), 8);
}

/// Creator and Marketplace ask different read-only questions of the same Base
/// directory. One approval grants that public read boundary to both surfaces;
/// request and audit identities remain separate.
#[test]
fn test_market_and_creator_share_the_public_directory_grant() {
    assert_eq!(
        CREATOR_CHANNEL_DIRECTORY.policy_schema,
        MARKET_DIRECTORY.policy_schema
    );
    assert_eq!(
        CREATOR_CHANNEL_DIRECTORY.policy_root,
        MARKET_DIRECTORY.policy_root
    );
    assert_eq!(
        CREATOR_CHANNEL_DIRECTORY.policy_file,
        MARKET_DIRECTORY.policy_file
    );
    // The two Inbox requests and audit streams still identify their callers.
    assert_ne!(
        CREATOR_CHANNEL_DIRECTORY.approve_action_id,
        MARKET_DIRECTORY.approve_action_id
    );
    assert_ne!(
        CREATOR_CHANNEL_DIRECTORY.request_id,
        MARKET_DIRECTORY.request_id
    );

    let dir = tempfile::tempdir().unwrap();
    CREATOR_CHANNEL_DIRECTORY
        .store_policy(dir.path(), "did:example:creator-admin", 1_731_000_000)
        .unwrap();
    assert!(MARKET_DIRECTORY.validate_source(dir.path()).is_ok());

    let other = tempfile::tempdir().unwrap();
    MARKET_DIRECTORY
        .store_policy(other.path(), "did:example:market-admin", 1_731_000_001)
        .unwrap();
    assert!(CREATOR_CHANNEL_DIRECTORY
        .validate_source(other.path())
        .is_ok());

    // An approval recorded before unification also bridges in both
    // directions when no shared decision has replaced it.
    let legacy = tempfile::tempdir().unwrap();
    let legacy_root =
        rooted_localhost_fs_path(legacy.path(), CREATOR_CHANNELS_LEGACY_POLICY_ROOT).unwrap();
    std::fs::create_dir_all(&legacy_root).unwrap();
    std::fs::write(
        legacy_root.join(CREATOR_CHANNELS_LEGACY_POLICY_FILE),
        serde_json::to_vec(&OnchainDirectoryPolicy {
            schema: CREATOR_CHANNELS_LEGACY_POLICY_SCHEMA.to_string(),
            source: ONCHAIN_DIRECTORY_SOURCE_GRAPHQL.to_string(),
            external_http_approved: true,
            approved_by_principal_id: "did:example:legacy-admin".to_string(),
            approved_at: 1_731_000_001,
        })
        .unwrap(),
    )
    .unwrap();
    assert!(MARKET_DIRECTORY.validate_source(legacy.path()).is_ok());

    let denied = tempfile::tempdir().unwrap();
    MARKET_DIRECTORY
        .store_policy(denied.path(), "did:example:admin", 1_731_000_002)
        .unwrap();
    assert!(MARKET_DIRECTORY.validate_source(denied.path()).is_ok());
    assert!(CREATOR_CHANNEL_DIRECTORY
        .validate_source(denied.path())
        .is_ok());
    CREATOR_CHANNEL_DIRECTORY
        .append_policy_audit(
            denied.path(),
            "did:example:admin",
            "session:deny",
            "rejected",
            "Rejected shared public directory HTTP source through Inbox",
        )
        .unwrap();
    assert!(MARKET_DIRECTORY.validate_source(denied.path()).is_err());
    assert!(CREATOR_CHANNEL_DIRECTORY
        .validate_source(denied.path())
        .is_err());
}

/// A No that 2.1 wrote down stays a No, though an earlier Yes was given.
#[cfg(unix)]
#[test]
fn a_no_of_2_1_to_the_public_list_stays() {
    let home = crate::home_of_2_1_fixture::HomeOf21::open("directory-no");
    for directory in [&MARKET_DIRECTORY, &CREATOR_CHANNEL_DIRECTORY] {
        assert!(directory.validate_source(&home.dir).is_err());
    }
    // The same Home without the answer has none, so the look above read it.
    MARKET_DIRECTORY
        .store_policy(&home.dir, "did:example:admin", 1_731_000_003)
        .unwrap();
    assert!(MARKET_DIRECTORY.validate_source(&home.dir).is_ok());
}

/// Only a refusal the person can resolve raises an Inbox item. A directory
/// that is down must not ask anyone for permission it already has.
#[test]
fn test_market_directory_only_asks_when_asking_would_help() {
    assert!(MARKET_DIRECTORY.note_should_request_approval(
        "market directory source is not configured; approve an external HTTP source to list channels"
    ));
    assert!(MARKET_DIRECTORY
        .note_should_request_approval("external market directory HTTP source is not approved"));
    assert!(!MARKET_DIRECTORY
        .note_should_request_approval("market directory returned 502: bad gateway"));
    // And one surface's refusal is not the other's to answer.
    assert!(!CREATOR_CHANNEL_DIRECTORY
        .note_should_request_approval("external market directory HTTP source is not approved"));
}

/// The deny action of one directory must not dismiss the other's request.
#[test]
fn test_market_directory_deny_action_is_its_own() {
    assert!(MARKET_DIRECTORY.is_deny_action("marketplace-directory-http-deny:onchain-graphql"));
    assert!(!MARKET_DIRECTORY.is_deny_action("creator-channels-http-deny:onchain-graphql"));
    assert!(!CREATOR_CHANNEL_DIRECTORY
        .is_deny_action("marketplace-directory-http-deny:onchain-graphql"));
    // The Inbox renders Approve/Reject from the `-http-approve:` spelling, so
    // a new directory that misspells it gets no buttons at all.
    assert!(MARKET_DIRECTORY
        .approve_action_id
        .contains("-http-approve:"));
}

/// The index's URL fields are not URLs, and one of them points into a private
/// network. Only a CID is taken, because a CID is something this Home can
/// fetch for itself.
///
/// Every string below is from a live answer of the configured directory.
#[test]
fn test_market_directory_takes_only_a_cid_for_a_channel_picture() {
    let answered = json!({
        "data": { "result": { "data": [
            // A real cover: a bare CIDv0.
            {
                "address": "0x948d0561c6111046bca46ba20b8c04b20fdbd2e3",
                "name": "REV 1",
                "image": "",
                "imageURL": null,
                "coverImage": "QmYtisnG1wCaUCAGp3hi2xKKeaTzMFhvxyFf1crWaTyoRH",
                "coverImageURL": "thumbnail:1789921246918.jpg"
            },
            // `initials:W` is the index saying "draw the letter", and its
            // imageURL is their internal gateway on an RFC1918 address. A Home
            // that followed it would be fetching from a private network.
            {
                "address": "0x1431cf1924654df027d9d7184a9e721b42a10ce4",
                "name": "wow",
                "image": "initials:W",
                "imageURL": "http://10.132.0.5:8080/ipfs/initials:W"
            },
            // No picture at all, which is the common case.
            { "address": "0x472244761299916b1a5271fbb070b49632ef078a", "name": "AFF", "image": "" }
        ] } }
    });
    let channels = market_channels_from_directory_payload(&answered).unwrap();
    assert_eq!(channels.len(), 3);
    assert_eq!(
        channels[0].image_cid,
        "QmYtisnG1wCaUCAGp3hi2xKKeaTzMFhvxyFf1crWaTyoRH"
    );
    // The sentinel is not a CID, and neither is the private-network URL that
    // came with it. This channel keeps its glyph.
    assert_eq!(channels[1].image_cid, "");
    assert_eq!(channels[2].image_cid, "");

    // Nothing that is not a CID may reach the fetch, whatever it looks like.
    for refused in [
        "",
        "initials:W",
        "thumbnail:1789921246918.jpg",
        "http://10.132.0.5:8080/ipfs/QmYtisnG1wCaUCAGp3hi2xKKeaTzMFhvxyFf1crWaTyoRH",
        "https://example.invalid/image.png",
        "ipfs://QmYtisnG1wCaUCAGp3hi2xKKeaTzMFhvxyFf1crWaTyoRH",
        "QmYtisnG1wCaUCAGp3hi2xKKeaTzMFhvxyFf1crWaTyoRH/../../etc/passwd",
        "../../etc/passwd",
        "Qm0OIl",
        "Qmshort",
    ] {
        let payload = json!({
            "data": { "result": { "data": [
                { "address": "0x472244761299916b1a5271fbb070b49632ef078a", "image": refused }
            ] } }
        });
        let channels = market_channels_from_directory_payload(&payload).unwrap();
        assert!(
            channels[0].image_cid.is_empty(),
            "a channel picture must not be fetched from {refused:?}"
        );
    }

    // Both CID spellings are accepted.
    for accepted in [
        "QmYtisnG1wCaUCAGp3hi2xKKeaTzMFhvxyFf1crWaTyoRH",
        "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi",
    ] {
        let payload = json!({
            "data": { "result": { "data": [
                { "address": "0x472244761299916b1a5271fbb070b49632ef078a", "image": accepted }
            ] } }
        });
        let channels = market_channels_from_directory_payload(&payload).unwrap();
        assert_eq!(channels[0].image_cid, accepted);
    }
}

/// A CID is what reaches the page, and only a CID.
///
/// This reverses an earlier decision. The first version resolved pictures by
/// channel so that a capsule could never name what this Home fetched. That
/// meant a second content path existing for one surface, while `/ipfs/:cid`
/// already fetches CID content from the local node and caches it -- and
/// Explore's covers would have needed the same thing again.
///
/// So the page is handed the CID and asks that route for it. What matters is
/// what never reaches the page: the index's own URL fields, which point at a
/// private address and at someone else's thumbnail service.
#[test]
fn test_market_directory_hands_the_page_a_cid_and_never_a_url() {
    let answered = json!({
        "data": { "result": { "data": [{
            "address": "0x948d0561c6111046bca46ba20b8c04b20fdbd2e3",
            "name": "REV 1",
            "image": "initials:R",
            "imageURL": "http://10.132.0.5:8080/ipfs/initials:R",
            "coverImage": "QmYtisnG1wCaUCAGp3hi2xKKeaTzMFhvxyFf1crWaTyoRH",
            "coverImageURL": "thumbnail:1789921246918.jpg"
        }] } }
    });
    let channels = market_channels_from_directory_payload(&answered).unwrap();
    let serialized = serde_json::to_string(&channels[0]).unwrap();
    assert!(
        serialized.contains("\"imageCid\":\"QmYtisnG1wCaUCAGp3hi2xKKeaTzMFhvxyFf1crWaTyoRH\""),
        "{serialized}"
    );
    assert!(
        !serialized.contains("10.132.0.5")
            && !serialized.contains("thumbnail:")
            && !serialized.contains("initials:"),
        "no directory URL or sentinel may reach the page: {serialized}"
    );
}

/// The index answers in its own dialect, and every value is converted before
/// a capsule sees it.
///
/// The row below is a real answer from the configured index, unedited. Each
/// difference it carries is one a surface would otherwise have to know about.
#[test]
fn test_market_catalog_converts_the_index_dialect() {
    let payload = json!({
        "data": { "result": { "total": 116, "data": [{
            "__typename": "ProtectedAsset",
            "contractAddress": "0x1431CF1924654df027d9d7184a9e721b42a10ce4",
            "hexTokenID": "0x0ba7651293c700df2c365f38e2c11a657378c9dce9d4481df9f81b88cfab2946",
            "name": "Testing",
            "contentType": null,
            "tokenURI": "ipfs://Qmci4hRgVsUg2oN254FrnG1TBCPXwbkHc2v3KKDUHSxXYi/metadata.json",
            "price": 0.1,
            "paymentToken": "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913",
            "priceInUSD": null,
            "views": 7,
            "createdAt": 1_790_138_251_000_u64,
            "metadata": {
                "kid": "27df70c564295e2fbc1967719ffdb12e",
                "media": { "uri": "ipfs://Qma6zsq5rQXK1dwtF6xvFSGNvVY8q5yGGUugH3bVTst5m8", "contentType": "video" }
            },
            "operative": {
                "address": "0x1aa4dd2cb9c9b784eaccedf5c679fd267cab1033",
                "opType": 2,
                "contentId": "27df70c564295e2fbc1967719ffdb12e",
                "access": { "listings": [] }
            }
        }] } }
    });
    let usdc = vec![(
        "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913".to_string(),
        6u8,
    )];
    let items = market_catalog_from_payload(&payload, &usdc).unwrap();
    assert_eq!(items.len(), 1);
    let item = &items[0];
    // Addresses are lowercased, whatever case the index used.
    assert_eq!(item.ledger, "0x1431cf1924654df027d9d7184a9e721b42a10ce4");
    // A price in token units becomes base units, exactly: 0.1 USDC is 100000.
    assert_eq!(item.price, "100000");
    // Milliseconds become seconds.
    assert_eq!(item.published_at, 1_790_138_251);
    // The content access id gains the `0x` this Home writes it with.
    assert_eq!(item.content_access_id, "0x27df70c564295e2fbc1967719ffdb12e");
    // The token URI names a document; what this Home fetches is its directory.
    assert_eq!(
        item.metadata_cid,
        "Qmci4hRgVsUg2oN254FrnG1TBCPXwbkHc2v3KKDUHSxXYi"
    );
    assert_eq!(
        item.content_cid,
        "Qma6zsq5rQXK1dwtF6xvFSGNvVY8q5yGGUugH3bVTst5m8"
    );
    assert_eq!(item.content_category, "video");
    assert_eq!(item.views, 7);
    assert_eq!(item.op_type, 2);
}

/// A price whose scale this Home cannot know is not shown as a price.
#[test]
fn test_market_catalog_refuses_a_price_it_cannot_scale() {
    let row = |price: serde_json::Value, token: &str| {
        json!({ "data": { "result": { "data": [{
            "contractAddress": "0x1431cf1924654df027d9d7184a9e721b42a10ce4",
            "hexTokenID": "0x7",
            "paymentToken": token,
            "price": price,
            "metadata": { "kid": "27df70c564295e2fbc1967719ffdb12e" }
        }] } } })
    };
    let usdc = vec![(
        "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913".to_string(),
        6u8,
    )];
    let usdc_address = "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913";

    // A token missing from this Home's own list has unknown decimals, so its
    // price is not converted into a number that would look authoritative.
    let unknown = market_catalog_from_payload(
        &row(json!(0.1), "0x1111111111111111111111111111111111111111"),
        &usdc,
    )
    .unwrap();
    assert_eq!(unknown[0].price, "");
    assert_eq!(unknown[0].access_state, "price_unavailable");

    // More precision than the token has is refused rather than rounded:
    // rounding a price is changing it.
    let too_precise =
        market_catalog_from_payload(&row(json!(0.123_456_789), usdc_address), &usdc).unwrap();
    assert_eq!(too_precise[0].price, "");
    assert_eq!(too_precise[0].access_state, "price_unavailable");

    // Whole numbers, strings and zero all convert exactly.
    for (given, expected) in [
        (json!(1), "1000000"),
        (json!("2.5"), "2500000"),
        (json!(0.000001), "1"),
        (json!(0), "0"),
    ] {
        let items = market_catalog_from_payload(&row(given.clone(), usdc_address), &usdc).unwrap();
        assert_eq!(items[0].price, expected, "price {given}");
        assert_eq!(items[0].access_state, "available", "price {given}");
    }
}

/// A row this Home could not act on is dropped rather than drawn as a card
/// whose buttons cannot do what they say. So is one the index has withdrawn.
/// A row with no content id yet is kept (D4, STAB-03): the card's own
/// listing read proves the item by ledger and token.
#[test]
fn test_market_catalog_drops_what_it_cannot_use() {
    let usdc = vec![(
        "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913".to_string(),
        6u8,
    )];
    let payload = json!({ "data": { "result": { "data": [
        // No ledger.
        { "hexTokenID": "0x7", "metadata": { "kid": "27df70c564295e2fbc1967719ffdb12e" } },
        // No token.
        { "contractAddress": "0x1431cf1924654df027d9d7184a9e721b42a10ce4",
          "metadata": { "kid": "27df70c564295e2fbc1967719ffdb12e" } },
        // No content id yet: kept.
        { "contractAddress": "0x1431cf1924654df027d9d7184a9e721b42a10ce4", "hexTokenID": "0x7" },
        // Withdrawn by the index.
        { "contractAddress": "0x1431cf1924654df027d9d7184a9e721b42a10ce4", "hexTokenID": "0x8",
          "unpublished": true, "metadata": { "kid": "27df70c564295e2fbc1967719ffdb12e" } },
        // Usable.
        { "contractAddress": "0x1431cf1924654df027d9d7184a9e721b42a10ce4", "hexTokenID": "0x9",
          "metadata": { "kid": "27df70c564295e2fbc1967719ffdb12e" } }
    ] } } });
    let items = market_catalog_from_payload(&payload, &usdc).unwrap();
    let kept: Vec<(&str, &str)> = items
        .iter()
        .map(|item| (item.token_id.as_str(), item.content_access_id.as_str()))
        .collect();
    assert_eq!(
        kept,
        vec![("0x7", ""), ("0x9", "0x27df70c564295e2fbc1967719ffdb12e")]
    );
}

/// The index refuses a query without `type` and `filterby` -- with a 422, not
/// an empty answer -- so both are sent, and `variant` narrows it to the
/// assets this Home can do anything with.
#[test]
fn test_market_catalog_query_satisfies_the_index_validator() {
    let input = market_catalog_query_input();
    assert_eq!(input["type"], "single");
    assert_eq!(input["variant"], "drm");
    assert!(input["filterby"].is_array());
    assert!(MARKET_CATALOG_QUERY.contains("fetchNFTItems"));
    for field in [
        "hexTokenID",
        "tokenURI",
        "kid",
        "opType",
        "views",
        "createdAt",
    ] {
        assert!(
            MARKET_CATALOG_QUERY.contains(field),
            "catalog needs {field}"
        );
    }
}

/// Exponent notation is written out rather than multiplied, so no step of a
/// price passes through a float.
#[test]
fn test_market_catalog_expands_exponent_prices() {
    let usdc = vec![(
        "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913".to_string(),
        6u8,
    )];
    let row = |price: &str| {
        json!({ "data": { "result": { "data": [{
            "contractAddress": "0x1431cf1924654df027d9d7184a9e721b42a10ce4",
            "hexTokenID": "0x7",
            "paymentToken": "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913",
            "price": price,
            "metadata": { "kid": "27df70c564295e2fbc1967719ffdb12e" }
        }] } } })
    };
    for (given, expected) in [
        ("1e-6", "1"),
        ("1E-6", "1"),
        ("1.5e-5", "15"),
        ("2e1", "20000000"),
        ("1.5e3", "1500000000"),
    ] {
        let items = market_catalog_from_payload(&row(given), &usdc).unwrap();
        assert_eq!(items[0].price, expected, "price {given}");
    }
    // A ninth decimal place cannot be expressed in a six-decimal token.
    let items = market_catalog_from_payload(&row("1e-9"), &usdc).unwrap();
    assert_eq!(items[0].price, "");
    assert_eq!(items[0].access_state, "price_unavailable");
}

/// A short text can name a number with a billion digits. It is no price, and
/// Home does not write it out. The largest price of a chain still reads.
#[test]
fn test_market_catalog_writes_out_no_endless_price() {
    let usdc = "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913";
    let read = |price: &str, listed: bool| {
        let mut row = json!({
            "contractAddress": "0x1431cf1924654df027d9d7184a9e721b42a10ce4",
            "hexTokenID": "0x7", "paymentToken": usdc
        });
        if listed {
            let one = json!({ "price": price, "quantity": 1, "payToken": usdc });
            row["operative"] = json!({ "access": { "listings": [one] } });
        } else {
            row["price"] = json!(price);
        }
        let payload = json!({ "data": { "result": { "data": [row] } } });
        market_catalog_from_payload(&payload, &[(usdc.to_string(), 6u8)])
            .unwrap()
            .remove(0)
    };
    // The small ones come first, so a Home without the bound fails there.
    for price in [
        "1e79",
        "1e100",
        "1e1000000000",
        "1e-1000000000",
        "1e2147483647",
        "1e-2147483648",
    ] {
        for listed in [true, false] {
            let item = read(price, listed);
            assert_eq!(item.price, "", "{price} {listed}");
            assert_eq!(item.access_state, "price_unavailable", "{price} {listed}");
        }
    }
    assert_eq!(
        read("1.157e77", true).price,
        format!("1157{}", "0".repeat(74))
    );
}

/// A page is as long as it was asked for, whatever the index sends.
#[test]
fn test_directory_takes_no_more_rows_than_it_asked_for() {
    let rows = |field: &str, count: u32| {
        let row = |number: u32| json!({ field: format!("0x{number:040x}"), "hexTokenID": "0x7" });
        let rows: Vec<_> = (1..=count).map(row).collect();
        json!({ "data": { "result": { "data": rows } } })
    };
    let page = MARKET_CATALOG_PAGE_LIMIT;
    let items = market_catalog_from_payload(&rows("contractAddress", page + 1), &[]).unwrap();
    assert_eq!(items.len(), page as usize);
    let page = MARKET_CHANNELS_PAGE_LIMIT;
    let channels = market_channels_from_directory_payload(&rows("address", page + 1)).unwrap();
    assert_eq!(channels.len(), page as usize);
    let page = CREATOR_CHANNELS_PAGE_LIMIT;
    let channels = creator_channels_from_directory_payload(&rows("address", page + 1)).unwrap();
    assert_eq!(channels.len(), page as usize);
}

/// An item is something to buy until this Home holds a listing for it, and
/// the join that decides is made on the names the chain uses.
#[test]
fn test_market_catalog_item_is_buyable_until_this_home_holds_it() {
    let usdc = vec![(
        "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913".to_string(),
        6u8,
    )];
    let payload = json!({ "data": { "result": { "data": [{
        "contractAddress": "0x1431cf1924654df027d9d7184a9e721b42a10ce4",
        "hexTokenID": "0x9",
        "paymentToken": "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913",
        "price": "1.25",
        "metadata": { "kid": "27df70c564295e2fbc1967719ffdb12e" }
    }] } } });
    let item = &market_catalog_from_payload(&payload, &usdc).unwrap()[0];
    assert_eq!(item.access_state, "available");
    // No listing of this Home's own, so nothing to open and nothing to name.
    assert!(item.mint_id.is_empty());
    // And the mint id stays out of the answer entirely rather than arriving
    // as an empty string a surface would have to test for.
    let serialized = serde_json::to_string(item).unwrap();
    assert!(!serialized.contains("mintId"), "{serialized}");
    assert!(
        serialized.contains("\"accessState\":\"available\""),
        "{serialized}"
    );
}

/// STAB-04 (J2-F1). The shelf leaves Granted and Asset listings out, so for a
/// channel-granted or bought copy the catalog row is the page's only record of
/// it: the join names the held mint's kind, which decides its viewer, in the
/// same two words the shelf row uses.
#[test]
fn stab_04_the_catalog_join_names_the_kind_of_a_held_mint() {
    use crate::protected_content_config::tests::{owner_only_dir, safe_ancestor_tempdir};
    let temp = safe_ancestor_tempdir();
    let data_dir = temp.path().join("home");
    owner_only_dir(&data_dir);
    owner_only_dir(&data_dir.join("protected-content"));
    let principal = "person:local:stab-04-viewer";
    let record = crate::protected_content_runtime::tests::runtime_custody_listing_record_for_test(
        elastos_protected_content_contracts::Digest32::new([0x04; 32]),
        principal,
        "Film",
        1,
    );
    crate::protected_content_runtime::persist_runtime_custody_listing(&data_dir, &record).unwrap();
    let held = |token_id: &str| MarketCatalogItem {
        ledger: record.package.ledger.clone(),
        token_id: token_id.to_string(),
        operative: String::new(),
        seller_address: String::new(),
        content_access_id: "27df70c564295e2fbc1967719ffdb12e".to_string(),
        content_cid: String::new(),
        metadata_cid: String::new(),
        display_name: "Film".to_string(),
        content_category: "video".to_string(),
        price: "0".to_string(),
        pay_token: String::new(),
        quantity: 1,
        op_type: 1,
        views: 0,
        published_at: 1,
        mint_id: String::new(),
        content_kind: String::new(),
        access_state: "available".to_string(),
    };
    let mut items = vec![held(&record.package.token_id), held("0x9")];
    mark_held_market_catalog_items(
        &data_dir,
        principal,
        Some(record.package.chain_namespace.as_str()),
        &mut items,
    );
    assert_eq!(
        items[0].mint_id, record.package.mint_id,
        "precondition: held"
    );
    assert_eq!(items[0].content_kind, "media");
    let serialized = serde_json::to_value(&items[0]).unwrap();
    assert_eq!(serialized["contentKind"], "media", "{serialized}");
    // Somebody else here can buy it under that mint, and that goes by the
    // terms of its listing. The row names them, whatever the index says.
    let mut theirs = vec![held(&record.package.token_id), held("0x9")];
    theirs[0].price = "77".to_string();
    theirs[1].price = "77".to_string();
    mark_held_market_catalog_items(
        &data_dir,
        "person:local:stab-04-buyer",
        Some(record.package.chain_namespace.as_str()),
        &mut theirs,
    );
    let row = &theirs[0];
    assert_eq!(
        (&row.mint_id, row.access_state.as_str()),
        (&record.package.mint_id, "available")
    );
    assert_eq!(
        (&*row.price, &row.pay_token, &row.seller_address),
        (
            "5",
            &record.package.pay_token,
            &record.package.seller_address
        )
    );
    assert_eq!(theirs[1].price, "77");
    // An item this Home holds nothing for names no kind at all.
    assert!(items[1].content_kind.is_empty());
    let serialized = serde_json::to_string(&items[1]).unwrap();
    assert!(!serialized.contains("contentKind"), "{serialized}");
}

/// Rows and errors arrive together, and the rows are still rows.
///
/// The live index answers a sixty-item page with sixty assets and eighteen
/// complaints -- `Cannot return null for non-nullable field
/// LedgerTokenMetadata.image` -- one per asset whose metadata has no image.
/// Reading `errors` first threw away every good row with the bad ones, and
/// Explore showed nothing while the index was answering perfectly well.
#[test]
fn test_directory_keeps_rows_that_arrived_with_complaints() {
    let payload = json!({
        "errors": [
            { "message": "Cannot return null for non-nullable field LedgerTokenMetadata.image.",
              "path": ["result", "data", 1, "metadata", "image"] }
        ],
        "data": { "result": { "total": 2, "data": [
            { "address": "0x0ebac909d31ef0074495e752c0cf4ea49ba13c41", "name": "Answered" },
            { "address": "0x56d2d76a8e3a1c9551efe1201e15b517f77cb9b0", "name": "Complained about" }
        ] } }
    });
    let channels = market_channels_from_directory_payload(&payload).unwrap();
    assert_eq!(
        channels.len(),
        2,
        "a complaint about one row is not an answer about the rest"
    );

    // A refusal is still a refusal: no rows at all, and the reason is kept.
    let refused = json!({
        "errors": [{ "message": "Field \"access\" is not defined by type \"ChannelQueryInput\"." }],
        "data": { "result": null }
    });
    let err = market_channels_from_directory_payload(&refused).unwrap_err();
    assert!(err.to_string().contains("not defined by type"), "{err}");

    // And an answer that is neither rows nor errors is neither.
    let empty = json!({ "data": { "result": null } });
    assert!(market_channels_from_directory_payload(&empty).is_err());
}

/// How a GraphQL answer is read is decided in one place, for every surface
/// that asks this index anything.
///
/// The rule it holds: when `data` carries rows, those rows are used even if
/// `errors` came with them, and the complaints go to the log rather than to a
/// person or to nowhere. A surface that read the payload itself would be free
/// to get that wrong again -- which cost an afternoon when it happened once,
/// because the shelf was empty while the index was answering perfectly well.
#[test]
fn test_only_one_place_reads_a_graphql_answer() {
    let api = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api");
    let mut readers = Vec::new();
    let mut askers = Vec::new();
    for entry in std::fs::read_dir(&api).expect("api sources") {
        let path = entry.expect("api entry").path();
        if path.extension().and_then(|value| value.to_str()) != Some("rs") {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_string();
        let source = std::fs::read_to_string(&path).unwrap_or_default();
        if source.contains(r#"get("errors")"#) {
            readers.push(name.clone());
        }
        if source.contains(".post_graphql(") {
            askers.push(name);
        }
    }
    readers.sort();
    assert_eq!(
        readers,
        vec!["gateway_onchain_directory.rs".to_string()],
        "a GraphQL answer is read in one place; these read it themselves: {readers:?}"
    );
    // And everyone who asks goes through that place to read the answer.
    assert!(
        !askers.is_empty(),
        "no surface asks the index anything, which cannot be right"
    );
    let shared = std::fs::read_to_string(api.join("gateway_onchain_directory.rs")).unwrap();
    assert!(
        shared.contains("directory answered with rows and complaints; the rows are used"),
        "the shared reader must keep the rows and log the complaints"
    );
}

/// `gateway_catalog_service` is not compiled on every system. A test that
/// calls it, and the function that only it calls, are left out with it, or
/// Home and its tests do not compile there.
#[test]
fn test_what_needs_the_catalog_service_is_compiled_only_with_it() {
    let gate = r#"#[cfg(any(target_os = "macos", target_os = "linux"))]"#;
    let other = r#"#[cfg(any(target_os = "linux", target_os = "macos"))]"#;
    let api = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api");
    let mut files = vec![api.join("gateway_marketplace_directory.rs")];
    let tests = std::fs::read_dir(api.join("gateway_tests")).unwrap();
    files.extend(tests.map(|entry| entry.unwrap().path()));
    files.retain(|path| path.extension().is_some_and(|kind| kind == "rs"));
    let mut found = 0;
    for path in files {
        let source = std::fs::read_to_string(&path).unwrap();
        // One piece for each function, with what stands above it.
        for item in source.split("\n}\n") {
            if item.contains("gateway_catalog_service::")
                || item.contains("fn market_purchases_without_a_copy(")
            {
                found += 1;
                let gated = item.contains(gate) || item.contains(other);
                assert!(gated, "{}: {item}", path.display());
            }
        }
    }
    assert!(found > 5, "only {found} callers were found");
}

/// The index states a price in two different scales, and they must not be
/// treated as one.
///
/// Live rows, unedited: an item's headline `price` is in token units while
/// its listing's `price` is already in base units. Scaling both multiplied
/// every listed asset by a million and put `$200000` on a twenty-cent card.
#[test]
fn test_market_catalog_reads_each_price_in_its_own_scale() {
    let usdc = vec![(
        "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913".to_string(),
        6u8,
    )];
    let row = |listings: serde_json::Value, headline: serde_json::Value| {
        json!({ "data": { "result": { "data": [{
            "contractAddress": "0x1431cf1924654df027d9d7184a9e721b42a10ce4",
            "hexTokenID": "0x7",
            "paymentToken": "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913",
            "price": headline,
            "metadata": { "kid": "27df70c564295e2fbc1967719ffdb12e" },
            "operative": { "access": { "listings": listings } }
        }] } } })
    };
    // A listing's price is base units already: 0.2 USDC is 200000, and 200000
    // is what must come out -- not 200000000000.
    let listed = json!([{ "price": 200000, "quantity": 10, "payToken": "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913" }]);
    let items = market_catalog_from_payload(&row(listed, json!(0.2)), &usdc).unwrap();
    assert_eq!(items[0].price, "200000");
    assert_eq!(items[0].quantity, 10);

    // With no listing, the headline price is in token units and is scaled.
    let items = market_catalog_from_payload(&row(json!([]), json!(0.2)), &usdc).unwrap();
    assert_eq!(items[0].price, "200000");

    // A listing price with a fraction is not base units, whatever it claims.
    // It is not read at the wrong scale; the item's headline price answers
    // instead, which is in a scale this Home does know how to read.
    let odd = json!([{ "price": 0.2, "quantity": 1, "payToken": "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913" }]);
    let items = market_catalog_from_payload(&row(odd, json!(0.2)), &usdc).unwrap();
    assert_eq!(items[0].price, "200000");

    // And when neither can be read, the card shows no price rather than a
    // number arrived at by guessing.
    let items = market_catalog_from_payload(&row(json!([]), json!("not a price")), &usdc).unwrap();
    assert_eq!(items[0].price, "");
    assert_eq!(items[0].access_state, "price_unavailable");
}

/// A card is about an offer that stands: the first seller with a copy left,
/// and a price in the coin that it was named in.
#[test]
fn test_market_catalog_takes_one_live_listing_with_its_own_coin() {
    let usdc = "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913";
    let eth = "0x0000000000000000000000000000000000000000";
    let coins = vec![(usdc.to_string(), 6u8), (eth.to_string(), 18u8)];
    let (first, second) = (
        "0x00000000000000000000000000000000000000a1",
        "0x00000000000000000000000000000000000000a2",
    );
    let read = |listings: serde_json::Value| {
        let payload = json!({ "data": { "result": { "data": [{
            "contractAddress": "0x1431cf1924654df027d9d7184a9e721b42a10ce4",
            "hexTokenID": "0x7",
            "paymentToken": eth,
            "price": 0.5,
            "operative": { "access": { "listings": listings } }
        }] } } });
        market_catalog_from_payload(&payload, &coins)
            .unwrap()
            .remove(0)
    };
    let sold_out = json!({ "seller": first, "price": 200000, "quantity": 0, "payToken": usdc });
    let live = json!({ "seller": second, "price": 300000, "quantity": 3, "payToken": usdc });
    let item = read(json!([sold_out.clone(), live]));
    assert_eq!((item.quantity, &*item.seller_address), (3, second));
    assert_eq!((&*item.price, &*item.pay_token), ("300000", usdc));
    // Nobody has one left, and the card says that.
    let item = read(json!([sold_out]));
    assert_eq!((item.quantity, &*item.seller_address), (0, first));
    assert_eq!((&*item.price, &*item.pay_token), ("200000", usdc));

    // A price or a coin that cannot be read: both come from the headline.
    let headline = ("500000000000000000", eth);
    for (price, coin) in [
        (json!(0.2), json!(usdc)),
        (json!(200000), serde_json::Value::Null),
    ] {
        let one = json!({ "seller": first, "price": price, "quantity": 1, "payToken": coin });
        let item = read(json!([one]));
        assert_eq!((&*item.price, &*item.pay_token), headline, "{one}");
    }
}

/// What the directory test server does with one accepted connection.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) enum DirectoryReply {
    /// Accept and never answer: the request times out, as the first catalog
    /// read after a page load did on the installed Home (R49).
    Stall,
    /// Answer with this HTTP status and JSON body.
    Answer(u16, &'static str),
}

/// A local GraphQL endpoint answering each accepted connection in turn, and
/// how many connections it accepted.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) async fn spawn_directory_server(
    replies: Vec<DirectoryReply>,
) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let accepted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = accepted.clone();
    tokio::spawn(async move {
        let mut replies = replies.into_iter();
        let mut held = Vec::new();
        while let Ok((mut stream, _)) = listener.accept().await {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let Some(DirectoryReply::Answer(status, body)) = replies.next() else {
                held.push(stream);
                continue;
            };
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let read = stream.read(&mut buf).await.unwrap_or(0);
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..read]);
                let text = String::from_utf8_lossy(&request).to_string();
                if let Some(end) = text.find("\r\n\r\n") {
                    let length = text[..end]
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if request.len() >= end + 4 + length {
                        break;
                    }
                }
            }
            let response = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
        }
    });
    (format!("http://{addr}/graphql"), accepted)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn short_directory_timeouts() -> OnchainDirectoryTimeouts {
    OnchainDirectoryTimeouts {
        connect: std::time::Duration::from_millis(250),
        total: std::time::Duration::from_millis(400),
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
const DIRECTORY_CATALOG_ANSWER: &str = r#"{"data":{"result":{"total":0,"data":[]}}}"#;

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn approved_market_directory() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    MARKET_DIRECTORY
        .store_policy(dir.path(), "principal-directory-test", 1)
        .unwrap();
    crate::carrier_www::set_policy(dir.path(), true, Some(vec!["127.0.0.1".into()])).unwrap();
    dir
}

/// The owner allowed a name. What it leads to is looked at when a page asks:
/// only a public address is asked.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn test_page_reads_ask_a_listed_name_only_at_a_public_address() {
    let dir = approved_market_directory();
    crate::carrier_www::set_policy(dir.path(), true, Some(vec!["prices.example".into()])).unwrap();
    crate::tls_provider::TEST_LOOKUP.set(|name| {
        assert_eq!(name, "prices.example");
        Ok(vec!["127.0.0.1:0".parse().unwrap()])
    });
    let here = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://prices.example:{}/",
        here.local_addr().unwrap().port()
    );
    let limits = OnchainDirectoryTimeouts::DEFAULT;
    let prices = fetch_wallet_prices_at(dir.path(), 1, &url).await;
    let catalog = fetch_market_catalog_at(dir.path(), &[], &url, limits).await;
    crate::tls_provider::TEST_LOOKUP.set(crate::named_addresses::system_lookup);
    for error in [
        prices.map(drop).unwrap_err(),
        catalog.map(drop).unwrap_err(),
    ] {
        let error = format!("{error:#}");
        assert!(
            error.contains("does not lead to a public address"),
            "{error}"
        );
    }
    let asked = tokio::time::timeout(std::time::Duration::from_millis(200), here.accept());
    assert!(asked.await.is_err(), "this computer was asked");
}

/// Prices and the directory follow no redirect, and a request in progress ends
/// when the owner removes its address.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn test_page_reads_follow_no_redirect_and_end_with_the_permission() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = approved_market_directory();
    let allow = |hosts: Vec<String>| {
        crate::carrier_www::set_policy(dir.path(), true, Some(hosts)).unwrap();
    };
    let elsewhere = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let moved = format!(
        "HTTP/1.1 307 Moved\r\nLocation: http://{}/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        elsewhere.local_addr().unwrap()
    );
    for prices in [true, false] {
        for redirect in [true, false] {
            allow(vec!["127.0.0.1".into()]);
            let source = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/", source.local_addr().unwrap());
            let ask = async {
                if prices {
                    let answer = fetch_wallet_prices_at(dir.path(), 1, &url).await;
                    answer.map(|_| ()).unwrap_err().to_string()
                } else {
                    let limits = OnchainDirectoryTimeouts::DEFAULT;
                    let answer = fetch_market_catalog_at(dir.path(), &[], &url, limits).await;
                    answer.map(|_| ()).unwrap_err().to_string()
                }
            };
            let serve = async {
                let (mut open, _) = source.accept().await.unwrap();
                let _ = open.read(&mut [0; 4096]).await.unwrap();
                if redirect {
                    open.write_all(moved.as_bytes()).await.unwrap();
                } else {
                    allow(vec![]);
                    while open.read(&mut [0; 4096]).await.is_ok_and(|n| n > 0) {}
                }
            };
            let both = async { tokio::join!(ask, serve) };
            let limit = std::time::Duration::from_secs(3);
            let (error, ()) = tokio::time::timeout(limit, both)
                .await
                .expect("ends at once");
            let expected = if redirect {
                "307"
            } else {
                "does not allow web access"
            };
            assert!(error.contains(expected), "{prices} {redirect}: {error}");
        }
    }
    let nobody = std::time::Duration::from_millis(100);
    assert!(tokio::time::timeout(nobody, elsewhere.accept())
        .await
        .is_err());
}

/// An approved source is still asked only at an address on the owner's web
/// access list.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn test_directory_needs_its_address_on_the_web_access_list() {
    let (endpoint, accepted) =
        spawn_directory_server(vec![DirectoryReply::Answer(200, DIRECTORY_CATALOG_ANSWER)]).await;
    let dir = approved_market_directory();
    crate::carrier_www::set_policy(dir.path(), true, Some(vec!["other.example".into()])).unwrap();
    let ask = || fetch_market_catalog_at(dir.path(), &[], &endpoint, short_directory_timeouts());
    let error = ask().await.expect_err("the address is not on the list");
    assert!(error
        .to_string()
        .contains("does not allow web access to 127.0.0.1"));
    assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 0);
    crate::carrier_www::set_policy(dir.path(), true, Some(vec!["127.0.0.1".into()])).unwrap();
    ask().await.expect("the owner allowed the address");
    assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// Prices need one yes: their address on the owner's web access list.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn test_wallet_prices_need_only_their_address_on_the_web_access_list() {
    let answer = r#"{"bitcoin":{"usd":67800.12,"usd_24h_change":1.84}}"#;
    let (endpoint, accepted) =
        spawn_directory_server(vec![DirectoryReply::Answer(200, answer)]).await;
    let dir = tempfile::tempdir().unwrap();
    let ask = || fetch_wallet_prices_at(dir.path(), 1, &endpoint);
    for list in [None, Some("other.example")] {
        if let Some(host) = list {
            crate::carrier_www::set_policy(dir.path(), true, Some(vec![host.into()])).unwrap();
        }
        let error = ask().await.map(drop).expect_err("not on the list");
        let error = error.to_string();
        assert!(
            error.contains("does not allow web access to 127.0.0.1"),
            "{error}"
        );
    }
    assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 0);
    crate::carrier_www::set_policy(dir.path(), true, Some(vec!["127.0.0.1".into()])).unwrap();
    let prices = ask().await.expect("the owner allowed the address");
    assert_eq!(prices["BTC"].usd, 67800.12);
    assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// R49: a read whose first request dies in transport -- here it times out,
/// as the first catalog read after a page load did -- is asked once more with
/// a fresh client, and the second answer is the catalog.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn test_directory_retries_once_after_a_transport_error() {
    let (endpoint, accepted) = spawn_directory_server(vec![
        DirectoryReply::Stall,
        DirectoryReply::Answer(200, DIRECTORY_CATALOG_ANSWER),
    ])
    .await;
    let dir = approved_market_directory();
    let items = fetch_market_catalog_at(dir.path(), &[], &endpoint, short_directory_timeouts())
        .await
        .expect("the retry answers");
    assert!(items.is_empty());
    assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 2);
}

/// Explore is empty for as long as the index needs. A page that only opens
/// again gets the last list for five minutes, by the clock and by the time that
/// Home counts itself; whoever refreshes is answered by the index.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn test_a_page_that_opens_again_gets_the_kept_market() {
    let env = super::listing_object::ListingEnv::new(
        super::listing_object::ListingChainFixture {
            mint_source_unavailable: true,
            ..Default::default()
        },
        Default::default(),
    )
    .await;
    let dir = env.state.data_dir.clone();
    MARKET_DIRECTORY
        .store_policy(&dir, "principal-directory-test", 1)
        .unwrap();
    let index = MARKET_DIRECTORY.endpoint();
    let read = async |path: &str| {
        let request = test_browser_request("localhost:61180", "null")
            .uri(path)
            .header("x-elastos-home-token", &env.token)
            .body(Body::empty());
        let answer = env.app.clone().oneshot(request.unwrap()).await.unwrap();
        let body = axum::body::to_bytes(answer.into_body(), usize::MAX).await;
        serde_json::from_slice::<serde_json::Value>(&body.unwrap()).unwrap()
    };
    let host = url::Url::parse(&index)
        .unwrap()
        .host_str()
        .unwrap()
        .to_owned();
    let allow = |host: &str| {
        crate::carrier_www::set_policy(&dir, true, Some(vec![host.into()])).unwrap();
    };
    allow(&host);
    let now = now_ts();
    let ledger = "0x1431cf1924654df027d9d7184a9e721b42a10ce4";
    let row = json!({ "contractAddress": ledger, "hexTokenID": "0x7" });
    let row = json!({ "data": { "result": { "data": [row] } } });
    let one = market_catalog_from_payload(&row, &[]).unwrap();
    keep_market_catalog(&dir, &[], &index, DirectoryRead::now(now - 60), &one);
    let kept = |now| kept_market_catalog(&dir, &[], &index, now);
    let coin = [("0xc0".to_string(), 6)];
    assert!(kept(now + 240).is_some());
    assert!(kept(now + 241).is_none(), "older than five minutes");
    assert!(kept(now - 61).is_none(), "the clock was put back");
    assert!(kept_market_catalog(&dir, &coin, &index, now).is_none());
    assert!(kept_market_catalog(&dir, &[], "https://other.example", now).is_none());
    let old = DirectoryRead {
        as_of: now,
        at: std::time::Instant::now() - std::time::Duration::from_secs(302),
    };
    assert!(!old.is_recent(now), "the clock stood still");

    let answer = read("/api/apps/marketplace/items?kept=1").await;
    assert_eq!(answer["items"][0]["ledger"], ledger, "{answer}");
    assert_eq!(answer["asOf"], now - 60);
    // The page counts on from here, so its list does not get five minutes more.
    let age = answer["ageSecs"].as_u64().unwrap_or_default();
    assert!((60..120).contains(&age), "{answer}");
    // Home's service gives an app the same, and only what it asks for.
    let who = &env.authority;
    let person = HomeLaunchTokenContext::for_test(
        who.principal_id.clone(),
        who.session_id.clone(),
        Some(who.proof_binding_id.clone()),
        who.grant_id.clone(),
        crate::auth::PrincipalKind::Human,
    );
    let service =
        |asked| super::gateway_catalog_service::answer(&env.state, &person, "items", asked, None);
    let told = service(json!({"kept": true})).await.unwrap();
    assert_eq!(told["items"][0]["ledger"], ledger, "{told}");
    let age = told["age"].as_u64().unwrap_or_default();
    assert!((60..120).contains(&age), "{told}");
    // The owner took the address of the index away. A new read fails before it
    // leaves, and nobody sees what an earlier one brought.
    allow("other.example");
    assert!(kept(now).is_none(), "the address is not allowed any more");
    let answer = read("/api/apps/marketplace/items?kept=1").await;
    assert_eq!(answer["items"], json!([]), "{answer}");
    let answer = read("/api/apps/marketplace/items").await;
    assert_eq!(answer["unavailable"], true, "{answer}");
    let told = service(json!({})).await;
    assert!(told.is_err() || told.unwrap()["items"] == json!([]));
    // A read that failed took nothing away.
    allow(&host);
    assert!(kept(now).is_some());
    // A read that began earlier and ends later does not replace it.
    keep_market_catalog(&dir, &[], &index, old, &[]);
    assert_eq!(kept(now).unwrap().1.len(), 1);
    std::fs::remove_file(MARKET_DIRECTORY.policy_path(&dir).unwrap()).unwrap();
    assert!(kept(now).is_none(), "the approval is gone");
}

/// R49: two transport failures in a row are the catalog's existing
/// unavailable answer -- no items, a note, and no approval asked for -- and
/// never a third request. A connection refused is a transport error too.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn test_directory_is_unavailable_after_two_transport_errors() {
    let (endpoint, accepted) =
        spawn_directory_server(vec![DirectoryReply::Stall, DirectoryReply::Stall]).await;
    let dir = approved_market_directory();
    let error = fetch_market_catalog_at(dir.path(), &[], &endpoint, short_directory_timeouts())
        .await
        .expect_err("two transport errors");
    assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 2);
    let note = error.to_string();
    let answer = market_catalog_unavailable_answer(
        7,
        MARKET_DIRECTORY.note_should_request_approval(&note),
        &note,
    );
    assert_eq!(
        answer,
        json!({
            "asOf": 7,
            "unavailable": true,
            "needsApproval": false,
            "items": [],
            "note": note,
            "finalityLagSecs": 0,
        })
    );

    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let refused = format!("http://{}/graphql", closed.local_addr().unwrap());
    drop(closed);
    assert!(
        fetch_market_catalog_at(dir.path(), &[], &refused, short_directory_timeouts())
            .await
            .is_err()
    );
}

/// R49: an HTTP answer is an answer. A 4xx or 5xx is reported as it came,
/// never asked again.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn test_directory_does_not_retry_an_http_error_status() {
    for status in [422u16, 503] {
        let (endpoint, accepted) = spawn_directory_server(vec![
            DirectoryReply::Answer(status, r#"{"errors":[{"message":"no"}]}"#),
            DirectoryReply::Answer(200, DIRECTORY_CATALOG_ANSWER),
        ])
        .await;
        let dir = approved_market_directory();
        let error = fetch_market_catalog_at(dir.path(), &[], &endpoint, short_directory_timeouts())
            .await
            .expect_err("an error status is not retried into a success");
        assert!(error.to_string().contains(&status.to_string()), "{error}");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}

/// Home reads an answer from outside only up to a bound, a good one and an
/// error alike, and says so instead of showing half a list.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn test_page_reads_end_at_a_bound() {
    let padded = |body: &str, length: usize| -> &'static str {
        let filled = body.to_owned() + &" ".repeat(length - body.len());
        Box::leak(filled.into_boxed_str())
    };
    let dir = approved_market_directory();
    let limits = OnchainDirectoryTimeouts::DEFAULT;
    let most = OUTSIDE_ANSWER_MAX_BYTES;
    for (status, length, said) in [
        (200, most, None),
        (200, most + 1, Some("more than Home reads")),
        (503, most + 1, Some("503")),
    ] {
        let body = padded(DIRECTORY_CATALOG_ANSWER, length);
        let (index, _) = spawn_directory_server(vec![DirectoryReply::Answer(status, body)]).await;
        let read = fetch_market_catalog_at(dir.path(), &[], &index, limits).await;
        let quote = padded(r#"{"bitcoin":{"usd":67800.12}}"#, length);
        let (prices, _) = spawn_directory_server(vec![DirectoryReply::Answer(status, quote)]).await;
        let quotes = fetch_wallet_prices_at(dir.path(), 1, &prices).await;
        let ends = [read.map(drop), quotes.map(drop)];
        for end in ends.map(|end| end.err().map(|error| error.to_string())) {
            match said {
                None => assert_eq!(end, None, "{status} {length}"),
                Some(said) => {
                    let end = end.expect("this answer is refused");
                    assert!(end.contains(said) && end.len() < 1_000, "{status}: {end}");
                }
            }
        }
    }
}

#[test]
fn test_directory_truncates_and_sanitizes_http_error_bodies() {
    let body = format!("first line\n{}\u{7}hidden-tail", "é".repeat(400));
    let detail = bounded_http_error_body(&body);
    assert_eq!(detail.chars().count(), 256);
    assert!(detail.starts_with("first line "));
    assert!(detail.ends_with('…'));
    assert!(!detail.contains(char::is_control));
    assert!(!detail.contains("hidden-tail"));
}

/// R49: each request is bounded by a connect timeout of its own, apart from
/// the whole request's, and at most two requests are made.
#[test]
fn test_directory_timeouts_separate_connect_from_total() {
    assert_eq!(
        OnchainDirectoryTimeouts::DEFAULT.connect,
        std::time::Duration::from_secs(4)
    );
    assert_eq!(
        OnchainDirectoryTimeouts::DEFAULT.total,
        std::time::Duration::from_secs(20)
    );
}

#[test]
fn a_balance_below_the_price_is_told_apart_from_one_that_covers_it() {
    assert_eq!(market_balance_below_price("0x0", "0x186a0"), Some(true));
    assert_eq!(
        market_balance_below_price("0x186a0", "0x186a0"),
        Some(false)
    );
    assert_eq!(
        market_balance_below_price("0x000186a1", "0x186a0"),
        Some(false)
    );
    assert_eq!(
        market_balance_below_price("0x186A0", "0x0186a1"),
        Some(true)
    );
    assert_eq!(
        market_balance_below_price("0x1000000", "0xffffff"),
        Some(false)
    );
    // Not a quantity: no verdict, so nothing is refused on it.
    assert_eq!(market_balance_below_price("0x", "0x1"), None);
    assert_eq!(market_balance_below_price("12", "0x1"), None);
    assert_eq!(market_balance_below_price("0xzz", "0x1"), None);
}

/// The page keeps no finality lag of its own: it reads Runtime's from the
/// catalog answer, whether the index answered or not.
#[test]
fn test_catalog_answer_carries_runtime_finality_lag() {
    assert_eq!(
        market_catalog_items_answer(9, &[]),
        json!({
            "asOf": 9,
            "unavailable": false,
            "needsApproval": false,
            "items": [],
            "finalityLagSecs": 0,
        })
    );
    assert_eq!(
        market_catalog_unavailable_answer(9, true, "x")["finalityLagSecs"],
        json!(0)
    );
}
