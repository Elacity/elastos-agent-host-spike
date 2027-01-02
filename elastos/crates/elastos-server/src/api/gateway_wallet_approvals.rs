use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::api::gateway) struct WalletApprovalRejectRequest {
    #[serde(default)]
    pub(in crate::api::gateway) reason: Option<String>,
    /// Another wallet got this payment and did not answer. Its owner looked
    /// there and says that it was not sent.
    #[serde(default)]
    pub(in crate::api::gateway) not_sent: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::api::gateway) struct WalletApprovalCompleteRequest {
    #[serde(default)]
    pub(in crate::api::gateway) declined: bool,
    /// With `declined`: the wallet was never asked, so it did not say no.
    #[serde(default)]
    pub(in crate::api::gateway) not_asked: bool,
    pub(in crate::api::gateway) payload_hash: String,
    #[serde(default)]
    pub(in crate::api::gateway) signature: Option<String>,
    #[serde(default)]
    pub(in crate::api::gateway) signature_type: Option<String>,
    #[serde(default)]
    pub(in crate::api::gateway) public_key: Option<String>,
    pub(in crate::api::gateway) signer: String,
    #[serde(default)]
    pub(in crate::api::gateway) transaction_hash: Option<String>,
}

pub(in crate::api::gateway) async fn system_wallet_approvals(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let authority =
        match require_runtime_wallet_authority(&state.data_dir, &headers, &[SYSTEM_CAPSULE_ID]) {
            Ok(authority) => authority,
            Err(err) => return system_error_response(err),
        };
    Json(system_wallet_approvals_summary(&state, &authority, false).await).into_response()
}

pub(in crate::api::gateway) async fn system_wallet_approval_reject(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(request_id): Path<String>,
    Json(input): Json<WalletApprovalRejectRequest>,
) -> Response {
    let authority =
        match require_runtime_wallet_authority(&state.data_dir, &headers, &[SYSTEM_CAPSULE_ID]) {
            Ok(authority) => authority,
            Err(err) => return system_error_response(err),
        };
    let context = authority.home_launch_context();
    reject_wallet_approval_request(
        &state,
        &context,
        &authority,
        &request_id,
        input,
        SYSTEM_CAPSULE_ID,
    )
    .await
}

pub(in crate::api::gateway) fn wallet_approval_is_dismissal(request: &serde_json::Value) -> bool {
    request["approved_at"].as_u64().is_some()
        && request["intent"] == "transaction_intent"
        && request["connector_id"] == WALLET_WALLETCONNECT_CAPSULE_ID
}

pub(in crate::api::gateway) async fn reject_wallet_approval_request(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    authority: &RuntimeWalletAuthority,
    request_id: &str,
    input: WalletApprovalRejectRequest,
    capsule_id: &'static str,
) -> Response {
    let not_sent = input.not_sent;
    if not_sent && capsule_id != WALLET_CAPSULE_ID {
        return system_error_response(anyhow::anyhow!(say!(
            "server.only_wallet_can_end_a_payment_as_not_sent"
        )));
    }
    let reason = if not_sent {
        elastos_wallet_contract::OWNER_SAYS_NOT_SENT_REASON.to_string()
    } else {
        input.reason.unwrap_or_else(|| {
            if capsule_id == SYSTEM_CAPSULE_ID {
                "Rejected in System".to_string()
            } else {
                "Rejected in Wallet".to_string()
            }
        })
    };
    match runtime_wallet_data(
        state,
        authority,
        elastos_wallet_contract::WalletProviderOperationV2::RejectApproval {
            request_id: request_id.to_string(),
            reason,
        },
    )
    .await
    {
        Ok(rejected) => {
            clear_tx_consent(&state.data_dir, authority, request_id);
            let dismissed =
                !not_sent && wallet_approval_is_dismissal(&rejected["approval_request"]);
            let _ = append_wallet_approval_audit(
                &state.data_dir,
                WalletApprovalAuditInput {
                    capsule_id,
                    event_type: if dismissed {
                        "wallet.approval.dismissed"
                    } else if not_sent {
                        "wallet.approval.not_sent"
                    } else {
                        "wallet.approval.rejected"
                    },
                    principal_id: context.principal_id(),
                    session_id: context.session_id(),
                    request_id,
                    result: if dismissed {
                        "dismissed"
                    } else if not_sent {
                        "not_sent"
                    } else {
                        "rejected"
                    },
                    reason: if dismissed {
                        elastos_wallet_contract::WALLETCONNECT_DISMISSAL_REASON
                    } else if not_sent {
                        elastos_wallet_contract::OWNER_SAYS_NOT_SENT_REASON
                    } else {
                        "Wallet approval rejected through Runtime authority"
                    },
                },
            );
            let mut summary = system_wallet_approvals_summary(state, authority, false).await;
            if dismissed {
                summary.receipt_status = Some("dismissed".to_string());
                summary.note =
                    Some(say!("server.request_dismissed_this_does_not_cancel_the").to_string());
            } else if not_sent {
                summary.receipt_status = Some("not_sent".to_string());
            }
            Json(summary).into_response()
        }
        Err(err) => system_error_response(err),
    }
}

