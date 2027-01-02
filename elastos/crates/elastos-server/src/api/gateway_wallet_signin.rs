//! Home/System adapter for account-bound wallet sign-in. Payment routes keep their authority.
use super::*;
use crate::auth::wallet_signin::{self as auth, Begin, Complete};
use elastos_runtime::auth::AuthSessionGrantV1;
use serde_json::json;

fn origin(headers: &HeaderMap) -> anyhow::Result<String> {
    Ok(crate::api::handlers::identity::derive_rp(headers)?.origin)
}
// Only the trusted Home/System caller can use its opaque capsule origin for
// management. Signed-out authentication keeps the same-origin front door.
pub(super) fn management_origin(
    state: &GatewayState,
    headers: &HeaderMap,
) -> anyhow::Result<String> {
    if headers.get("origin").and_then(|v| v.to_str().ok()) == Some("null") {
        actor(state, headers)?;
        let mut admitted = headers.clone();
        admitted.remove("origin");
        return origin(&admitted);
    }
    origin(headers)
}
fn actor(
    state: &GatewayState,
    headers: &HeaderMap,
) -> anyhow::Result<(RequiredHomeLaunchToken, AuthSessionGrantV1)> {
    let launch = require_home_launch_token_binding(
        &state.data_dir,
        headers,
        &[HOME_CAPSULE_ID, SYSTEM_CAPSULE_ID],
    )?;
    let grant = crate::auth::load_active_session_grant(
        &home_launch_auth_data_dir(&state.data_dir),
        &launch.context.session_id,
        now_ts(),
    )?;
    Ok((launch, grant))
}
/// The session of the Home or System that asks.
pub(super) fn session(state: &GatewayState, headers: &HeaderMap) -> anyhow::Result<String> {
    Ok(actor(state, headers)?.1.session_id)
}
pub(super) fn approval_for_launch(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    request: &serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let id = request["ceremony_id"].as_str().ok_or(auth::Refused)?;
    let grant = crate::auth::load_active_session_grant(
        &home_launch_auth_data_dir(&state.data_dir),
        &launch.context.session_id,
        now_ts(),
    )?;
    let stored = auth::approval_intent(&home_launch_auth_data_dir(&state.data_dir), id, &grant)?;
    anyhow::ensure!(*request == stored, "wallet method request changed");
    Ok(stored)
}

#[derive(Debug)]
enum LockFailure {
    Removed(anyhow::Error),
    Cancelled(anyhow::Error),
}
impl std::fmt::Display for LockFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (action, error) = match self {
            Self::Removed(error) => (say!("server.the_wallet_method_was_removed"), error),
            Self::Cancelled(error) => (say!("server.wallet_sign_in_was_cancelled"), error),
        };
        #[cfg(unix)]
        if let Some(detail) = error.downcast_ref::<crate::wallet_key_custody::LockFailure>() {
            return write!(f, "{action} {}.", detail.to_string().trim_end_matches('.'));
        }
        let _ = error;
        write!(
            f,
            say!("server.action_home_could_not_finish_the_lock"),
            action = action
        )
    }
}
impl std::error::Error for LockFailure {}

