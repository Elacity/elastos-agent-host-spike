//! A payment of Send that Wallet signed and that Home never began to send.

use super::*;

/// Ends those of them that stand in this list.
pub(super) async fn end_payments_left_signed(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    listed: &[RuntimeTransactionEffect],
) -> Result<(), (StatusCode, String)> {
    let may_be_left = |effect: &&RuntimeTransactionEffect| effect.may_be_left_signed();
    if !listed.iter().any(|effect| may_be_left(&effect)) {
        return Ok(());
    }
    let every = WalletProviderOperationV2::ListApprovals {
        include_resolved: true,
    };
    let records = runtime_wallet_data(state, authority, every)
        .await
        .map_err(wallet_unavailable)?;
    let records = records["approval_requests"].as_array();
    let signed: std::collections::HashSet<&str> = records
        .into_iter()
        .flatten()
        .filter(|record| record["status"] == "completed")
        .filter_map(|record| record["request_id"].as_str())
        .collect();
    let principal_id = authority.verified_context().principal_id();
    let lock = transaction_effect_lock(&state.data_dir, principal_id).await;
    for effect in listed.iter().filter(may_be_left) {
        if signed.contains(effect.approval_request_id.as_str()) {
            let _guard = lock.lock().await;
            end_payment_left_signed(state, authority, &effect.effect_id).await?;
        }
    }
    Ok(())
}

/// Ends a payment of Send that Wallet signed and that Home never began to send. The
/// caller holds the lock under which Home signs, notes and sends, so nobody is just
/// doing that. Home notes on the disk that it begins before it sends, so a list
/// without that note says that nothing went out. Wallet hears it first, and nothing
/// sends such a record afterwards. Then the payment leaves the list.
async fn end_payment_left_signed(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    effect_id: &str,
) -> Result<(), (StatusCode, String)> {
    let principal_id = authority.verified_context().principal_id();
    let mut store = load_transaction_effect_store(state, principal_id)?;
    let Some(index) = store
        .effects
        .iter()
        .position(|effect| effect.effect_id == effect_id && effect.may_be_left_signed())
    else {
        return Ok(());
    };
    let effect = &store.effects[index];
    require_effect_principal(effect, authority)?;
    let id = &effect.approval_request_id;
    let Some(approval) = exact_wallet_approval_by_id(state, authority, id).await? else {
        return Ok(());
    };
    // Another wallet sends what it signs, so only Home's own signature counts.
    if approval["status"] != "completed"
        || !approval["connector_id"].is_null()
        || !approval["signed_result"]["signed_transaction"].is_string()
    {
        return Ok(());
    }
    validate_approval_snapshot(effect, authority, &approval)?;
    if approval["rejection_reason"] != TRANSACTION_NOT_SENT {
        if let Err(error) = tell_wallet_payment_is_over(state, effect, TRANSACTION_NOT_SENT).await {
            tracing::warn!(%error, "Wallet did not record that a payment was not sent");
            return Ok(());
        }
    }
    store.effects.remove(index);
    save_transaction_effect_store(state, &store)
}

/// How a payment that Wallet signed ended.
pub(in crate::api::gateway) enum SignedPaymentEnd {
    /// The chain has it.
    Sent,
    /// Another payment took its number.
    NumberUsed,
    /// Home stopped before it began to send it.
    NotSent,
}

/// What is known about the payment that `record` signed, or nothing yet. Wallet's
/// record says so too after the payment left the list.
pub(in crate::api::gateway) fn signed_payment_end(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    record: &Value,
) -> Option<SignedPaymentEnd> {
    let store =
        load_transaction_effect_store(state, authority.verified_context().principal_id()).ok()?;
    let effect = store
        .effects
        .iter()
        .find(|effect| record["request_id"] == effect.approval_request_id.as_str());
    let reason = &record["rejection_reason"];
    if effect.is_some_and(|effect| effect.receipt.is_some()) {
        Some(SignedPaymentEnd::Sent)
    } else if reason == TRANSACTION_NOT_SENT {
        Some(SignedPaymentEnd::NotSent)
    } else if reason == TRANSACTION_EFFECT_CANNOT_LAND
        || effect.is_some_and(|effect| effect.stale_nonce_retired)
    {
        Some(SignedPaymentEnd::NumberUsed)
    } else {
        None
    }
}
