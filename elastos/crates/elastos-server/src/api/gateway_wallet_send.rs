//! Wallet-owned native send flow and chain-provider broadcast helpers.

use super::*;

/// Activity was opened, or the person asks about one payment that another
/// wallet got and did not answer.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::api::gateway) struct WalletActivityCheckRequest {
    #[serde(default)]
    pub(in crate::api::gateway) request_id: Option<String>,
}

/// A payment that Home prepared and Wallet showed. Home keeps it in memory for
/// a short time, and signs only what was shown.
struct ShownPayment {
    account_id: String,
    chain_namespace: String,
    to: String,
    amount: String,
    /// What Wallet showed of it, and the address that pays.
    address: String,
    review: serde_json::Value,
    intent: serde_json::Value,
    expires_at: u64,
    /// Counted up with each payment that is shown, because a clock can go back.
    shown_as: u64,
    /// Another payment took its number meanwhile.
    overtaken: bool,
}

impl ShownPayment {
    /// Whether these words of a person still mean this one.
    fn is(&self, words: (&str, &str, &str, &str)) -> bool {
        self.expires_at > now_ts()
            && (
                self.account_id.as_str(),
                self.chain_namespace.as_str(),
                self.to.as_str(),
                self.amount.as_str(),
            ) == words
    }
}

const SHOWN_PAYMENT_TTL_SECS: u64 = 5 * 60;

/// So many payments can lie open for one person and sign-in, in several Wallet
/// windows and tabs. The one that was shown first makes room.
const SHOWN_PAYMENTS_AT_ONCE: usize = 8;

/// The Home, the person, their sign-in, and the hash of what was shown. Two
/// windows that show the same payment show one: it is signed once.
type ShownPaymentKey = (std::path::PathBuf, String, String, String);
static SHOWN_PAYMENTS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<ShownPaymentKey, ShownPayment>>,
> = std::sync::OnceLock::new();

fn shown_payment_key(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    review_hash: &str,
) -> ShownPaymentKey {
    let context = authority.verified_context();
    (
        state.data_dir.clone(),
        context.principal_id().to_string(),
        context.session_id().to_string(),
        review_hash.to_string(),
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

const NOT_THE_SHOWN_PAYMENT: &str = say!("server.this_payment_is_not_the_one_wallet_showed");
const ANOTHER_PAYMENT_WENT_FIRST: &str =
    say!("server.another_payment_from_this_address_went_first");

/// Why this request names no payment that was shown and can still be signed.
fn shown_payment_refusal(
    payments: &std::collections::HashMap<ShownPaymentKey, ShownPayment>,
    key: &ShownPaymentKey,
    input: &WalletSendTransactionRequest,
) -> Option<&'static str> {
    let shown = payments.get(key).filter(|shown| {
        shown.is((
            input.account_id.as_str(),
            input.chain_namespace.as_str(),
            input.to.as_str(),
            input.amount.as_str(),
        ))
    });
    match shown {
        None => Some(NOT_THE_SHOWN_PAYMENT),
        Some(shown) if shown.overtaken => Some(ANOTHER_PAYMENT_WENT_FIRST),
        Some(_) => None,
    }
}

/// Takes the payment that was shown, when it is the one this request names.
/// What another window shows stays. When it would use the same number of the
/// same address, it has to be prepared again: of those the chain takes one.
fn take_shown_payment(
    key: &ShownPaymentKey,
    input: &WalletSendTransactionRequest,
) -> Result<serde_json::Value, &'static str> {
    let mut payments = shown_payments();
    if let Some(why) = shown_payment_refusal(&payments, key, input) {
        return Err(why);
    }
    let intent = payments.remove(key).ok_or(NOT_THE_SHOWN_PAYMENT)?.intent;
    for (other, shown) in payments.iter_mut() {
        shown.overtaken |= (&other.0, &other.1) == (&key.0, &key.1)
            && shown.chain_namespace == input.chain_namespace
            && shown.intent["from"] == intent["from"]
            && shown.intent["nonce"] == intent["nonce"];
    }
    Ok(intent)
}

