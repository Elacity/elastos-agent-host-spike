use super::*;
use crate::api::auth_gateway;
use serde_json::{json, Value};

const HOME_WALLET_CONNECTOR_REQUEST_SCHEMA: &str =
    "elastos.home.wallet-connector.effect.request/v1";
const HOME_WALLET_CONNECTOR_RESULT_SCHEMA: &str = "elastos.home.wallet-connector.effect.result/v1";
const INJECTED_WALLET_CONNECTOR_IDS: &[&str] =
    &[WALLET_METAMASK_CAPSULE_ID, WALLET_UNISAT_CAPSULE_ID];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HomeWalletConnectorAuthorityRequest {
    schema: String,
    connector_id: String,
    connector_token: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HomeWalletConnectorEvmChallengeRequest {
    schema: String,
    connector_id: String,
    connector_token: String,
    address: String,
    chain_id: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HomeWalletConnectorEvmVerifyRequest {
    schema: String,
    connector_id: String,
    connector_token: String,
    message: String,
    signature: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HomeWalletConnectorBitcoinChallengeRequest {
    schema: String,
    connector_id: String,
    connector_token: String,
    address: String,
    network: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HomeWalletConnectorBitcoinVerifyRequest {
    schema: String,
    connector_id: String,
    connector_token: String,
    message: String,
    signature: String,
    signature_type: String,
    #[serde(default)]
    public_key: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HomeWalletConnectorApprovalCompleteRequest {
    #[serde(default)]
    declined: bool,
    #[serde(default)]
    not_asked: bool,
    schema: String,
    connector_id: String,
    connector_token: String,
    payload_hash: String,
    #[serde(default)]
    signature: Option<String>,
    #[serde(default)]
    signature_type: Option<String>,
    #[serde(default)]
    public_key: Option<String>,
    signer: String,
    #[serde(default)]
    transaction_hash: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct HomeWalletConnectorHandoff {
    schema: String,
    request_id: String,
    intent: String,
    payload_hash: String,
    signer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    signature_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transaction: Option<HomeWalletConnectorTransaction>,
    status: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct HomeWalletConnectorTransaction {
    from: String,
    to: String,
    value: String,
    data: String,
    gas: String,
    #[serde(rename = "gasPrice")]
    gas_price: String,
    nonce: String,
    #[serde(rename = "chainId")]
    chain_id: String,
}

struct HomeWalletConnectorAuthority {
    context: HomeLaunchTokenContext,
    wallet: RuntimeWalletAuthority,
}

pub(super) async fn home_wallet_connector_evm_link_challenge(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<HomeWalletConnectorEvmChallengeRequest>,
) -> Response {
    let authority = match require_home_wallet_connector_authority(
        &state,
        &headers,
        &input.schema,
        &input.connector_id,
        &input.connector_token,
        WALLET_METAMASK_CAPSULE_ID,
    )
    .await
    {
        Ok(authority) => authority,
        Err(err) => return home_wallet_connector_authority_error_response(err),
    };
    let link = match auth_gateway::verified_wallet_link_context(
        &state,
        &input.connector_id,
        authority.wallet,
    )
    .await
    {
        Ok(link) => link,
        Err(err) => return home_wallet_connector_authority_error_response(err),
    };
    match auth_gateway::evm_challenge_for_wallet_link(
        &state,
        &headers,
        auth_gateway::EvmChallengeRequest {
            address: input.address,
            chain_id: input.chain_id,
        },
        link,
    )
    .await
    {
        Ok(challenge) => Json(json!({
            "schema": HOME_WALLET_CONNECTOR_RESULT_SCHEMA,
            "action": "evm_link_challenge",
            "connector_id": input.connector_id,
            "challenge": challenge,
        }))
        .into_response(),
        Err(err) => auth_gateway::auth_error_response(err),
    }
}

pub(super) async fn home_wallet_connector_evm_link_verify(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<HomeWalletConnectorEvmVerifyRequest>,
) -> Response {
    let authority = match require_home_wallet_connector_authority(
        &state,
        &headers,
        &input.schema,
        &input.connector_id,
        &input.connector_token,
        WALLET_METAMASK_CAPSULE_ID,
    )
    .await
    {
        Ok(authority) => authority,
        Err(err) => return home_wallet_connector_authority_error_response(err),
    };
    let link = match auth_gateway::verified_wallet_link_context(
        &state,
        &input.connector_id,
        authority.wallet,
    )
    .await
    {
        Ok(link) => link,
        Err(err) => return home_wallet_connector_authority_error_response(err),
    };
    match auth_gateway::evm_verify_for_wallet_link(
        &state,
        auth_gateway::EvmVerifyRequest {
            wallet_peer_name: None,
            message: input.message,
            signature: input.signature,
        },
        link,
    )
    .await
    {
        Ok(_) => Json(json!({
            "schema": HOME_WALLET_CONNECTOR_RESULT_SCHEMA,
            "action": "evm_link_complete",
            "connector_id": input.connector_id,
            "status": "linked",
        }))
        .into_response(),
        Err(err) => auth_gateway::auth_error_response(err),
    }
}

pub(super) async fn home_wallet_connector_bitcoin_link_challenge(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<HomeWalletConnectorBitcoinChallengeRequest>,
) -> Response {
    let authority = match require_home_wallet_connector_authority(
        &state,
        &headers,
        &input.schema,
        &input.connector_id,
        &input.connector_token,
        WALLET_UNISAT_CAPSULE_ID,
    )
    .await
    {
        Ok(authority) => authority,
        Err(err) => return home_wallet_connector_authority_error_response(err),
    };
    let link = match auth_gateway::verified_wallet_link_context(
        &state,
        &input.connector_id,
        authority.wallet,
    )
    .await
    {
        Ok(link) => link,
        Err(err) => return home_wallet_connector_authority_error_response(err),
    };
    match auth_gateway::btc_challenge_for_wallet_link(
        &state,
        &headers,
        auth_gateway::BtcChallengeRequest {
            address: input.address,
            network: input.network,
        },
        link,
    )
    .await
    {
        Ok(challenge) => Json(json!({
            "schema": HOME_WALLET_CONNECTOR_RESULT_SCHEMA,
            "action": "bitcoin_link_challenge",
            "connector_id": input.connector_id,
            "challenge": challenge,
        }))
        .into_response(),
        Err(err) => auth_gateway::auth_error_response(err),
    }
}

pub(super) async fn home_wallet_connector_bitcoin_link_verify(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<HomeWalletConnectorBitcoinVerifyRequest>,
) -> Response {
    let authority = match require_home_wallet_connector_authority(
        &state,
        &headers,
        &input.schema,
        &input.connector_id,
        &input.connector_token,
        WALLET_UNISAT_CAPSULE_ID,
    )
    .await
    {
        Ok(authority) => authority,
        Err(err) => return home_wallet_connector_authority_error_response(err),
    };
    let link = match auth_gateway::verified_wallet_link_context(
        &state,
        &input.connector_id,
        authority.wallet,
    )
    .await
    {
        Ok(link) => link,
        Err(err) => return home_wallet_connector_authority_error_response(err),
    };
    match auth_gateway::btc_verify_for_wallet_link(
        &state,
        auth_gateway::BtcVerifyRequest {
            message: input.message,
            signature: input.signature,
            signature_type: Some(input.signature_type),
            public_key: input.public_key,
        },
        link,
    )
    .await
    {
        Ok(_) => Json(json!({
            "schema": HOME_WALLET_CONNECTOR_RESULT_SCHEMA,
            "action": "bitcoin_link_complete",
            "connector_id": input.connector_id,
            "status": "linked",
        }))
        .into_response(),
        Err(err) => auth_gateway::auth_error_response(err),
    }
}

// A pending challenge becomes None only after explicit confirmation.
type ConsentKey = (PathBuf, String, String);
type Consents = std::collections::HashMap<ConsentKey, (u64, String, Option<String>)>;
fn consents() -> std::sync::MutexGuard<'static, Consents> {
    static MAP: OnceLock<std::sync::Mutex<Consents>> = OnceLock::new();
    let lock = MAP.get_or_init(Default::default);
    let mut map = lock.lock().unwrap_or_else(|e| e.into_inner());
    let now = now_ts();
    map.retain(|_, (expires, ..)| *expires > now);
    map
}

pub(super) fn consent_key(dir: &FsPath, auth: &RuntimeWalletAuthority, id: &str) -> ConsentKey {
    let owner = auth.verified_context().principal_id();
    (dir.into(), owner.into(), id.into())
}

fn consent_full(map: &Consents, key: &ConsentKey) -> bool {
    !map.contains_key(key) && map.keys().filter(|k| k.0 == key.0 && k.1 == key.1).count() >= 64
}

#[test]
fn consent_limit_is_per_person_and_allows_confirmation_at_capacity() {
    let key = |owner: &str, n: u32| (PathBuf::new(), owner.to_owned(), n.to_string());
    let mut map = Consents::new();
    for n in 0..64 {
        map.insert(key("a", n), (u64::MAX, String::new(), None));
    }
    assert!(consent_full(&map, &key("a", 64)));
    assert!(!consent_full(&map, &key("a", 0)));
    assert!(!consent_full(&map, &key("b", 64)));
}

pub(super) fn clear_tx_consent(dir: &FsPath, auth: &RuntimeWalletAuthority, id: &str) {
    consents().remove(&consent_key(dir, auth, id));
}

/// Whether the person confirmed exactly this payment in Home. Nothing is used up.
fn is_consented(map: &Consents, key: &ConsentKey, binding: &str) -> bool {
    matches!(map.get(key), Some((_, saved, None)) if saved == binding)
}

/// What a request asks for, and whether the person confirmed it as it is now.
/// Home looks at this before it asks the other wallet for its address. The
/// handover checks it all once more, and uses the confirmation up.
async fn look_before_handoff(
    state: &GatewayState,
    authority: &HomeWalletConnectorAuthority,
    connector_id: &str,
    request_id: &str,
) -> anyhow::Result<Value> {
    let request = pending_wallet_approval_request(state, &authority.wallet, request_id).await?;
    anyhow::ensure!(request.connector_id.as_deref() == Some(connector_id));
    let mut confirmed = true;
    if connector_id == WALLET_METAMASK_CAPSULE_ID && request.intent == "transaction_intent" {
        let review = checked_tx_review(state, &authority.wallet, request_id).await?;
        let key = consent_key(&state.data_dir, &authority.wallet, request_id);
        confirmed = is_consented(&consents(), &key, &review.binding);
    }
    Ok(json!({"intent": request.intent, "confirmed": confirmed}))
}

pub(super) fn take_tx_consent(key: ConsentKey, binding: &str) -> bool {
    let mut map = consents();
    if !is_consented(&map, &key, binding) {
        return false;
    }
    map.remove(&key);
    true
}

fn private_review(view: Value) -> Response {
    ([(CACHE_CONTROL, "private, no-store")], Json(view)).into_response()
}

pub(super) async fn wallet_app_approval_review(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, StatusCode> {
    let wallet = require_wallet_app_launch_authority(&state.data_dir, &headers)
        .map_err(|_| StatusCode::FORBIDDEN)?;
    let review = checked_tx_review(&state, &wallet, &id)
        .await
        .map_err(|_| StatusCode::CONFLICT)?;
    Ok(private_review(review.view))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReviewInput {
    wallet_token: String,
    payload_hash: String,
    review_id: Option<String>,
}

pub(super) async fn home_tx_review<const CONFIRM: bool>(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<ReviewInput>,
) -> Result<Response, StatusCode> {
    let auth =
        require_paired_wallet_authority(&state, &headers, WALLET_CAPSULE_ID, &input.wallet_token)
            .map_err(|_| StatusCode::FORBIDDEN)?;
    tx_consent::<CONFIRM>(
        &state,
        &auth.wallet,
        &id,
        &input.payload_hash,
        input.review_id,
    )
    .await
    .map(private_review)
}

/// Shows a payment that another wallet signs, or takes the person's yes to
/// exactly the shown one. `review_id` ties the two together.
pub(super) async fn tx_consent<const CONFIRM: bool>(
    state: &GatewayState,
    wallet: &RuntimeWalletAuthority,
    id: &str,
    payload_hash: &str,
    review_id: Option<String>,
) -> Result<Value, StatusCode> {
    let CheckedTxReview { view, binding, .. } = checked_tx_review(state, wallet, id)
        .await
        .map_err(|_| StatusCode::CONFLICT)?;
    let key = consent_key(&state.data_dir, wallet, id);
    let mut map = consents();
    let expires = view["expires_at"].as_u64().ok_or(StatusCode::CONFLICT)?;
    let expected = (expires, binding.clone(), review_id);
    if view["payload_hash"] != payload_hash
        || CONFIRM && (expected.2.is_none() || map.get(&key) != Some(&expected))
        || consent_full(&map, &key)
    {
        return Err(StatusCode::CONFLICT);
    }
    let challenge = (!CONFIRM).then(gateway_home_token::uuid_like_token);
    map.insert(key, (expires, binding, challenge.clone()));
    Ok(json!({"review":view,"review_id":challenge}))
}

pub(super) async fn home_wallet_connector_approval_handoff<const CHECK: bool>(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(request_id): Path<String>,
    Json(input): Json<HomeWalletConnectorAuthorityRequest>,
) -> Response {
    if let Err(err) = validate_home_wallet_connector_request_id(&request_id) {
        return home_wallet_connector_request_error_response(err);
    }
    let authority = match require_home_wallet_connector_authority(
        &state,
        &headers,
        &input.schema,
        &input.connector_id,
        &input.connector_token,
        input.connector_id.as_str(),
    )
    .await
    {
        Ok(authority) => authority,
        Err(err) => return home_wallet_connector_authority_error_response(err),
    };
    if CHECK {
        return look_before_handoff(&state, &authority, &input.connector_id, &request_id)
            .await
            .map_or_else(|_| StatusCode::CONFLICT.into_response(), private_review);
    }
    match approve_external_wallet_request(
        &state,
        &state.data_dir,
        &authority.context,
        &authority.wallet,
        &request_id,
        "Approved through trusted Home injected-wallet host",
        &input.connector_id,
    )
    .await
    {
        Ok(outcome) => {
            let Some(handoff) = outcome.handoff else {
                return system_error_response(anyhow::anyhow!(
                    "Wallet connector handoff is unavailable"
                ));
            };
            let handoff = match serde_json::from_value::<HomeWalletConnectorHandoff>(handoff)
                .and_then(|handoff| {
                    validate_home_wallet_connector_handoff(
                        &handoff,
                        &request_id,
                        &input.connector_id,
                    )
                    .map(|_| handoff)
                    .map_err(serde::de::Error::custom)
                }) {
                Ok(handoff) => handoff,
                Err(err) => {
                    return system_error_response(anyhow::anyhow!(
                        "Wallet connector returned an invalid typed handoff: {err}"
                    ));
                }
            };
            let chains: Vec<_> = match &handoff.transaction {
                Some(tx) => payment_chain(&state, &tx.chain_id)
                    .await
                    .into_iter()
                    .collect(),
                None => home_add_chain_descriptors().to_vec(),
            };
            Json(json!({
                "schema": HOME_WALLET_CONNECTOR_RESULT_SCHEMA,
                "action": "approval_handoff",
                "connector_id": input.connector_id,
                "request_id": request_id,
                "handoff": handoff,
                "evm_chains": chains,
            }))
            .into_response()
        }
        Err(err) => system_error_response(err),
    }
}

// An empty list still lets a wallet switch to a chain it already knows.
#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn payment_chain(state: &GatewayState, id: &str) -> Option<Value> {
    let (network, chain_id) = match u64::from_str_radix(id.strip_prefix("0x")?, 16).ok()? {
        20 => ("esc-mainnet", "0x14"),
        8453 => ("base-mainnet", "0x2105"),
        _ => return None,
    };
    let request = json!({
        "op": crate::chain_web_access::ADDRESSES_OP, "network": network, "wallet_chain": true
    });
    let registry = state.provider_registry.as_ref()?;
    let answer = registry.send_raw("chain", &request).await.ok()?;
    if answer["status"] != "ok" {
        return None;
    }
    let rpc = answer["data"]["public_rpc"].as_str()?;
    home_add_chain_descriptors()
        .into_iter()
        .find(|chain| chain["chainId"] == chain_id && chain["rpcUrls"][0] == rpc)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
async fn payment_chain(_state: &GatewayState, _id: &str) -> Option<Value> {
    None
}

// Only trusted Home supplies RPC addresses to wallet_addEthereumChain.
fn home_add_chain_descriptors() -> [serde_json::Value; 2] {
    let mut chains = wallet_connector_evm_chains();
    for chain in &mut chains {
        let url = match chain["chainId"].as_str() {
            Some("0x14") => WALLET_ESC_RPC,
            Some("0x2105") => WALLET_BASE_RPC,
            _ => continue,
        };
        chain["rpcUrls"] = json!([url]);
    }
    chains
}

pub(super) async fn home_wallet_connector_approval_complete(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(request_id): Path<String>,
    Json(input): Json<HomeWalletConnectorApprovalCompleteRequest>,
) -> Response {
    if let Err(err) = validate_home_wallet_connector_request_id(&request_id) {
        return home_wallet_connector_request_error_response(err);
    }
    let authority = match require_home_wallet_connector_authority(
        &state,
        &headers,
        &input.schema,
        &input.connector_id,
        &input.connector_token,
        input.connector_id.as_str(),
    )
    .await
    {
        Ok(authority) => authority,
        Err(err) => return home_wallet_connector_authority_error_response(err),
    };
    match complete_external_wallet_approval(
        &state,
        &authority.context,
        &authority.wallet,
        &request_id,
        WalletApprovalCompleteRequest {
            declined: input.declined,
            not_asked: input.not_asked,
            payload_hash: input.payload_hash,
            signature: input.signature,
            signature_type: input.signature_type,
            public_key: input.public_key,
            signer: input.signer,
            transaction_hash: input.transaction_hash,
        },
        &input.connector_id,
        "External wallet effect completed through trusted Home injected-wallet host",
    )
    .await
    {
        Ok(_) => Json(json!({
            "schema": HOME_WALLET_CONNECTOR_RESULT_SCHEMA,
            "action": "approval_complete",
            "connector_id": input.connector_id,
            "request_id": request_id,
            "status": if input.declined { "rejected" } else { "completed" },
        }))
        .into_response(),
        Err(err) => system_error_response(err),
    }
}

async fn require_home_wallet_connector_authority(
    state: &GatewayState,
    headers: &HeaderMap,
    schema: &str,
    connector_id: &str,
    connector_token: &str,
    expected_connector_id: &str,
) -> anyhow::Result<HomeWalletConnectorAuthority> {
    if schema != HOME_WALLET_CONNECTOR_REQUEST_SCHEMA {
        anyhow::bail!("unsupported Home wallet-connector request schema");
    }
    if connector_id != expected_connector_id
        || !INJECTED_WALLET_CONNECTOR_IDS.contains(&connector_id)
    {
        anyhow::bail!("Home wallet-connector actor mismatch");
    }
    ensure_wallet_connector_configured_async(&state.data_dir, connector_id).await?;

    require_paired_wallet_authority(state, headers, connector_id, connector_token)
}

fn require_paired_wallet_authority(
    state: &GatewayState,
    headers: &HeaderMap,
    connector_id: &str,
    connector_token: &str,
) -> anyhow::Result<HomeWalletConnectorAuthority> {
    let home = require_home_runtime_wallet_authority(&state.data_dir, headers)?;
    let connector_launch =
        require_carried_home_launch_token(&state.data_dir, connector_token, &[connector_id])?;
    if connector_launch.launch_context.selected_resource != connector_id
        || connector_launch.launch_context.executable_actor != connector_id
        || connector_launch.launch_context.authority_actor != HOME_CAPSULE_ID
    {
        anyhow::bail!("Home wallet-connector launch context mismatch");
    }
    let wallet = runtime_wallet_authority(&state.data_dir, &connector_launch)?;
    let home_context = home.verified_context();
    let connector_context = wallet.verified_context();
    if home_context.principal_id() != connector_context.principal_id()
        || home_context.session_id() != connector_context.session_id()
        || home_context.proof_binding_id() != connector_context.proof_binding_id()
        || home_context.grant_id() != connector_context.grant_id()
        || connector_context.proof_binding_id().is_none()
        || connector_context.actor() != connector_id
    {
        anyhow::bail!("Home and wallet-connector launch authority mismatch");
    }

    Ok(HomeWalletConnectorAuthority {
        context: wallet.home_launch_context(),
        wallet,
    })
}

fn validate_home_wallet_connector_request_id(request_id: &str) -> anyhow::Result<()> {
    if request_id.is_empty() || request_id.len() > 256 || request_id.chars().any(char::is_control) {
        anyhow::bail!("invalid wallet approval request ID");
    }
    Ok(())
}

fn home_wallet_connector_authority_error_response(err: anyhow::Error) -> Response {
    (StatusCode::FORBIDDEN, err.to_string()).into_response()
}

fn home_wallet_connector_request_error_response(err: anyhow::Error) -> Response {
    (StatusCode::BAD_REQUEST, err.to_string()).into_response()
}

fn validate_home_wallet_connector_handoff(
    handoff: &HomeWalletConnectorHandoff,
    request_id: &str,
    connector_id: &str,
) -> anyhow::Result<()> {
    if handoff.schema != "elastos.wallet.webconnect_handoff/v1"
        || handoff.request_id != request_id
        || handoff.intent.is_empty()
        || handoff.intent.len() > 128
        || handoff.intent.chars().any(char::is_control)
        || handoff.payload_hash.len() != 66
        || !handoff.payload_hash.starts_with("0x")
        || !handoff.payload_hash[2..]
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
        || handoff.signer.is_empty()
        || handoff.signer.len() > 256
        || handoff.signer.chars().any(char::is_control)
    {
        anyhow::bail!("Wallet connector handoff binding is invalid");
    }

    match connector_id {
        WALLET_METAMASK_CAPSULE_ID if handoff.intent == "bitcoin_bip322_proof" => {
            anyhow::bail!("MetaMask handoff cannot carry a Bitcoin approval")
        }
        WALLET_UNISAT_CAPSULE_ID if handoff.intent != "bitcoin_bip322_proof" => {
            anyhow::bail!("UniSat handoff must carry a Bitcoin approval")
        }
        WALLET_METAMASK_CAPSULE_ID if handoff.intent == "transaction_intent" => {
            if handoff.status != "awaiting_wallet_transaction"
                || handoff.transaction.is_none()
                || handoff.message.is_some()
                || handoff.signature_type.is_some()
            {
                anyhow::bail!("Wallet connector transaction handoff is invalid");
            }
        }
        WALLET_METAMASK_CAPSULE_ID => {
            if handoff.status != "awaiting_wallet_signature"
                || handoff.transaction.is_some()
                || handoff.message.is_none()
                || handoff.signature_type.as_deref() != Some("personal_sign")
            {
                anyhow::bail!("Wallet connector signature handoff is invalid");
            }
        }
        WALLET_UNISAT_CAPSULE_ID => {
            if handoff.status != "awaiting_wallet_signature"
                || handoff.transaction.is_some()
                || handoff.message.is_none()
                || !matches!(
                    handoff.signature_type.as_deref(),
                    Some("bip322_simple" | "ecdsa")
                )
            {
                anyhow::bail!("Wallet connector Bitcoin handoff is invalid");
            }
        }
        _ => anyhow::bail!("unknown injected-wallet connector"),
    }
    Ok(())
}

#[test]
fn home_add_chain_descriptors_keep_rpc_urls() {
    assert_eq!(
        json!(home_add_chain_descriptors()),
        json!([
            {
                "chainId": "0x14",
                "chainName": "Elastos Smart Chain",
                "nativeCurrency": {"name": "ELA", "symbol": "ELA", "decimals": 18},
                "rpcUrls": ["https://api.elastos.io/esc"]
            },
            {
                "chainId": "0x2105",
                "chainName": "Base",
                "nativeCurrency": {"name": "Ether", "symbol": "ETH", "decimals": 18},
                "rpcUrls": ["https://mainnet.base.org"]
            }
        ])
    );
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[tokio::test]
async fn payment_chain_requires_a_public_route_and_the_owners_permission() {
    use crate::carrier_www::{recent_refusals, set_policy};
    use crate::chain_web_access::{OwnerAllowedChain, ADDRESSES_OP};
    use elastos_runtime::provider::bridge::ProviderBridge;

    let home = tempfile::tempdir().unwrap();
    let mut state = gateway_tests::test_state(home.path());
    let registry_for = async |base: &str| {
        let registry = Arc::new(ProviderRegistry::new());
        let bridge = ProviderBridge::from_io(tokio::io::empty(), tokio::io::sink());
        let mut chain = OwnerAllowedChain::new(Arc::new(bridge), home.path(), None);
        chain.test_routes = [
            (
                "esc-mainnet".into(),
                vec!["https://api.elastos.io/esc".into()],
            ),
            ("base-mainnet".into(), vec![base.into()]),
        ]
        .into();
        registry
            .register_sub_provider("chain", Arc::new(chain))
            .await
            .unwrap();
        registry
    };
    let registry = registry_for("https://mainnet.base.org").await;
    state.provider_registry = Some(registry.clone());
    let base = json!({"op":ADDRESSES_OP, "network":"base-mainnet", "wallet_chain":true});
    let public = async || registry.send_raw("chain", &base).await.unwrap();
    let empty = json!({"status":"ok", "data":{"public_rpc":null}});
    for (enabled, hosts) in [(false, None), (true, Some(vec!["api.elastos.io".into()]))] {
        set_policy(home.path(), enabled, hosts).unwrap();
        assert_eq!(public().await, empty);
        assert_eq!(payment_chain(&state, "0x2105").await, None);
        assert!(recent_refusals(home.path()).is_empty());
    }
    let [esc, base_chain] = home_add_chain_descriptors();
    assert_eq!(payment_chain(&state, "0x14").await, Some(esc));
    set_policy(home.path(), true, Some(vec!["mainnet.base.org".into()])).unwrap();
    assert_eq!(payment_chain(&state, "0x2105").await, Some(base_chain));
    assert_eq!(payment_chain(&state, "0x14").await, None);
    assert_eq!(payment_chain(&state, "0x1").await, None);

    // Even on an allowed host, the operator's path belongs to the helper.
    let overridden = registry_for("https://mainnet.base.org/operator").await;
    assert_eq!(overridden.send_raw("chain", &base).await.unwrap(), empty);
    state.provider_registry = Some(overridden);
    assert_eq!(payment_chain(&state, "0x2105").await, None);
}
