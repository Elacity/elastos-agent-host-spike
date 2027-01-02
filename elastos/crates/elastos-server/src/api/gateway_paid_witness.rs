//! This Home as a witness for paid apps on other Homes, and the yes that such
//! an app needs from a wallet here. The rules are those of `crate::paid_witness`.

use super::*;
use crate::access_gate::{AccessDenial, AccessGate, AccessGrant, AccessQuery};
use crate::paid_witness::{self, Answer, Kept, No, Question, WitnessAsk, WitnessYes};
use anyhow::Context as _;
use elastos_wallet_contract::WalletProviderOperationV2::{ListApprovals, RequestApproval};

/// Answers one question of another Home. Nobody signs in for it: the question
/// carries its own two signatures, and the answer says only what everybody can
/// read on the chain.
pub(super) async fn answer(
    State(state): State<GatewayState>,
    question: Result<Json<Question>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let home = state.data_dir.clone();
    let off = || StatusCode::NOT_FOUND.into_response();
    let Some(registry) = state.provider_registry.as_ref() else {
        return off();
    };
    if !paid_witness::enabled(&home) {
        return off();
    }
    let Ok(Json(question)) = question else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match crate::answer_as_witness(registry, home, question).await {
        None => off(),
        Some(Ok(said)) => Json(Answer::Yes(said)).into_response(),
        Some(Err(No::NotHeld)) => Json(Answer::NotHeld).into_response(),
        Some(Err(No::Invalid)) => StatusCode::BAD_REQUEST.into_response(),
        Some(Err(No::Unknown)) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

/// Puts the request for the yes into Wallet, where the person of this page sees
/// it. The rights check has written down which wallet it is about. Pressing
/// again while the request waits makes no second one.
pub(super) async fn ask_wallet(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    policy: &elastos_common::AccessPolicy,
) -> anyhow::Result<()> {
    let _one = paid_witness::RECORDS.lock().await;
    let home = home_launch_auth_data_dir(&state.data_dir);
    let person = authority.verified_context().principal_id();
    let kept = paid_witness::kept(&home, person, &policy.canonical_item_id())?;
    let mut kept = kept.context("no yes is wanted for this app")?;
    if kept.signature.is_some() {
        return Ok(());
    }
    if let Some(request) = &kept.request {
        let list = ListApprovals {
            include_resolved: true,
        };
        let data = runtime_wallet_data(state, authority, list).await?;
        let rows = data["approval_requests"]
            .as_array()
            .context("Wallet did not say what it was asked")?;
        let waits = |row: &serde_json::Value| {
            row["request_id"] == request.as_str()
                && matches!(
                    row["status"].as_str(),
                    Some("pending" | "approved" | "completed")
                )
        };
        if rows.iter().any(waits) {
            return Ok(());
        }
    }
    let now = now_ts();
    let request = format!("wallet-request:{:032x}", rand::random::<u128>());
    kept.until = paid_witness::yes_until(now);
    kept.request = Some(request.clone());
    let operation = request_for(&kept, now);
    // Written first: a request that Wallet has and Home forgot would be lost.
    paid_witness::keep(&home, &kept)?;
    runtime_wallet_data_with_request_id(state, authority, request, operation).await?;
    Ok(())
}

/// The outcome of a start by Home's page. When the wallet has to say yes
/// first, the request is in Wallet before the page says so.
pub(super) async fn asked(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    target: &str,
    active_cid: Option<&str>,
    launch: Option<GatewayRuntimeLaunchOutcome>,
) -> Option<GatewayRuntimeLaunchOutcome> {
    let mut launch = launch?;
    if launch.detail.as_deref() != Some(AccessDenial::WalletYes.code()) {
        return Some(launch);
    }
    let ask = match active_cid {
        Some(cid) => ask_for_bundle(state, context, cid).await,
        None => ask_for(state, context, state.data_dir.join("capsules").join(target)).await,
    };
    if let Err(error) = ask {
        tracing::warn!(app = target, %error, "Wallet could not be asked for its yes");
        launch.detail = Some(AccessDenial::Unavailable(String::new()).code().into());
    }
    Some(launch)
}

/// Asks for the yes that the app with this content ID needs.
pub(in crate::api) async fn ask_for_bundle(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    cid: &str,
) -> anyhow::Result<()> {
    let home = crate::runtime::shared_home_bundle_and_trust_dir(&state.data_dir);
    ask_for(state, context, home.join("capsules/by-cid").join(cid)).await
}

/// Only the item is read in `folder`. The record of the rights check says for
/// whom and for which wallet, and that check read the signed manifest.
async fn ask_for(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    folder: std::path::PathBuf,
) -> anyhow::Result<()> {
    let manifest = tokio::fs::read(folder.join("capsule.json")).await?;
    let manifest: elastos_common::CapsuleManifest = serde_json::from_slice(&manifest)?;
    let policy = manifest.access.context("the app is not a paid one")?;
    ask_wallet(state, &RuntimeWalletAuthority::of_home(context)?, &policy).await
}

/// The rights check for an install, by a person whose page is known. It asks
/// their wallet when that is all that is missing.
struct Asking {
    gate: Arc<dyn AccessGate>,
    state: GatewayState,
    authority: RuntimeWalletAuthority,
}

pub(super) fn asking(
    gate: Arc<dyn AccessGate>,
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Arc<dyn AccessGate> {
    match RuntimeWalletAuthority::of_home(context) {
        Ok(authority) => Arc::new(Asking {
            gate,
            state: state.clone(),
            authority,
        }),
        Err(_) => gate,
    }
}

#[async_trait::async_trait]
impl AccessGate for Asking {
    async fn check_access(&self, query: &AccessQuery) -> Result<AccessGrant, AccessDenial> {
        self.gate.check_access(query).await
    }

    async fn ask_witnesses(
        &self,
        query: &AccessQuery,
        ask: Option<&WitnessAsk>,
    ) -> Result<Vec<WitnessYes>, AccessDenial> {
        let answer = self.gate.ask_witnesses(query, ask).await;
        if answer == Err(AccessDenial::WalletYes) {
            let asked = ask_wallet(&self.state, &self.authority, &query.policy).await;
            asked.map_err(|error| AccessDenial::Unavailable(error.to_string()))?;
        }
        answer
    }
}

fn request_for(kept: &Kept, now: u64) -> elastos_wallet_contract::WalletProviderOperationV2 {
    let payload = serde_json::json!({
        "schema": "elastos.browser.wallet-signature-request/v1",
        "method": "personal_sign",
        "message": kept.text(),
        "address": kept.address,
        "account_id": kept.account_id,
        "chain_namespace": kept.chain_namespace,
        "page_url": kept.witness,
        "origin": kept.witness,
        "requires_wallet_approval": true,
    });
    RequestApproval {
        account_id: kept.account_id.clone(),
        chain_namespace: kept.chain_namespace.clone(),
        intent: "browser_personal_sign".into(),
        resource: format!("elastos://wallet/{}/sign/paid_app", kept.chain_namespace),
        reason: say!("server.open_an_app_that_you_paid_for").into(),
        payload,
        expires_at: now.saturating_add(WALLET_APPROVAL_REQUEST_TTL_SECS),
    }
}