pub(in crate::api::gateway) async fn approve_wallet_managed_request(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    context: &HomeLaunchTokenContext,
    authority: &RuntimeWalletAuthority,
    request_id: &str,
    input: WalletManagedApproveRequest,
    capsule_id: &'static str,
) -> Response {
    let request = match pending_wallet_approval_request(state, authority, request_id).await {
        Ok(request) => request,
        Err(err) => return system_error_response(err),
    };
    if request.intent == "browser_account_access" && capsule_id != WALLET_CAPSULE_ID {
        return system_error_response(anyhow::anyhow!(
            "Review Browser account access in Wallet before allowing it"
        ));
    }
    let Some(step_up_token) = input.step_up_token.as_deref() else {
        return system_error_response(anyhow::anyhow!(
            "fresh passkey verification is required to sign with a built-in wallet"
        ));
    };
    if let Err(err) = require_shown_request(&request, input.review_hash.as_deref()) {
        return system_error_response(err);
    }
    let reason = input
        .reason
        .clone()
        .unwrap_or_else(|| "Approved in Wallet".to_string());
    if let Err(err) = consume_passkey_step_up_token(
        &state.data_dir,
        step_up_token,
        launch,
        180,
        "wallet.approve",
        &serde_json::json!({
            "request_id": request_id,
            "reason": reason,
            "review_hash": request.review_hash,
        }),
    ) {
        return system_error_response(err);
    }
    match approve_pending_managed_wallet_request(
        state,
        &state.data_dir,
        context,
        authority,
        request,
        &reason,
        capsule_id,
    )
    .await
    {
        Ok(outcome) => {
            let mut summary = system_wallet_approvals_summary(state, authority, false).await;
            summary.note = Some(outcome.message);
            Json(summary).into_response()
        }
        Err(err) => system_error_response(err),
    }
}

/// The person approves what Wallet showed: a request that Home can show
/// completely, and that is still the one with the shown hash.
fn require_shown_request(
    request: &SystemWalletApprovalSummary,
    shown_hash: Option<&str>,
) -> anyhow::Result<()> {
    if !is_managed_wallet_proof_type(&request.proof_type) || request.connector_id.is_some() {
        anyhow::bail!("Open the approval method to approve external wallet requests");
    }
    if request.review.is_none() || request.review_hash.is_none() {
        anyhow::bail!(WALLET_CANNOT_SHOW_REQUEST);
    }
    let shown_hash = shown_hash.ok_or_else(|| {
        anyhow::anyhow!(say!("server.reload_wallet_and_review_the_request_again"))
    })?;
    if request.review_hash.as_deref() != Some(shown_hash) {
        anyhow::bail!(say!("server.this_request_changed_review_it_again_before"));
    }
    Ok(())
}

const WALLET_CANNOT_SHOW_REQUEST: &str =
    say!("server.wallet_cannot_show_what_this_would_sign_so_it");

pub(in crate::api::gateway) struct WalletApprovalReviewOutcome {
    pub(in crate::api::gateway) message: String,
    pub(in crate::api::gateway) handoff: Option<serde_json::Value>,
    pub(in crate::api::gateway) approval_request: Option<serde_json::Value>,
}

pub(in crate::api::gateway) async fn approve_managed_wallet_request(
    state: &GatewayState,
    data_dir: &FsPath,
    context: &HomeLaunchTokenContext,
    authority: &RuntimeWalletAuthority,
    request_id: &str,
    reason: &str,
    capsule_id: &'static str,
) -> anyhow::Result<WalletApprovalReviewOutcome> {
    let request = pending_wallet_approval_request(state, authority, request_id).await?;
    approve_pending_managed_wallet_request(
        state, data_dir, context, authority, request, reason, capsule_id,
    )
    .await
}

pub(in crate::api::gateway) async fn approve_pending_managed_wallet_request(
    state: &GatewayState,
    data_dir: &FsPath,
    context: &HomeLaunchTokenContext,
    authority: &RuntimeWalletAuthority,
    request: SystemWalletApprovalSummary,
    reason: &str,
    capsule_id: &'static str,
) -> anyhow::Result<WalletApprovalReviewOutcome> {
    if request.intent == "browser_account_access" && capsule_id != WALLET_CAPSULE_ID {
        anyhow::bail!("Review Browser account access in Wallet before allowing it");
    }
    if !is_managed_wallet_proof_type(&request.proof_type) || request.connector_id.is_some() {
        anyhow::bail!("Open the approval method to approve external wallet requests");
    }
    if request.review.is_none() {
        anyhow::bail!(WALLET_CANNOT_SHOW_REQUEST);
    }
    let request_id = request.request_id.as_str();
    let signed = runtime_wallet_data(
        state,
        authority,
        elastos_wallet_contract::WalletProviderOperationV2::ApproveAndSignManaged {
            request_id: request_id.to_string(),
            reason: reason.to_string(),
        },
    )
    .await?;
    append_wallet_approval_audit(
        data_dir,
        WalletApprovalAuditInput {
            capsule_id,
            event_type: "wallet.approval.completed",
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id,
            result: "completed",
            reason: "Built-in managed wallet signed after Runtime approval",
        },
    )?;
    Ok(WalletApprovalReviewOutcome {
        message: say!("server.approved_and_signed_by_built_in_wallet").to_string(),
        handoff: None,
        approval_request: signed
            .get("approval_request")
            .filter(|value| value.is_object())
            .cloned(),
    })
}

pub(in crate::api::gateway) const CONFIRM_IN_HOME_FIRST: &str =
    say!("server.confirm_in_home_first");