fn response<T: Serialize>(result: anyhow::Result<T>) -> Response {
    let mut response = match result {
        Ok(value) => Json(value).into_response(),
        Err(error) if error.is::<gateway_walletconnect::AttemptCapacity>() => {
            let seconds = error
                .downcast_ref::<gateway_walletconnect::AttemptCapacity>()
                .expect("capacity")
                .retry_after_secs;
            (
                StatusCode::TOO_MANY_REQUESTS,
                [("retry-after", seconds.to_string())],
                Json(json!({"error":"wallet_attempts_busy"})),
            )
                .into_response()
        }
        Err(error) if error.is::<auth::Capacity>() => (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", "180")],
            Json(json!({"error":"wallet_attempts_busy"})),
        )
            .into_response(),
        Err(error) if error.is::<gateway_walletconnect::InternetOff>() => (
            StatusCode::FORBIDDEN,
            Json(json!({"error":error.to_string()})),
        )
            .into_response(),
        Err(error) if error.is::<LockFailure>() => {
            let status = match error.downcast_ref::<LockFailure>().expect("lock failure") {
                LockFailure::Removed(_) => "removed",
                LockFailure::Cancelled(_) => "cancelled",
            };
            (
                StatusCode::CONFLICT,
                Json(json!({
                    "status":status, "error":"wallet_lock_failed", "message":error.to_string()
                })),
            )
                .into_response()
        }
        Err(error) if error.is::<auth::Conflict>() => (
            StatusCode::CONFLICT,
            Json(json!({"error":"wallet_method_conflict"})),
        )
            .into_response(),
        Err(_) => (
            StatusCode::FORBIDDEN,
            Json(json!({"error":"wallet_signin_refused"})),
        )
            .into_response(),
    };
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
pub(super) async fn list(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    response(
        actor(&state, &headers)
            .and_then(|(_, a)| auth::list(&home_launch_auth_data_dir(&state.data_dir), &a)),
    )
}
pub(super) async fn method_begin(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<Begin>,
) -> Response {
    let result = async {
        let (_, a) = actor(&state, &headers)?;
        let _issue = gateway_walletconnect::issue_lock(&state).await;
        if input.connector == "wallet-walletconnect" && input.action == "add" {
            gateway_walletconnect::preflight(&state, false, Some(&a.session_id), None, None)
                .await?;
        }
        let result = auth::begin(
            &home_launch_auth_data_dir(&state.data_dir),
            &management_origin(&state, &headers)?,
            &load_existing_gateway_runtime_did(&state.data_dir).ok_or(auth::Refused)?,
            input,
            Some(a.clone()),
        )?;
        if result.attempt_token.is_some() {
            gateway_walletconnect::install_confirmation(&state, &result, &a.session_id).await?;
        }
        Ok::<_, anyhow::Error>(result)
    }
    .await;
    response(result)
}
pub(super) async fn method_complete(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<Complete>,
) -> Response {
    let result = async {
        let (launch, a) = actor(&state, &headers)?;
        // Authenticate browser ownership before consuming an approval.
        auth::intent(
            &home_launch_auth_data_dir(&state.data_dir),
            &input.ceremony_id,
            &input.browser_secret,
            &management_origin(&state, &headers)?,
            &a,
        )?;
        let result = auth::complete(
            &home_launch_auth_data_dir(&state.data_dir),
            &management_origin(&state, &headers)?,
            &input,
            Some(&a),
            |intent| {
                consume_passkey_step_up_token(
                    &state.data_dir,
                    &input.step_up_token,
                    &launch,
                    180,
                    auth::OPERATION,
                    intent,
                )
            },
        )?;
        // Removing a method revokes the sessions it signed in; their person's
        // cached frame shells go before any later step can fail.
        let (locked, closed) = if result["status"] == "removed" {
            super::drop_frame_shells_for(&a.principal_id).await;
            super::end_ended_browser_holds_of_principal(&state, &a.principal_id).await;
            let closed =
                gateway_walletconnect::cancel_principal_sockets(&state, &a.principal_id).await;
            let locked = super::super::auth_gateway::lock_wallet_when_no_owner_remains(
                &state,
                Some(&a.principal_id),
            )
            .await;
            (locked, closed)
        } else {
            (Ok(()), Ok(()))
        };
        let retired = gateway_walletconnect::retire_inactive_attempts(&state).await;
        locked.map_err(LockFailure::Removed)?;
        closed.and(retired)?;
        Ok::<_, anyhow::Error>(result)
    }
    .await;
    response(result)
}
pub(super) async fn signin_begin(
    State(state): State<GatewayState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
    Json(input): Json<Begin>,
) -> Response {
    let result = async {
        let local =
            super::super::auth_gateway::local_first_owner_registration(&headers, peer.map(|p| p.0));
        let source =
            super::super::auth_gateway::signin_source(&state.data_dir, &headers, peer.map(|p| p.0))
                .map(|peer| peer.ip());
        let _issue = gateway_walletconnect::issue_lock(&state).await;
        if input.connector == "wallet-walletconnect" {
            gateway_walletconnect::preflight(&state, local, None, None, source).await?;
        }
        let result = auth::begin_for_peer(
            &home_launch_auth_data_dir(&state.data_dir),
            &origin(&headers)?,
            &load_existing_gateway_runtime_did(&state.data_dir).ok_or(auth::Refused)?,
            input,
            None,
            source,
        )?;
        if result.attempt_token.is_some() {
            gateway_walletconnect::install_attempt(&state, &result, local, source).await?;
        }
        Ok::<_, anyhow::Error>(result)
    }
    .await;
    response(result)
}
pub(super) async fn signin_complete(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<Complete>,
) -> Response {
    let before = super::super::auth_gateway::browser_session(&state, &headers);
    let result = async {
        let auth_dir = home_launch_auth_data_dir(&state.data_dir);
        let origin = origin(&headers)?;
        let value = {
            #[cfg(unix)]
            let _undecided = super::super::auth_gateway::hold_lock(&state, before.as_ref()).await;
            // The old session ends once nothing refuses the new one, and before
            // it begins: a stop in between leaves no session that nobody has.
            if let Some(before) = &before {
                let ready = auth::try_signin(&auth_dir, &origin, &input)?;
                if ready["session_id"] != *before.session_id() {
                    super::super::auth_gateway::end_session_before(&state, before)?;
                }
            }
            let refused = |_: &serde_json::Value| Err(auth::Refused.into());
            auth::complete(&auth_dir, &origin, &input, None, refused)?
        };
        let grant: AuthSessionGrantV1 = serde_json::from_value(value)?;
        gateway_walletconnect::retire_attempt(&state, &input.ceremony_id).await?;
        let grant = crate::principal_did::bind_active(&auth_dir, &grant.session_id)?;
        // Revocation may have won while the relay closed; token issuance checks
        // the live grant once more through the common Home launch path.
        let home_token =
            issue_home_launch_token_for_auth_grant(&state.data_dir, HOME_CAPSULE_ID, &grant)?;
        let system_token =
            issue_home_launch_token_for_auth_grant(&state.data_dir, SYSTEM_CAPSULE_ID, &grant)?;
        let next = &grant.session_id;
        super::super::auth_gateway::end_browser_session(&state, before, next).await?;
        Ok::<_, anyhow::Error>((grant, home_token, system_token))
    }
    .await;
    match result {
        Ok((grant, home_token, system_token)) => {
            // Nobody unlocks a Home that opens by itself. What waited for its
            // owner goes on when they sign in, with a wallet too.
            #[cfg(unix)]
            if crate::HomeKeyVault::is_unlocked(&state.data_dir) {
                provision_deferred_default_evm_wallet(&state, &grant.session_id).await;
            }
            let mut response = response(Ok(
                json!({"schema":auth::SCHEMA,"principal_id":grant.principal_id,"proof_binding_id":grant.proof_binding_id,"session_id":grant.session_id,"principal_did":grant.principal_did,"expires_at":grant.expires_at,"app_token":home_token,"home_token":home_token,"system_token":system_token}),
            ));
            let secure = request_uses_tls(&headers);
            let answer = response.headers_mut();
            give_home_session_cookies(&state.data_dir, &headers, &home_token, secure, answer);
            response
        }
        Err(err) => response::<serde_json::Value>(Err(err)),
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Select {
    ceremony_id: String,
    browser_secret: String,
    address: String,
    chain_id: u64,
}
pub(super) async fn select(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<Select>,
) -> Response {
    let address = input.address.clone();
    let result = management_origin(&state, &headers).and_then(|o| {
        auth::select(
            &home_launch_auth_data_dir(&state.data_dir),
            &input.ceremony_id,
            &input.browser_secret,
            &o,
            input.address,
            input.chain_id,
        )
    });
    if let Ok(result) = &result {
        gateway_walletconnect::selected(&state, result, address, input.chain_id).await;
    }
    response(result)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Cancel {
    ceremony_id: String,
    browser_secret: String,
}
pub(super) async fn cancel(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<Cancel>,
) -> Response {
    let result = async {
        let revoked = auth::cancel(
            &home_launch_auth_data_dir(&state.data_dir),
            &input.ceremony_id,
            &input.browser_secret,
            &management_origin(&state, &headers)?,
        )?;
        // Cancelling a committed sign-in revokes its session; that person's
        // cached frame shells go before any later step can fail.
        let (locked, closed) = if let Some(principal) = revoked.as_deref() {
            super::drop_frame_shells_for(principal).await;
            super::end_ended_browser_holds_of_principal(&state, principal).await;
            let closed = gateway_walletconnect::cancel_principal_sockets(&state, principal).await;
            let locked = super::super::auth_gateway::lock_wallet_when_no_owner_remains(
                &state,
                Some(principal),
            )
            .await;
            (locked, closed)
        } else {
            (Ok(()), Ok(()))
        };
        let retired = gateway_walletconnect::retire_attempt(&state, &input.ceremony_id).await;
        locked.map_err(LockFailure::Cancelled)?;
        closed.and(retired)?;
        Ok::<_, anyhow::Error>(json!({"status":"cancelled"}))
    }
    .await;
    response(result)
}
