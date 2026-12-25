//! Wallet-owned native send flow and chain-provider broadcast helpers.

use super::*;

/// A payment that Home prepared and Wallet showed. Home keeps it in memory for
/// a short time, once per person and sign-in, and signs only this one.
struct ShownPayment {
    review_hash: String,
    account_id: String,
    chain_namespace: String,
    to: String,
    amount: String,
    intent: serde_json::Value,
    expires_at: u64,
}

const SHOWN_PAYMENT_TTL_SECS: u64 = 5 * 60;

type ShownPaymentKey = (std::path::PathBuf, String, String);
static SHOWN_PAYMENTS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<ShownPaymentKey, ShownPayment>>,
> = std::sync::OnceLock::new();

fn shown_payment_key(state: &GatewayState, authority: &RuntimeWalletAuthority) -> ShownPaymentKey {
    let context = authority.verified_context();
    (
        state.data_dir.clone(),
        context.principal_id().to_string(),
        context.session_id().to_string(),
    )
}

fn shown_payments(
) -> std::sync::MutexGuard<'static, std::collections::HashMap<ShownPaymentKey, ShownPayment>> {
    SHOWN_PAYMENTS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

/// What a restart of Home does to the payments it keeps in memory.
#[cfg(all(test, unix))]
pub(in crate::api::gateway) fn forget_shown_payments(data_dir: &FsPath) {
    shown_payments().retain(|(home, ..), _| home != data_dir);
}

/// Takes the payment that was shown, when it is the one this request names.
fn take_shown_payment(
    key: &ShownPaymentKey,
    input: &WalletSendTransactionRequest,
) -> Option<serde_json::Value> {
    let mut payments = shown_payments();
    // Another window's answer does not take away what this one shows.
    let named = payments.get(key).is_some_and(|shown| {
        input.review_hash.as_deref() == Some(shown.review_hash.as_str())
            && shown.expires_at > now_ts()
            && shown.account_id == input.account_id
            && shown.chain_namespace == input.chain_namespace
            && shown.to == input.to
            && shown.amount == input.amount
    });
    named
        .then(|| payments.remove(key))
        .flatten()
        .map(|shown| shown.intent)
}

/// Prepares the payment and gives back all that would be signed.
pub(in crate::api::gateway) async fn wallet_app_send_review(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<WalletSendReviewRequest>,
) -> Response {
    let authority = match require_wallet_app_launch_authority(&state.data_dir, &headers) {
        Ok(authority) => authority,
        Err(err) => return system_error_response(err),
    };
    match wallet_send_review(&state, &authority, input).await {
        Ok(review) => Json(review).into_response(),
        Err((status, message)) => (status, message).into_response(),
    }
}

async fn wallet_send_review(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    input: WalletSendReviewRequest,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let request = wallet_send_request(
        state,
        authority,
        (
            &input.account_id,
            &input.chain_namespace,
            &input.to,
            &input.amount,
        ),
        (String::new(), String::new()),
    )
    .await?;
    let (intent, funds) = gateway_transaction_effects::prepare_chain_transaction_with(
        state, &request, authority, true,
    )
    .await?;
    let unreadable = |_| {
        (
            StatusCode::BAD_GATEWAY,
            "Wallet cannot show this payment, so it cannot be sent.".to_string(),
        )
    };
    // The chain would refuse it after the signature. It gets no review hash and
    // is not kept, so nothing can sign it.
    if let Some(short) = missing_funds(&intent, funds.as_ref()).map_err(unreadable)? {
        return Ok(serde_json::json!({ "address": request.address, "short": short }));
    }
    let chain = intent["chain_id"].as_u64().unwrap_or_default();
    let transaction =
        gateway_transaction_effects::checked_tx_fields(&intent, chain, None).map_err(unreadable)?;
    let review = serde_json::json!({"kind": "payment", "transaction": transaction});
    let review_hash = format!(
        "0x{:x}",
        Sha256::digest(
            serde_json::to_vec(&serde_json::json!([input.account_id, review]))
                .map_err(|error| unreadable(error.into()))?
        )
    );
    let now = now_ts();
    let mut shown = shown_payments();
    shown.retain(|_, payment| payment.expires_at > now);
    shown.insert(
        shown_payment_key(state, authority),
        ShownPayment {
            review_hash: review_hash.clone(),
            account_id: input.account_id,
            chain_namespace: input.chain_namespace,
            to: input.to,
            amount: input.amount,
            intent,
            expires_at: now + SHOWN_PAYMENT_TTL_SECS,
        },
    );
    Ok(serde_json::json!({
        "address": request.address,
        "review": review,
        "review_hash": review_hash,
    }))
}