pub(in crate::api::gateway) async fn approve_external_wallet_request(
    state: &GatewayState,
    data_dir: &FsPath,
    context: &HomeLaunchTokenContext,
    authority: &RuntimeWalletAuthority,
    request_id: &str,
    reason: &str,
    capsule_id: &str,
) -> anyhow::Result<WalletApprovalReviewOutcome> {
    let metamask = capsule_id == WALLET_METAMASK_CAPSULE_ID;
    let request = pending_wallet_approval_request(state, authority, request_id).await?;
    if capsule_id == WALLET_WALLETCONNECT_CAPSULE_ID {
        anyhow::ensure!(
            request.status == "pending" && request.expires_at > now_ts(),
            "WalletConnect request changed or expired"
        );
    }
    if is_managed_wallet_proof_type(&request.proof_type) {
        anyhow::bail!("Use Wallet to approve built-in wallet requests");
    }
    if request.connector_id.as_deref() != Some(capsule_id) {
        anyhow::bail!("wallet approval belongs to a different connector");
    }
    let review = if metamask && request.intent == "transaction_intent" {
        let review = checked_tx_review(state, authority, request_id).await?;
        let key = consent_key(data_dir, authority, request_id);
        anyhow::ensure!(take_tx_consent(key, &review.binding), CONFIRM_IN_HOME_FIRST);
        Some(review)
    } else {
        None
    };
    let data = runtime_wallet_data(
        state,
        authority,
        elastos_wallet_contract::WalletProviderOperationV2::ApproveConnectorHandoff {
            request_id: request_id.to_string(),
            reason: reason.to_string(),
        },
    )
    .await?;
    if let Some(review) = review {
        review.verify_handoff(state, authority, &data).await?;
    } else if metamask && data["handoff"]["intent"] == "transaction_intent" {
        anyhow::bail!("Unreviewed transaction");
    }
    let handoff = data.get("handoff").cloned();
    append_wallet_approval_audit(
        data_dir,
        WalletApprovalAuditInput {
            capsule_id,
            event_type: "wallet.approval.approved",
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id,
            result: "approved",
            reason: "External wallet approval reviewed through approval method",
        },
    )?;
    Ok(WalletApprovalReviewOutcome {
        message: format!(
            say!("server.approved_continue_in_capsule_id"),
            capsule_id = wallet_connector_label(capsule_id)
        ),
        handoff,
        approval_request: data.get("approval_request").cloned(),
    })
}

pub(in crate::api::gateway) async fn complete_external_wallet_approval(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    authority: &RuntimeWalletAuthority,
    request_id: &str,
    input: WalletApprovalCompleteRequest,
    capsule_id: &str,
    audit_reason: &str,
) -> anyhow::Result<SystemWalletApprovalsSummary> {
    anyhow::ensure!(
        input.declined || !input.not_asked,
        "a wallet that was not asked has no result"
    );
    if input.declined {
        anyhow::ensure!(
            input.signature.is_none()
                && input.signature_type.is_none()
                && input.public_key.is_none()
                && input.transaction_hash.is_none(),
            "declined wallet response cannot contain a signed result"
        );
        let data = runtime_wallet_data(
            state,
            authority,
            elastos_wallet_contract::WalletProviderOperationV2::ListApprovals {
                include_resolved: true,
            },
        )
        .await?;
        let request = data["approval_requests"]
            .as_array()
            .and_then(|rows| rows.iter().find(|r| r["request_id"] == request_id))
            .ok_or_else(|| anyhow::anyhow!("wallet approval request not found"))?;
        // A wallet can show its question longer than the request lasts here.
        anyhow::ensure!(
            (request["status"] == "approved"
                || matches!(request["status"].as_str(), Some("expired" | "rejected"))
                    && !request["approved_at"].is_null())
                && request["wallet_outcome"].is_null()
                && request["connector_id"].as_str() == Some(authority.verified_context().actor())
                && request["principal_id"].as_str()
                    == Some(authority.verified_context().principal_id())
                && request["session_id"].as_str()
                    == Some(authority.verified_context().session_id())
                && request["signed_result"].is_null()
                && request["payload_hash"].as_str() == Some(input.payload_hash.as_str())
                && request["address"]
                    .as_str()
                    .is_some_and(|address| address.eq_ignore_ascii_case(&input.signer)),
            "wallet decline binding changed"
        );
        let reason = if input.not_asked {
            elastos_wallet_contract::CONNECTOR_NOT_ASKED_REASON
        } else {
            elastos_wallet_contract::CONNECTOR_DECLINED_REASON
        };
        runtime_wallet_data(
            state,
            authority,
            elastos_wallet_contract::WalletProviderOperationV2::RejectApproval {
                request_id: request_id.to_string(),
                reason: reason.to_string(),
            },
        )
        .await?;
        clear_tx_consent(&state.data_dir, authority, request_id);
        append_wallet_approval_audit(
            &state.data_dir,
            WalletApprovalAuditInput {
                capsule_id,
                event_type: "wallet.approval.declined",
                principal_id: context.principal_id(),
                session_id: context.session_id(),
                request_id,
                result: "declined",
                reason,
            },
        )?;
        let mut summary = system_wallet_approvals_summary(state, authority, false).await;
        summary.receipt_status = Some("declined".to_string());
        return Ok(summary);
    }
    let completed = runtime_wallet_data(
        state,
        authority,
        elastos_wallet_contract::WalletProviderOperationV2::CompleteConnectorHandoff {
            request_id: request_id.to_string(),
            payload_hash: input.payload_hash,
            signature: input.signature,
            signature_type: input.signature_type,
            public_key: input.public_key,
            signer: input.signer,
            transaction_hash: input.transaction_hash,
        },
    )
    .await?;
    let late_receipt = completed["approval_request"]["status"] == "rejected";
    let receipt_status = if late_receipt {
        "sent_after_dismissal"
    } else {
        "completed"
    };
    append_wallet_approval_audit(
        &state.data_dir,
        WalletApprovalAuditInput {
            capsule_id,
            event_type: if late_receipt {
                "wallet.approval.sent_after_dismissal"
            } else {
                "wallet.approval.completed"
            },
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id,
            result: receipt_status,
            reason: if late_receipt {
                say!("server.request_dismissed_your_wallet_reported_this")
            } else {
                audit_reason
            },
        },
    )?;
    let mut summary = system_wallet_approvals_summary(state, authority, false).await;
    summary.receipt_status = Some(receipt_status.to_string());
    Ok(summary)
}

pub(in crate::api::gateway) async fn pending_wallet_approval_request(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    request_id: &str,
) -> anyhow::Result<SystemWalletApprovalSummary> {
    let summary = read_wallet_approvals(state, authority, false).await?;
    summary
        .approval_requests
        .into_iter()
        .find(|request| request.request_id == request_id)
        .ok_or_else(|| anyhow::anyhow!("wallet approval request not found"))
}