/// The address that pays and the review of the prepared payment, while it is
/// still the one that these words and this hash name and no other took its
/// number.
pub(in crate::api::gateway) fn shown_payment(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    named: &WalletSendReviewRequest,
    review_hash: &str,
) -> Option<(String, serde_json::Value)> {
    let payments = shown_payments();
    let shown = payments.get(&shown_payment_key(state, authority, review_hash))?;
    let words = (
        named.account_id.as_str(),
        named.chain_namespace.as_str(),
        named.to.as_str(),
        named.amount.as_str(),
    );
    (shown.is(words) && !shown.overtaken).then(|| (shown.address.clone(), shown.review.clone()))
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
            say!("server.wallet_cannot_show_this_payment_so_it_cannot").to_string(),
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
    let mut review = serde_json::json!({"kind": "payment", "transaction": transaction});
    // Base takes a part beside units times price. It is shown with the payment,
    // and null when Base did not say how much it is.
    let extra = &funds.as_ref().unwrap_or(&serde_json::Value::Null)["data_fee"];
    if extra != "0x0" {
        review["extra_fee"] = extra.clone();
    }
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
    let key = shown_payment_key(state, authority, &review_hash);
    let mut open: Vec<_> = shown
        .iter()
        .filter(|(one, _)| (&one.0, &one.1, &one.2) == (&key.0, &key.1, &key.2) && **one != key)
        .map(|(one, payment)| (payment.shown_as, one.clone()))
        .collect();
    open.sort();
    for (_, first) in open.iter().rev().skip(SHOWN_PAYMENTS_AT_ONCE - 1) {
        shown.remove(first);
    }
    let shown_as = open.last().map_or(0, |(last, _)| last + 1);
    shown.insert(
        key,
        ShownPayment {
            shown_as,
            overtaken: false,
            account_id: input.account_id,
            chain_namespace: input.chain_namespace,
            to: input.to,
            amount: input.amount,
            address: request.address.clone(),
            review: review.clone(),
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
    // Without it the fee is only the part that is known, and the page says so.
    let extra = funds
        .get("data_fee")
        .ok_or_else(|| anyhow::anyhow!("the chain did not say what else it takes"))?;
    let data_fee = if extra.is_null() {
        Some(0)
    } else {
        quantity(funds, "data_fee")?
    };
    let fee = quantity(intent, "gas_limit")?
        .zip(quantity(intent, "gas_price")?)
        .and_then(|(gas, price)| gas.checked_mul(price))
        .zip(data_fee)
        .and_then(|(gas, data)| gas.checked_add(data))
        .unwrap_or(u128::MAX);
    let most = balance.saturating_sub(fee);
    let short = quantity(intent, "value")?.is_none_or(|value| value > most);
    Ok(short.then(|| {
        serde_json::json!({
            "balance": format!("0x{balance:x}"),
            "highest_fee": format!("0x{fee:x}"),
            "most": format!("0x{most:x}"),
            "extra_fee_unknown": extra.is_null(),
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
    if let Err((status, raw)) =
        validate_wallet_send_request_inputs(&input.chain_namespace, &input.to, &input.amount)
    {
        let reason_code = classify_wallet_send_error_code(status, &raw);
        tracing::warn!(
            status = %status,
            reason_code = reason_code,
            "wallet send input rejected"
        );
        return (status, public_wallet_send_error_message(status, &raw)).into_response();
    }
    let context = launch.context.clone();
    if input.review_hash.is_none() {
        return (
            StatusCode::BAD_REQUEST,
            say!("server.reload_wallet_and_review_the_payment_again"),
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
        Err(err) => {
            tracing::warn!(
                reason_code = "step_up_failed",
                "wallet send passkey step-up failed"
            );
            return system_error_response(err);
        }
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
        Err((status, message)) => {
            let reason_code = classify_wallet_send_error_code(status, &message);
            tracing::warn!(
                status = %status,
                reason_code = reason_code,
                "wallet send rejected"
            );
            (status, public_wallet_send_error_message(status, &message)).into_response()
        }
    }
}

/// What a payment form can have wrong by itself. It is checked before the yes
/// with the passkey is used up.
fn validate_wallet_send_request_inputs(
    chain_namespace: &str,
    to: &str,
    amount: &str,
) -> Result<(&'static str, String), (StatusCode, String)> {
    let Some(network) = wallet_chain_namespace_network(chain_namespace) else {
        return Err((
            StatusCode::BAD_REQUEST,
            say!("server.wallet_send_currently_supports_evm_accounts").to_string(),
        ));
    };
    validate_wallet_evm_address(to, "to")?;
    validate_address_case(to)?;
    let value = native_amount_to_hex_quantity(amount, 18)?;
    Ok((network, value))
}

/// What the person reads. A whole sentence of Home's own stays as it is; the
/// words of a helper or a chain source are said in Wallet's.
pub(in crate::api::gateway) fn public_wallet_send_error_message(
    status: StatusCode,
    raw: &str,
) -> String {
    let own_sentence = raw.starts_with(|first: char| first.is_ascii_uppercase())
        && raw.ends_with(['.', '!', '?'])
        && !raw.contains(['{', '<']);
    if own_sentence {
        return raw.to_string();
    }
    known_wallet_send_error(status, raw).to_string()
}

fn known_wallet_send_error(status: StatusCode, raw: &str) -> &'static str {
    let lower = raw.to_ascii_lowercase();
    if status == StatusCode::NOT_FOUND && lower.contains("no durable runtime effect") {
        return say!("server.step_up_recovery_found_no_durable_runtime");
    }
    if lower.contains("outoffunds") || lower.contains("insufficient") {
        return say!("server.not_enough_funds_to_cover_this_amount_and_its");
    }
    if lower.contains("nonce too low")
        || lower.contains("already known")
        || lower.contains("replacement transaction underpriced")
        || lower.contains("replacement underpriced")
    {
        return say!("server.a_pending_transaction_is_already_in_progress");
    }
    if lower.contains("gas required exceeds allowance")
        || lower.contains("underpriced")
        || lower.contains("max fee per gas")
    {
        return say!("server.home_could_not_work_out_the_fee_try_a_smaller");
    }
    if lower.contains("supports evm accounts") {
        return say!("server.wallet_send_currently_supports_evm_accounts_2");
    }
    if lower.contains("address must start with 0x") || lower.contains("20-byte evm address") {
        return say!("server.enter_a_valid_destination_address");
    }
    if lower.contains("amount is too large") {
        return say!("server.amount_is_too_large");
    }
    if lower.contains("amount supports") {
        return say!("server.amount_supports_at_most_18_decimal_places");
    }
    if lower.contains("amount must be")
        || lower.contains("too precise")
        || lower.contains("precision is unsupported")
    {
        return say!("server.enter_a_valid_amount_greater_than_zero");
    }
    if lower.contains("not linked") {
        return say!("server.selected_wallet_address_is_not_linked_on_this");
    }
    if lower.contains("passkey-managed") {
        return say!("server.this_address_requires_passkey_signing_on_this");
    }
    if status == StatusCode::SERVICE_UNAVAILABLE || lower.contains("unavailable") {
        return say!("server.home_cannot_reach_the_chain_right_now_try");
    }
    say!("server.wallet_action_could_not_be_completed")
}

fn classify_wallet_send_error_code(status: StatusCode, message: &str) -> &'static str {
    let lower = message.to_ascii_lowercase();
    if lower.contains("outoffunds") || lower.contains("insufficient") {
        "insufficient_funds"
    } else if lower.contains("supports evm accounts") {
        "unsupported_network"
    } else if lower.contains("address") {
        "invalid_recipient"
    } else if lower.contains("amount") {
        "invalid_amount"
    } else if lower.contains("not linked") || lower.contains("passkey-managed") {
        "account_unavailable"
    } else if status == StatusCode::SERVICE_UNAVAILABLE || lower.contains("unavailable") {
        "rpc_unavailable"
    } else {
        "send_rejected"
    }
}

/// Activity was opened: Home asks about the payments it could not confirm, and
/// the next read of the requests says what the chain answered. Named one
/// payment that another wallet got, Home looks for that one and says what it saw.
pub(in crate::api::gateway) async fn wallet_app_activity_check(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    input: Option<Json<WalletActivityCheckRequest>>,
) -> Response {
    let authority = match require_wallet_app_launch_authority(&state.data_dir, &headers) {
        Ok(authority) => authority,
        Err(err) => return system_error_response(err),
    };
    let asked = input.map(|Json(input)| input).unwrap_or_default();
    if let Some(request_id) = asked.request_id {
        return match chain_has_handed_over_payment(&state, &authority, &request_id).await {
            Ok(seen) => Json(serde_json::json!({
                "schema": "elastos.wallet.activity-check/v1",
                "number_used": seen,
            }))
            .into_response(),
            Err((status, message)) => (status, message).into_response(),
        };
    }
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
        let review_hash = input.review_hash.as_deref().unwrap_or_default();
        let key = shown_payment_key(state, authority, review_hash);
        let shown = take_shown_payment(&key, input)
            .map_err(|why| (StatusCode::BAD_REQUEST, why.to_string()))?;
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
                Err(no) if no.1 == gateway_transaction_effects::TRANSACTION_EFFECT_CANNOT_LAND => {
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
    let public_completion_error = completion
        .completion_error
        .as_deref()
        .map(|err| public_wallet_send_error_message(StatusCode::BAD_REQUEST, err));
    Ok(serde_json::json!({
        "schema": "elastos.wallet.send-transaction-result/v1",
        "request_id": completion.approval_request_id,
        "transaction_hash": completion.transaction_hash,
        "approval_request": completion.approval_request,
        "signed_result": completion.signed_result,
        "receipt": completion.receipt,
        "completion_status": if completion.completion_pending { "pending" } else { "complete" },
        "completion_error": public_completion_error,
    }))
}

/// The payment that the form asks for, from an account that can sign it here.
async fn wallet_send_request(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    (account_id, chain_namespace, to, amount): (&str, &str, &str, &str),
    (effect_id, request_sha256): (String, String),
) -> Result<RuntimeTransactionRequest, (StatusCode, String)> {
    let (network, value) = validate_wallet_send_request_inputs(chain_namespace, to, amount)?;
    let accounts = wallet_action_accounts(state, authority).await?;
    let Some(account) = accounts.accounts.iter().find(|account| {
        account.account_id == account_id
            && account.chain_namespace.starts_with("eip155:")
            && chain_namespace.starts_with("eip155:")
    }) else {
        return Err((
            StatusCode::BAD_REQUEST,
            say!("server.wallet_send_account_is_not_linked_to_this").to_string(),
        ));
    };
    if account.signing_status.as_deref() == Some("wallet_locked") {
        return Err(wallet_locked_conflict());
    }
    if !account.signing_available || !is_managed_wallet_proof_type(&account.proof_type) {
        return Err((
            StatusCode::BAD_REQUEST,
            say!("server.wallet_send_currently_requires_a_passkey").to_string(),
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
        approval_reason: format!(
            say!("server.wallet_sends_amount_native_units_on_network"),
            amount = amount,
            network = network
        ),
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
            say!("server.a_letter_or_digit_in_this_address_may_be").to_string(),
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

pub(in crate::api::gateway) enum WalletChainProviderFailure {
    Unavailable(String),
    Admission { code: String, message: String },
}

pub(in crate::api::gateway) async fn wallet_chain_provider_call(
    state: &GatewayState,
    request: serde_json::Value,
) -> Result<serde_json::Value, WalletChainProviderFailure> {
    let registry = state.provider_registry.as_ref().ok_or_else(|| {
        WalletChainProviderFailure::Unavailable("chain provider unavailable".into())
    })?;
    let response = registry.send_raw("chain", &request).await.map_err(|err| {
        WalletChainProviderFailure::Unavailable(format!("chain provider unavailable: {err}"))
    })?;
    if let Some((code, message)) = gateway_browser::provider_response_admission_error(&response) {
        return Err(WalletChainProviderFailure::Admission { code, message });
    }
    gateway_browser::provider_response_data(&response).ok_or_else(|| {
        WalletChainProviderFailure::Unavailable("chain provider returned malformed response".into())
    })
}

pub(in crate::api::gateway) fn wallet_chain_provider_failure_http(
    failure: WalletChainProviderFailure,
) -> (StatusCode, String) {
    match failure {
        WalletChainProviderFailure::Unavailable(message) => {
            (StatusCode::SERVICE_UNAVAILABLE, message)
        }
        WalletChainProviderFailure::Admission { code, message } => {
            (StatusCode::BAD_REQUEST, format!("{code}: {message}"))
        }
    }
}

pub(in crate::api::gateway) async fn wallet_chain_provider_data(
    state: &GatewayState,
    request: serde_json::Value,
) -> Result<serde_json::Value, (StatusCode, String)> {
    wallet_chain_provider_call(state, request)
        .await
        .map_err(wallet_chain_provider_failure_http)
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