/// What an address has, the highest fee and the most it can send, when it
/// cannot pay both the amount and that fee.
fn missing_funds(
    intent: &serde_json::Value,
    funds: Option<&serde_json::Value>,
) -> anyhow::Result<Option<serde_json::Value>> {
    let quantity = |source: &serde_json::Value, field: &str| {
        let bytes = gateway_transaction_effects::exact_payload_quantity(source, field)?;
        // No coin has as many units as the cap.
        anyhow::Ok(bytes.iter().try_fold(0_u128, |sum, byte| {
            sum.checked_mul(256).map(|sum| sum + u128::from(*byte))
        }))
    };
    let funds = funds.ok_or_else(|| anyhow::anyhow!("the chain did not say what is there"))?;
    let balance = quantity(funds, "balance")?.unwrap_or(u128::MAX);
    let fee = quantity(intent, "gas_limit")?
        .zip(quantity(intent, "gas_price")?)
        .and_then(|(gas, price)| gas.checked_mul(price))
        .zip(quantity(funds, "data_fee")?)
        .and_then(|(gas, data)| gas.checked_add(data))
        .unwrap_or(u128::MAX);
    let most = balance.saturating_sub(fee);
    let short = quantity(intent, "value")?.is_none_or(|value| value > most);
    Ok(short.then(|| {
        serde_json::json!({
            "balance": format!("0x{balance:x}"),
            "highest_fee": format!("0x{fee:x}"),
            "most": format!("0x{most:x}"),
        })
    }))
}

pub(in crate::api::gateway) async fn wallet_app_send_transaction(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<WalletSendTransactionRequest>,
) -> Response {
    let launch =
        match require_home_launch_token_binding(&state.data_dir, &headers, &[WALLET_CAPSULE_ID]) {
            Ok(launch) => launch,
            Err(err) => return system_error_response(err),
        };
    let authority = match runtime_wallet_authority(&state.data_dir, &launch) {
        Ok(authority) => authority,
        Err(err) => return system_error_response(err),
    };
    let context = launch.context.clone();
    if input.review_hash.is_none() {
        return (
            StatusCode::BAD_REQUEST,
            "Reload Wallet and review the payment again.",
        )
            .into_response();
    }
    let step_up_request = serde_json::json!({
        "account_id": input.account_id,
        "chain_namespace": input.chain_namespace,
        "to": input.to,
        "amount": input.amount,
        "review_hash": input.review_hash,
    });
    let step_up = match consume_or_recover_passkey_step_up_effect(
        &state.data_dir,
        &input.step_up_token,
        &launch,
        180,
        "wallet.send",
        &step_up_request,
    ) {
        Ok(step_up) => step_up,
        Err(err) => return system_error_response(err),
    };
    let effect_id = match runtime_transaction_effect_id(
        NATIVE_TRANSACTION_SOURCE,
        &authority,
        &serde_json::json!({
            "step_up_id": step_up.step_up_id,
            "request_sha256": step_up.request_sha256,
        }),
    ) {
        Ok(effect_id) => effect_id,
        Err(err) => return system_error_response(err),
    };
    match wallet_send_transaction(&state, &context, &authority, &input, &effect_id, &step_up).await
    {
        Ok(payload) => Json(payload).into_response(),
        Err((status, message)) => (status, message).into_response(),
    }
}

/// Activity was opened: Home asks about the payments it could not confirm, and
/// the next read of the requests says what the chain answered.
pub(in crate::api::gateway) async fn wallet_app_activity_check(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let authority = match require_wallet_app_launch_authority(&state.data_dir, &headers) {
        Ok(authority) => authority,
        Err(err) => return system_error_response(err),
    };
    match ask_about_unconfirmed_payments(&state, &authority).await {
        Ok(()) => Json(serde_json::json!({
            "schema": "elastos.wallet.activity-check/v1",
        }))
        .into_response(),
        Err((status, message)) => (status, message).into_response(),
    }
}