pub(in crate::api::gateway) async fn system_wallet_approvals_summary(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    include_resolved: bool,
) -> SystemWalletApprovalsSummary {
    let mut summary = read_wallet_approvals(state, authority, include_resolved)
        .await
        .unwrap_or_else(|err| SystemWalletApprovalsSummary {
            available: false,
            note: Some(err.to_string()),
            ..SystemWalletApprovalsSummary::default()
        });
    // What a request signs goes to Wallet, the one page that shows it. For Home's
    // notice only the kind of question stays.
    if authority.verified_context().actor() != WALLET_CAPSULE_ID {
        for request in &mut summary.approval_requests {
            request.review_hash = None;
            if request.intent != "browser_account_access" {
                let asks = gateway_browser::wallet_request_asks(request).to_string();
                request.review = request
                    .review
                    .is_some()
                    .then(|| serde_json::json!({ "asks": asks }));
            }
        }
    }
    summary
}

async fn read_wallet_approvals(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    include_resolved: bool,
) -> anyhow::Result<SystemWalletApprovalsSummary> {
    let data = runtime_wallet_data(
        state,
        authority,
        elastos_wallet_contract::WalletProviderOperationV2::ListApprovals { include_resolved },
    )
    .await?;
    let mut approval_requests = data
        .get("approval_requests")
        .and_then(|value| value.as_array())
        .into_iter()
        .flatten()
        .filter_map(|record| {
            let mut summary = system_wallet_approval_summary(record)?;
            // The chain answered, and Wallet's own record does not say so yet.
            if summary.signed_transaction_hash.is_some() {
                use gateway_transaction_effects::{signed_payment_end, SignedPaymentEnd as End};
                match signed_payment_end(state, authority, record) {
                    Some(End::Sent) => {
                        summary.transaction_hash = summary.signed_transaction_hash.take();
                    }
                    Some(End::NumberUsed) => {
                        summary.wallet_outcome = Some("number_used".to_string());
                    }
                    Some(End::NotSent) => summary.wallet_outcome = Some("not_sent".to_string()),
                    None => {}
                }
            }
            let actor = authority.verified_context().actor();
            let private_audience = matches!(actor, WALLET_CAPSULE_ID | INBOX_CAPSULE_ID)
                || (!is_managed_wallet_proof_type(&summary.proof_type)
                    && summary.connector_id.as_deref() == Some(actor));
            if private_audience
                && record["principal_id"].as_str()
                    == Some(authority.verified_context().principal_id())
                && (summary.intent != "transaction_intent"
                    || gateway_transaction_effects::wallet_display_transaction_bound(
                        state,
                        authority,
                        record,
                        gateway_transaction_effects::BROWSER_TRANSACTION_SOURCE,
                    ))
            {
                summary.requesting_origin = wallet_request_display_origin(record);
            }
            // Wallet explains a purchase only when Runtime made the request.
            if let Some(review) = summary.review.as_mut() {
                if let Some(purchase) = purchase_review(&record["payload"]).filter(|_| {
                    gateway_transaction_effects::wallet_display_transaction_bound(
                        state,
                        authority,
                        record,
                        gateway_transaction_effects::NATIVE_TRANSACTION_SOURCE,
                    )
                }) {
                    review["purchase"] = purchase;
                }
            }
            Some(summary)
        })
        .collect::<Vec<_>>();
    name_purchase_currencies(state, &mut approval_requests).await;
    let pending_count = approval_requests
        .iter()
        .filter(|request| request.status == "pending")
        .count();
    Ok(SystemWalletApprovalsSummary {
        available: true,
        receipt_status: None,
        pending_count,
        approval_requests,
        handoff: None,
        note: None,
    })
}

/// Give the price of a purchase its currency's name. A currency that this Home
/// does not know on that chain stays without one, and Wallet shows its address.
async fn name_purchase_currencies(
    state: &GatewayState,
    requests: &mut [SystemWalletApprovalSummary],
) {
    let mut unnamed: Vec<_> = requests
        .iter_mut()
        .filter_map(|request| {
            let purchase = request.review.as_mut()?.get_mut("purchase")?;
            let named = purchase["pay_token"] == RUNTIME_CUSTODY_NATIVE_PAY_TOKEN;
            (!named).then_some((&request.chain_namespace, purchase))
        })
        .collect();
    if unnamed.is_empty() {
        return;
    }
    let Ok(source) = resolve_runtime_custody_creator_mint_source(state).await else {
        return;
    };
    for (chain, purchase) in &mut unnamed {
        let same = |address: &str| {
            let priced_in = purchase["pay_token"].as_str().unwrap_or_default();
            **chain == source.chain_namespace && address.eq_ignore_ascii_case(priced_in)
        };
        if let Some(token) = source.pay_tokens.iter().find(|token| same(&token.address)) {
            purchase["currency"] =
                serde_json::json!({"symbol": token.symbol, "decimals": token.decimals});
        }
    }
}

pub(in crate::api::gateway) struct WalletApprovalAuditInput<'a> {
    pub(in crate::api::gateway) capsule_id: &'a str,
    pub(in crate::api::gateway) event_type: &'a str,
    pub(in crate::api::gateway) principal_id: &'a str,
    pub(in crate::api::gateway) session_id: &'a str,
    pub(in crate::api::gateway) request_id: &'a str,
    pub(in crate::api::gateway) result: &'a str,
    pub(in crate::api::gateway) reason: &'a str,
}

pub(in crate::api::gateway) struct ProviderEffectAuditInput<'a> {
    pub(in crate::api::gateway) capsule_id: &'a str,
    pub(in crate::api::gateway) event_type: &'a str,
    pub(in crate::api::gateway) principal_id: &'a str,
    pub(in crate::api::gateway) session_id: &'a str,
    pub(in crate::api::gateway) request_id: &'a str,
    pub(in crate::api::gateway) result: &'a str,
    pub(in crate::api::gateway) reason: &'a str,
}

#[derive(Debug, Clone)]
pub(in crate::api::gateway) struct ChainLifecycleEffectAudit {
    pub(in crate::api::gateway) request_id: String,
    pub(in crate::api::gateway) network: String,
    pub(in crate::api::gateway) action: String,
}

pub(in crate::api::gateway) fn chain_lifecycle_effect_audit(
    scheme: &str,
    op: &str,
    request: &serde_json::Value,
) -> Option<ChainLifecycleEffectAudit> {
    if scheme != "chain" || op != "node_lifecycle" {
        return None;
    }
    let network = request.get("network")?.as_str()?.trim();
    let action = request.get("action")?.as_str()?.trim();
    if network.is_empty() || action.is_empty() || action == "status" {
        return None;
    }
    Some(ChainLifecycleEffectAudit {
        request_id: format!("chain-node-lifecycle:{network}:{action}:{}", now_ts()),
        network: network.to_string(),
        action: action.to_string(),
    })
}

pub(in crate::api::gateway) fn append_provider_effect_audit(
    data_dir: &FsPath,
    input: ProviderEffectAuditInput<'_>,
) -> anyhow::Result<()> {
    let now = now_ts();
    crate::auth::append_audit_event(
        data_dir,
        RuntimeAuditEventV1 {
            schema: RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: format!(
                "audit:provider-effect:{}:{}:{now}",
                input.event_type, input.request_id
            ),
            event_type: input.event_type.to_string(),
            principal_id: Some(input.principal_id.to_string()),
            proof_binding_id: None,
            session_id: Some(input.session_id.to_string()),
            challenge_id: Some(input.request_id.to_string()),
            capsule_id: Some(input.capsule_id.to_string()),
            result: input.result.to_string(),
            reason: input.reason.to_string(),
            occurred_at: now,
            signer_did: None,
            signature: None,
        },
    )
}

pub(in crate::api::gateway) fn append_wallet_approval_audit(
    data_dir: &FsPath,
    input: WalletApprovalAuditInput<'_>,
) -> anyhow::Result<()> {
    let now = now_ts();
    crate::auth::append_audit_event(
        data_dir,
        RuntimeAuditEventV1 {
            schema: RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: format!(
                "audit:wallet-approval:{}:{}:{now}",
                input.event_type, input.request_id
            ),
            event_type: input.event_type.to_string(),
            principal_id: Some(input.principal_id.to_string()),
            proof_binding_id: None,
            session_id: Some(input.session_id.to_string()),
            challenge_id: Some(input.request_id.to_string()),
            capsule_id: Some(input.capsule_id.to_string()),
            result: input.result.to_string(),
            reason: input.reason.to_string(),
            occurred_at: now,
            signer_did: None,
            signature: None,
        },
    )
}

pub(in crate::api::gateway) fn system_wallet_approval_summary(
    value: &serde_json::Value,
) -> Option<SystemWalletApprovalSummary> {
    let signed_result = value.get("signed_result").filter(|value| value.is_object());
    let signature_receipt = value
        .get("signature_receipt")
        .filter(|value| value.is_object());
    let hash = signed_result
        .and_then(|value| value.get("transaction_hash"))
        .and_then(|value| value.as_str())
        .map(ToString::to_string);
    let unconfirmed = signed_result.is_some_and(|value| value["signed_transaction"].is_string())
        && !value["validated_chain_outcome"].is_object();
    let waiting_managed = value["status"] == "pending"
        && value["proof_type"]
            .as_str()
            .is_some_and(is_managed_wallet_proof_type);
    // Activity shows what a finished payment was, and what another wallet got:
    // of an instruction to a contract only its first bytes. There is no review
    // hash, so nobody can approve it.
    let handed_over = value["connector_id"].is_string() && !value["approved_at"].is_null();
    let finished_payment = || {
        if value["intent"] != "transaction_intent"
            || value["status"] == "pending"
            || (value["status"] == "approved" && !handed_over)
        {
            return None;
        }
        let mut review = managed_signing_review(value)?;
        let data = &mut review["transaction"]["data"];
        *data = data.as_str()?.chars().take(10).collect::<String>().into();
        Some(review)
    };
    Some(SystemWalletApprovalSummary {
        wallet_outcome: (value["status"] == "rejected" && value["wallet_outcome"] == "declined")
            .then(|| match value["rejection_reason"].as_str() {
                Some(elastos_wallet_contract::CONNECTOR_NOT_ASKED_REASON) => "not_asked",
                Some(elastos_wallet_contract::OWNER_SAYS_NOT_SENT_REASON) => "owner_not_sent",
                _ => "declined",
            })
            .map(ToString::to_string),
        requesting_app_name: Some(gateway_home_runtime::app_shell_title(
            value
                .get("requested_by_actor")
                .or_else(|| value.get("capsule_id"))?
                .as_str()?,
        )),
        requesting_origin: None,
        request_id: value.get("request_id")?.as_str()?.to_string(),
        status: value.get("status")?.as_str()?.to_string(),
        intent: value.get("intent")?.as_str()?.to_string(),
        capsule_id: value
            .get("requested_by_actor")
            .or_else(|| value.get("capsule_id"))?
            .as_str()?
            .to_string(),
        resource: value.get("resource")?.as_str()?.to_string(),
        reason: value.get("reason")?.as_str()?.to_string(),
        account_id: value.get("account_id")?.as_str()?.to_string(),
        address: value.get("address")?.as_str()?.to_string(),
        chain_namespace: value
            .get("chain_namespace")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        proof_type: value
            .get("proof_type")
            .and_then(|value| value.as_str())
            .unwrap_or("external")
            .to_string(),
        connector_id: value
            .get("connector_id")
            .and_then(|value| value.as_str())
            .map(ToString::to_string),
        review: wallet_account_access_review(value)
            .or_else(|| {
                waiting_managed
                    .then(|| managed_signing_review(value))
                    .flatten()
            })
            .or_else(finished_payment),
        review_hash: waiting_managed
            .then(|| stored_payload_hash(value))
            .flatten(),
        created_at: value.get("created_at")?.as_u64()?,
        expires_at: value.get("expires_at")?.as_u64()?,
        completed_at: value
            .get("completed_at")
            .and_then(|value| value.as_u64())
            .or_else(|| {
                signature_receipt
                    .and_then(|value| value.get("completed_at"))
                    .and_then(|value| value.as_u64())
            }),
        rejected_at: (value["status"] == "rejected")
            .then(|| value["resolved_at"].as_u64())
            .flatten(),
        approved_at: value.get("approved_at").and_then(|value| value.as_u64()),
        transaction_hash: hash.clone().filter(|_| !unconfirmed),
        signed_transaction_hash: hash.filter(|_| unconfirmed),
    })
}