pub(in crate::api::gateway) async fn wallet_send_transaction(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    authority: &RuntimeWalletAuthority,
    input: &WalletSendTransactionRequest,
    effect_id: &str,
    step_up: &PasskeyStepUpEffectIdentity,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let approval = if step_up.recovered {
        resume_runtime_native_transaction_approval(
            state,
            authority,
            effect_id,
            &step_up.step_up_id,
            &step_up.request_sha256,
        )
        .await?
    } else {
        let request = wallet_send_request(
            state,
            authority,
            (
                &input.account_id,
                &input.chain_namespace,
                &input.to,
                &input.amount,
            ),
            (effect_id.to_string(), step_up.request_sha256.clone()),
        )
        .await?;
        let shown = take_shown_payment(&shown_payment_key(state, authority), input).ok_or((
            StatusCode::BAD_REQUEST,
            "This payment is not the one Wallet showed. Review it again.".to_string(),
        ))?;
        ensure_runtime_transaction_approval_shown(state, authority, request, Some(shown)).await?
    };
    let completed = complete_runtime_transaction_effect(
        state,
        authority,
        RuntimeTransactionLookup::EffectId(&approval.effect_id),
        None,
        Some(RuntimeManagedTransactionApproval {
            context,
            reason: "Approved in Wallet send flow",
            capsule_id: WALLET_CAPSULE_ID,
        }),
    )
    .await;
    // Once the sending has begun, an error is not a "no". The chain is asked
    // once whether it knows the payment, and nothing is signed or sent again.
    // Only a number that went to another payment is a "no" here.
    let completion = match completed {
        Err(error) if sending_began(state, authority, &approval.effect_id) => {
            let effect = RuntimeTransactionLookup::EffectId(&approval.effect_id);
            match complete_runtime_transaction_effect(state, authority, effect, None, None).await {
                Ok(completion) => completion,
                Err(no) if no.1 == gateway_transaction_effects::TRANSACTION_NUMBER_USED => {
                    return Err(no);
                }
                Err(_) => {
                    tracing::warn!(
                        effect_id = %approval.effect_id,
                        error = %error.1,
                        "wallet send: the chain did not confirm a signed payment"
                    );
                    return Ok(unconfirmed_send(state, authority, &approval.effect_id));
                }
            }
        }
        completed => completed?,
    };
    Ok(serde_json::json!({
        "schema": "elastos.wallet.send-transaction-result/v1",
        "request_id": completion.approval_request_id,
        "transaction_hash": completion.transaction_hash,
        "approval_request": completion.approval_request,
        "signed_result": completion.signed_result,
        "receipt": completion.receipt,
        "completion_status": if completion.completion_pending { "pending" } else { "complete" },
        "completion_error": completion.completion_error,
    }))
}

/// The payment that the form asks for, from an account that can sign it here.
async fn wallet_send_request(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    (account_id, chain_namespace, to, amount): (&str, &str, &str, &str),
    (effect_id, request_sha256): (String, String),
) -> Result<RuntimeTransactionRequest, (StatusCode, String)> {
    let Some(network) = wallet_chain_namespace_network(chain_namespace) else {
        return Err((
            StatusCode::BAD_REQUEST,
            "Wallet send currently supports EVM accounts on ESC and Base".to_string(),
        ));
    };
    validate_wallet_evm_address(to, "to")?;
    validate_address_case(to)?;
    let value = native_amount_to_hex_quantity(amount, 18)?;
    let accounts = wallet_action_accounts(state, authority).await?;
    let Some(account) = accounts.accounts.iter().find(|account| {
        account.account_id == account_id
            && account.chain_namespace.starts_with("eip155:")
            && chain_namespace.starts_with("eip155:")
    }) else {
        return Err((
            StatusCode::BAD_REQUEST,
            "Wallet send account is not linked to this Runtime principal".to_string(),
        ));
    };
    if account.signing_status.as_deref() == Some("wallet_locked") {
        return Err(wallet_locked_conflict());
    }
    if !account.signing_available || !is_managed_wallet_proof_type(&account.proof_type) {
        return Err((
            StatusCode::BAD_REQUEST,
            "Wallet send currently requires a passkey-managed EVM account".to_string(),
        ));
    }
    validate_wallet_evm_address(&account.address, "from")?;
    Ok(RuntimeTransactionRequest {
        source: NATIVE_TRANSACTION_SOURCE,
        effect_id,
        request_sha256,
        account_id: account.account_id.clone(),
        address: account.address.clone(),
        chain_namespace: chain_namespace.to_string(),
        network: network.to_string(),
        to: to.to_string(),
        value,
        data: "0x".to_string(),
        approval_reason: format!("Wallet sends {amount} native units on {network}"),
        metadata: serde_json::json!({}),
    })
}

pub(in crate::api::gateway) fn wallet_chain_namespace_network(
    chain_namespace: &str,
) -> Option<&'static str> {
    match chain_namespace {
        "eip155:20" => Some("esc-mainnet"),
        "eip155:8453" => Some("base-mainnet"),
        _ => None,
    }
}