/// The single wall-clock reading of the account-access grant review. A test
/// may script it so the review can be shown to consume one value.
fn wallet_approval_review_now() -> u64 {
    #[cfg(test)]
    {
        if let Some(value) = crate::test_clock::next() {
            return value;
        }
    }
    now_ts()
}

/// Display context from the local Browser producer's immutable recorded fields.
/// The caller applies audience/session visibility and the transaction effect check.
pub(in crate::api::gateway) fn wallet_request_display_origin(
    record: &serde_json::Value,
) -> Option<String> {
    if record.get("schema")?.as_str()? != "elastos.wallet.approval_request/v1" {
        return None;
    }
    if record.get("requested_by_actor")?.as_str()? != BROWSER_CAPSULE_ID {
        return None;
    }
    let payload = record.get("payload")?;
    if serde_json::to_vec(payload).ok()?.len() > 32 * 1024 {
        return None;
    }
    let text = |key: &str| payload.get(key).and_then(|v| v.as_str());
    for key in [
        "principal_id",
        "session_id",
        "account_id",
        "chain_namespace",
    ] {
        if key == "chain_namespace" && record["intent"] == "browser_account_access" {
            continue;
        }
        if text(key)? != record.get(key)?.as_str()? || text(key)?.is_empty() {
            return None;
        }
    }
    let address_key = if record["intent"] == "transaction_intent" {
        "from"
    } else {
        "address"
    };
    if !text(address_key)?.eq_ignore_ascii_case(record.get("address")?.as_str()?) {
        return None;
    }
    match record.get("intent")?.as_str()? {
        "browser_personal_sign"
            if text("schema")? == "elastos.browser.wallet-signature-request/v1"
                && payload.get("requires_wallet_approval")?.as_bool()?
                && text("method")? == "personal_sign" => {}
        "browser_typed_data_sign"
            if text("schema")? == "elastos.browser.wallet-signature-request/v1"
                && payload.get("requires_wallet_approval")?.as_bool()?
                && matches!(
                    text("method")?,
                    "eth_signTypedData" | "eth_signTypedData_v3" | "eth_signTypedData_v4"
                ) => {}
        "transaction_intent"
            if text("schema")? == "elastos.chain.unsigned_transaction_intent/v1"
                && text("source")? == "browser_wallet" => {}
        "browser_account_access"
            if text("schema")? == "elastos.browser.account-access-request/v1"
                && wallet_account_access_review(record).is_some() => {}
        _ => return None,
    }
    let origin = text("origin")?;
    if origin.is_empty()
        || origin.len() > 512
        || !origin.is_ascii()
        || origin.bytes().any(|b| {
            b.is_ascii_whitespace()
                || b.is_ascii_control()
                || matches!(b, b'\\' | b'@' | b'?' | b'#')
        })
    {
        return None;
    }
    let (_, authority) = origin.split_once("://")?;
    if authority.is_empty() || authority.contains('/') {
        return None;
    }
    let parsed = url::Url::parse(origin).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return None;
    }
    let page = url::Url::parse(text("page_url")?).ok()?;
    if parsed.origin() != page.origin() {
        return None;
    }
    let display = parsed.origin().ascii_serialization();
    if display.is_empty() || display.len() > 512 || !display.is_ascii() {
        return None;
    }
    Some(display)
}