pub(in crate::api::gateway) fn validate_wallet_evm_address(
    address: &str,
    label: &str,
) -> Result<(), (StatusCode, String)> {
    let raw = address.strip_prefix("0x").ok_or_else(|| {
        (
            StatusCode::BAD_REQUEST,
            format!("{label} address must start with 0x"),
        )
    })?;
    if raw.len() != 40 || !raw.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("{label} address must be a 20-byte EVM address"),
        ));
    }
    Ok(())
}

/// Upper and lower case together in an address are a check against typing
/// errors. An address in one case alone carries no such check.
fn validate_address_case(address: &str) -> Result<(), (StatusCode, String)> {
    let digits = address.trim_start_matches("0x");
    let mixed = digits.contains(|digit: char| digit.is_ascii_lowercase())
        && digits.contains(|digit: char| digit.is_ascii_uppercase());
    if mixed && elastos_runtime::auth::checksum_evm_address(address).as_deref() != Ok(address) {
        return Err((
            StatusCode::BAD_REQUEST,
            "A letter or digit in this address may be wrong. Copy the address again.".to_string(),
        ));
    }
    Ok(())
}

pub(in crate::api::gateway) fn native_amount_to_hex_quantity(
    amount: &str,
    decimals: u32,
) -> Result<String, (StatusCode, String)> {
    let value = amount.trim();
    if value.is_empty() || value.starts_with('-') || value.starts_with('+') {
        return Err((
            StatusCode::BAD_REQUEST,
            "amount must be a positive decimal value".to_string(),
        ));
    }
    let parts = value.split('.').collect::<Vec<_>>();
    if parts.len() > 2 {
        return Err((
            StatusCode::BAD_REQUEST,
            "amount must be a decimal value".to_string(),
        ));
    }
    let whole = parts[0];
    let fraction = parts.get(1).copied().unwrap_or("");
    if (whole.is_empty() && fraction.is_empty())
        || !whole.chars().all(|ch| ch.is_ascii_digit())
        || !fraction.chars().all(|ch| ch.is_ascii_digit())
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Write the amount like 0.5".to_string(),
        ));
    }
    if fraction.len() > decimals as usize {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("amount supports at most {decimals} decimal places"),
        ));
    }
    let scale = 10_u128.checked_pow(decimals).ok_or_else(|| {
        (
            StatusCode::BAD_REQUEST,
            "amount precision is unsupported".to_string(),
        )
    })?;
    let whole_value = if whole.is_empty() {
        0
    } else {
        whole
            .parse::<u128>()
            .map_err(|_| (StatusCode::BAD_REQUEST, "amount is too large".to_string()))?
    };
    let fraction_padded = format!("{fraction:0<width$}", width = decimals as usize);
    let fraction_value = if fraction_padded.is_empty() {
        0
    } else {
        fraction_padded
            .parse::<u128>()
            .map_err(|_| (StatusCode::BAD_REQUEST, "amount is too precise".to_string()))?
    };
    let raw = whole_value
        .checked_mul(scale)
        .and_then(|value| value.checked_add(fraction_value))
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "amount is too large".to_string()))?;
    if raw == 0 {
        return Err((
            StatusCode::BAD_REQUEST,
            "amount must be greater than zero".to_string(),
        ));
    }
    Ok(format!("0x{raw:x}"))
}

pub(in crate::api::gateway) async fn wallet_chain_provider_data(
    state: &GatewayState,
    request: serde_json::Value,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let registry = state.provider_registry.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "chain provider unavailable".to_string(),
        )
    })?;
    let response = registry.send_raw("chain", &request).await.map_err(|err| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            format!("chain provider unavailable: {err}"),
        )
    })?;
    if let Some(message) = gateway_browser::provider_response_error_message(&response) {
        return Err((StatusCode::BAD_REQUEST, message));
    }
    gateway_browser::provider_response_data(&response).ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "chain provider returned malformed response".to_string(),
        )
    })
}

pub(crate) fn is_managed_wallet_proof_type(proof_type: &str) -> bool {
    matches!(proof_type, "managed_evm" | "managed_btc_p2wpkh")
}

#[cfg(test)]
mod amount_tests {
    use super::native_amount_to_hex_quantity;

    #[test]
    fn a_refused_amount_says_what_is_wrong_with_it() {
        let refused = |amount: &str| native_amount_to_hex_quantity(amount, 18).unwrap_err().1;
        for amount in ["0,5", "1,234.5", "1 000", "٠٫٥", ".", "1e3"] {
            assert_eq!(refused(amount), "Write the amount like 0.5", "{amount}");
        }
        assert_eq!(
            refused("0.1234567890123456789"),
            "amount supports at most 18 decimal places"
        );
        assert_eq!(
            native_amount_to_hex_quantity("0.5", 18).unwrap(),
            "0x6f05b59d3b20000"
        );
    }
}