fn wallet_account_access_review(value: &serde_json::Value) -> Option<serde_json::Value> {
    if value.get("intent")?.as_str()? != "browser_account_access" {
        return None;
    }
    if value
        .get("requested_by_actor")
        .or_else(|| value.get("capsule_id"))?
        .as_str()?
        != BROWSER_CAPSULE_ID
    {
        return None;
    }
    let payload = value.get("payload")?.as_object()?;
    let text = |field: &str| payload.get(field).and_then(|value| value.as_str());
    if text("schema")? != "elastos.browser.account-access-request/v1"
        || text("permission")? != "eth_accounts"
        || text("principal_id")? != value.get("principal_id")?.as_str()?
        || text("session_id")? != value.get("session_id")?.as_str()?
        || text("launch_id")? != value.get("launch_id")?.as_str()?
        || text("account_id")? != value.get("account_id")?.as_str()?
        || text("requested_chain_namespace")? != value.get("chain_namespace")?.as_str()?
        || !text("address")?.eq_ignore_ascii_case(value.get("address")?.as_str()?)
        || text("proof_binding_id")?.trim().is_empty()
        || payload
            .get("requires_wallet_approval")
            .and_then(|value| value.as_bool())
            != Some(true)
    {
        return None;
    }
    let chain_namespaces = payload.get("chain_namespaces")?.as_array()?;
    if chain_namespaces.len() != 2
        || chain_namespaces[0].as_str() != Some("eip155:20")
        || chain_namespaces[1].as_str() != Some("eip155:8453")
        || !matches!(
            text("requested_chain_namespace")?,
            "eip155:20" | "eip155:8453"
        )
    {
        return None;
    }
    let origin = text("origin")?;
    let page_url = text("page_url")?;
    let page = url::Url::parse(page_url).ok()?;
    let parsed_origin = url::Url::parse(origin).ok()?;
    if !matches!(page.scheme(), "http" | "https")
        || page.host_str().is_none()
        || !matches!(parsed_origin.scheme(), "http" | "https")
        || parsed_origin.host_str().is_none()
        || parsed_origin.origin().ascii_serialization() != origin
        || page.origin() != parsed_origin.origin()
    {
        return None;
    }
    let grant_expires_at = payload.get("grant_expires_at")?.as_u64()?;
    let now = wallet_approval_review_now();
    if !gateway_browser::account_access_grant_holds(value, grant_expires_at, now) {
        return None;
    }
    Some(serde_json::json!({
        "kind": "account_access",
        "permission": "eth_accounts",
        "origin": origin,
        "page_url": page_url,
        "account_id": text("account_id")?,
        "requested_chain_namespace": text("requested_chain_namespace")?,
        "chain_namespaces": chain_namespaces,
        "address": text("address")?,
        "grant_expires_at": grant_expires_at,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account_access_approval(asked: u64, grant_expires_at: u64) -> serde_json::Value {
        let account_id = "wallet:eip155:20:0x1111111111111111111111111111111111111111";
        let address = "0x1111111111111111111111111111111111111111";
        serde_json::json!({
            "intent": "browser_account_access",
            "requested_by_actor": BROWSER_CAPSULE_ID,
            "principal_id": "person:test",
            "session_id": "session:test",
            "launch_id": "launch:test",
            "account_id": account_id,
            "chain_namespace": "eip155:20",
            "address": address,
            "created_at": asked,
            "payload": {
                "schema": "elastos.browser.account-access-request/v1",
                "permission": "eth_accounts",
                "principal_id": "person:test",
                "session_id": "session:test",
                "launch_id": "launch:test",
                "account_id": account_id,
                "requested_chain_namespace": "eip155:20",
                "address": address,
                "proof_binding_id": "proof:test",
                "requires_wallet_approval": true,
                "chain_namespaces": ["eip155:20", "eip155:8453"],
                "origin": "https://dapp.example",
                "page_url": "https://dapp.example/connect",
                "grant_expires_at": grant_expires_at,
            },
        })
    }

    #[test]
    fn account_access_review_reads_the_clock_once_under_a_backward_step() {
        let first = 1_800_000_000u64;
        let grant_expires_at = first + 12 * 60 * 60;
        let value = account_access_approval(first, grant_expires_at);
        let clock = crate::test_clock::arm(first, first.saturating_sub(30));
        let review = wallet_account_access_review(&value);
        let reads = crate::test_clock::reads();
        drop(clock);
        assert_eq!(reads, 1, "the review must read the clock once");
        let review = review.expect("a grant inside the 12 h ceiling stays valid");
        assert_eq!(review["grant_expires_at"].as_u64(), Some(grant_expires_at));
    }

    #[test]
    fn a_clock_that_is_set_back_after_the_site_asked_hides_no_request() {
        let asked = 1_800_000_000u64;
        let whole = asked + 12 * 60 * 60;
        let shown = |value: &serde_json::Value, now: u64| {
            let _clock = crate::test_clock::arm(now, now);
            wallet_account_access_review(value).is_some()
        };
        let value = account_access_approval(asked, whole);
        for now in [asked, asked - 2, asked - 60 * 60, whole - 1] {
            assert!(shown(&value, now), "asked at {asked}, looked at {now}");
        }
        assert!(!shown(&value, whole), "the grant has ended");
        for now in [asked - 60 * 60 - 1, asked - 24 * 60 * 60] {
            assert!(!shown(&value, now), "it would last far longer than it may");
        }
        let long = account_access_approval(asked, whole + 1);
        for now in [asked - 2, asked, asked + 60 * 60] {
            assert!(!shown(&long, now), "a longer grant than one may be");
        }
        let mut unknown = value;
        unknown["created_at"] = serde_json::Value::Null;
        assert!(!shown(&unknown, asked), "nobody knows when it was asked");
    }
}

#[cfg(test)]
mod wallet_display_tests {
    use super::*;
    use serde_json::json;

    fn browser_request(origin: &str, page_url: &str) -> serde_json::Value {
        json!({"schema":"elastos.wallet.approval_request/v1", "request_id":"request:display", "status":"pending", "intent":"browser_personal_sign",
            "requested_by_actor":"browser", "principal_id":"person:test", "session_id":"session:test",
            "account_id":"account:test", "address":"0xabc", "chain_namespace":"eip155:20", "resource":"wallet:test",
            "reason":"Sign message", "proof_type":"siwe", "connector_id":"wallet-metamask", "created_at":1, "expires_at":u64::MAX,
            "payload":{"schema":"elastos.browser.wallet-signature-request/v1", "requires_wallet_approval":true, "method":"personal_sign",
                "principal_id":"person:test", "session_id":"session:test", "account_id":"account:test",
                "chain_namespace":"eip155:20", "address":"0xabc", "origin":origin, "page_url":page_url}})
    }

    #[test]
    fn n7_origin_form_and_ascii_vectors() {
        for (source, page, expected) in [
            (
                "https://Shop.Example:443",
                "https://shop.example/pay?q=secret",
                Some("https://shop.example"),
            ),
            (
                "http://localhost:8099",
                "http://localhost:8099/pay",
                Some("http://localhost:8099"),
            ),
            (
                "https://[2001:db8::1]:443",
                "https://[2001:db8::1]/",
                Some("https://[2001:db8::1]"),
            ),
            (
                "https://xn--bcher-kva.example",
                "https://xn--bcher-kva.example/",
                Some("https://xn--bcher-kva.example"),
            ),
            (
                "https://shop_sub.example:8443",
                "https://shop_sub.example:8443/private",
                Some("https://shop_sub.example:8443"),
            ),
            ("https://bücher.example", "https://bücher.example/", None),
            (
                "https://user:pass@shop.example",
                "https://shop.example/",
                None,
            ),
            ("https://@shop.example", "https://shop.example/", None),
            ("https://shop.example/", "https://shop.example/", None),
            ("https://shop.example/pay", "https://shop.example/pay", None),
            ("https://shop.example?q", "https://shop.example/", None),
            (
                "https://shop.example#fragment",
                "https://shop.example/",
                None,
            ),
            ("https://shop.example", "https://other.example/", None),
            ("https:\\shop.example", "https://shop.example/", None),
            ("https://shop.\nexample", "https://shop.example/", None),
        ] {
            let record = browser_request(source, page);
            let before = record.clone();
            assert_eq!(
                wallet_request_display_origin(&record).as_deref(),
                expected,
                "{source:?}"
            );
            assert_eq!(record, before);
        }
        let mut large = browser_request("https://shop.example", "https://shop.example/");
        large["payload"]["private"] = json!("x".repeat(32768));
        assert_eq!(wallet_request_display_origin(&large), None);
    }

    #[test]
    fn n7_site_absent_or_forged_origin() {
        let valid = browser_request("https://shop.example", "https://shop.example/private");
        assert!(wallet_request_display_origin(&valid).is_some());
        for field in [
            "principal_id",
            "session_id",
            "account_id",
            "address",
            "chain_namespace",
        ] {
            let mut record = valid.clone();
            record["payload"][field] = json!("forged");
            assert_eq!(wallet_request_display_origin(&record), None, "{field}");
        }
        for origin in [
            serde_json::Value::Null,
            json!(123),
            json!(""),
            json!("a".repeat(513)),
        ] {
            let mut record = valid.clone();
            record["payload"]["origin"] = origin;
            assert_eq!(wallet_request_display_origin(&record), None);
        }
        let mut other = valid.clone();
        other["requested_by_actor"] = json!("notes");
        other["requesting_origin"] = json!("https://shop.example");
        assert_eq!(wallet_request_display_origin(&other), None);
        let mut remote = valid.clone();
        remote["payload"]["schema"] = json!("elastos.browser.engine.wallet-consumer-request/v1");
        assert_eq!(wallet_request_display_origin(&remote), None);
        // Generic summary mapping remains app-only for Home/System/Chat.
        assert!(
            serde_json::to_value(system_wallet_approval_summary(&valid).unwrap())
                .unwrap()
                .get("requesting_origin")
                .is_none()
        );
    }

    #[test]
    fn n3_external_inbox_review_action_classification() {
        for proof in ["siwe", "unknown", "", "managed_evm", "managed_btc_p2wpkh"] {
            for connector in [
                serde_json::Value::Null,
                json!("wallet-metamask"),
                json!("unknown"),
            ] {
                let mut record = browser_request("https://shop.example", "https://shop.example/");
                record["proof_type"] = json!(proof);
                record["connector_id"] = connector.clone();
                let mut notifications = HomeNotificationsSummary::default();
                append_wallet_approval_notifications(
                    &mut notifications,
                    vec![system_wallet_approval_summary(&record).unwrap()],
                    false,
                );
                let external = !is_managed_wallet_proof_type(proof) || !connector.is_null();
                assert_eq!(
                    notifications.entries[0]
                        .action_ref
                        .as_ref()
                        .unwrap()
                        .action_id,
                    format!(
                        "wallet-{}-request:request:display",
                        if external { "review" } else { "approve" }
                    )
                );
            }
        }
    }

    #[test]
    fn n3_requester_provenance_without_site_invention() {
        let mut record = browser_request("https://shop.example", "https://shop.example/");
        record["capsule_id"] = json!("forged");
        record["reason"] = json!("Home says https://fake.example");
        let summary = system_wallet_approval_summary(&record).unwrap();
        assert_eq!(summary.capsule_id, "browser");
        assert!(summary.requesting_origin.is_none());
    }

    #[test]
    fn n7_account_access_uses_same_projection() {
        let mut record = browser_request("https://shop.example", "https://shop.example/private");
        record["intent"] = json!("browser_account_access");
        record["launch_id"] = json!("launch:browser");
        record["created_at"] = json!(now_ts());
        let payload = record["payload"].as_object_mut().unwrap();
        payload.insert(
            "schema".into(),
            json!("elastos.browser.account-access-request/v1"),
        );
        payload.insert("permission".into(), json!("eth_accounts"));
        payload.insert("launch_id".into(), json!("launch:browser"));
        payload.insert("proof_binding_id".into(), json!("proof:fixture"));
        payload.insert("requested_chain_namespace".into(), json!("eip155:20"));
        payload.insert(
            "chain_namespaces".into(),
            json!(["eip155:20", "eip155:8453"]),
        );
        payload.insert("grant_expires_at".into(), json!(now_ts() + 600));
        payload.insert("requires_wallet_approval".into(), json!(true));
        let before = record.clone();
        assert_eq!(
            wallet_request_display_origin(&record).as_deref(),
            Some("https://shop.example")
        );
        assert_eq!(
            record, before,
            "site projection keeps the account-access proof bindings"
        );
        record["payload"]["origin"] = serde_json::Value::Null;
        assert!(
            wallet_request_display_origin(&record).is_none(),
            "page_url supplies no display fallback"
        );
    }
}
