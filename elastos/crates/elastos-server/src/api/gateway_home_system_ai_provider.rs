#[cfg(test)]
use std::cell::RefCell;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use axum::Json;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

use super::*;

pub(super) fn hosted_setup_gate(
    data_dir: &std::path::Path,
) -> std::sync::Arc<tokio::sync::Mutex<()>> {
    static GATES: OnceLock<crate::api::model_provider_config::HostedHomeGates> = OnceLock::new();
    crate::api::model_provider_config::hosted_home_gate(&GATES, data_dir)
}

async fn discard_staged_setup(
    data_dir: &std::path::Path,
    id: &str,
    authorize: impl Fn() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let _guard = hosted_setup_gate(data_dir).lock_owned().await;
    #[cfg(unix)]
    let _transition = crate::api::model_provider_egress_decision::transition_gate(data_dir)
        .lock_owned()
        .await;
    authorize()?;
    crate::api::model_provider_config::require_staged_hosted_key(data_dir, id)?;
    #[cfg(unix)]
    let _ended = crate::api::model_provider_egress_decision::end_offer(data_dir, id)?;
    #[cfg(unix)]
    let _end = if _ended > 0 {
        Some(crate::api::hosted_egress_admission::begin_hosted_end(data_dir, id).await)
    } else {
        None
    };
    authorize()?;
    crate::api::model_provider_config::discard_staged_hosted_key(data_dir, id)?;
    #[cfg(unix)]
    let _cleanup_end = if _end.is_none() {
        Some(crate::api::hosted_egress_admission::begin_hosted_end(data_dir, id).await)
    } else {
        None
    };
    Ok(())
}

/// The model service has no way out now, so nothing is set up and nothing leaves.
const HOSTED_EXTERNAL_HTTPS_PAUSED: &str = say!("server.online_ai_models_are_off_because_their");
/// Without a closed box for that service there is no safe way out at all.
#[cfg(any(target_os = "macos", target_os = "linux"))]
const HOSTED_NO_CLOSED_BOX: &str = say!("server.online_ai_models_are_off_on_this_computer_its");
#[cfg(any(test, target_os = "macos", target_os = "linux"))]
const HOSTED_CONNECTION_PENDING: &str = say!("server.approve_this_hosted_connection_in_inbox_then");
#[cfg(any(test, target_os = "macos", target_os = "linux"))]
const HOSTED_CONNECTION_DENIED: &str = say!("server.the_hosted_connection_request_was_denied_try");
#[cfg(any(test, target_os = "macos", target_os = "linux"))]
const HOSTED_ACCESS_CLOSED: &str = say!("server.hosted_access_was_denied_or_ended_review");
#[cfg(any(test, target_os = "macos", target_os = "linux"))]
const HOSTED_CONNECTION_ENDED: &str = say!("server.hosted_https_was_ended_on_this_home_start_a");
#[cfg(any(test, target_os = "macos", target_os = "linux"))]
const HOSTED_CONNECTION_ROUTE_BLOCKED: &str =
    say!("server.runtime_blocked_this_hosted_route_review_the");
#[cfg(any(test, target_os = "macos", target_os = "linux"))]
const HOSTED_CONNECTION_CHECK_FAILED: &str = say!("server.this_home_could_not_check_the_hosted");
#[cfg(any(test, target_os = "macos", target_os = "linux"))]
const HOSTED_CONNECTION_NETWORK_FAILED: &str =
    say!("server.hosted_https_could_not_reach_the_host_try");

#[cfg(any(test, target_os = "macos", target_os = "linux"))]
fn hosted_transport_error(err: anyhow::Error) -> anyhow::Error {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if let Some(reason) = err.downcast_ref::<crate::carrier_www::WwwRefusal>() {
        use crate::carrier_www::WwwRefusal::*;
        return ai_provider_request_error(match reason {
            WwwOff => say!("server.www_is_off_open_system_models_web_access"),
            HostNotAllowed => say!("server.this_host_is_not_allowed_open_system_models"),
            PolicyUnavailable => {
                say!("server.the_www_policy_is_unavailable_open_system")
            }
        });
    }
    let message = match err.to_string().as_str() {
        "hosted egress requires an Inbox decision" => HOSTED_CONNECTION_PENDING,
        "hosted connection request was denied" => HOSTED_CONNECTION_DENIED,
        "hosted egress request was denied or ended" => HOSTED_ACCESS_CLOSED,
        "hosted access ended during send" | "hosted access is ending" => HOSTED_CONNECTION_ENDED,
        "hosted validation destination unavailable"
        | "hosted validation redirect denied"
        | "hosted destination unavailable" => HOSTED_CONNECTION_ROUTE_BLOCKED,
        _ if err.downcast_ref::<reqwest::Error>().is_some()
            || err.downcast_ref::<std::io::Error>().is_some()
            || err.downcast_ref::<tokio::time::error::Elapsed>().is_some() =>
        {
            HOSTED_CONNECTION_NETWORK_FAILED
        }
        _ => HOSTED_CONNECTION_CHECK_FAILED,
    };
    ai_provider_request_error(message)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AiProviderRequestError(&'static str);

impl std::fmt::Display for AiProviderRequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for AiProviderRequestError {}

fn ai_provider_request_error(message: &'static str) -> anyhow::Error {
    AiProviderRequestError(message).into()
}

pub(super) fn ai_provider_request_message(err: &anyhow::Error) -> Option<&'static str> {
    err.downcast_ref::<AiProviderRequestError>()
        .map(|error| error.0)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AiProviderValidateRequest {
    provider: String,
    api_key: String,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AiProviderSaveRequest {
    provider: String,
    api_key: String,
    model: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    id: Option<String>,
    /// At most this many requests in a day; 0 is no daily limit.
    #[serde(default)]
    daily_requests: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AiProviderShareRequest {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    enabled: bool,
    #[serde(default)]
    terms_ack: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AiProviderDeleteRequest {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    provider: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
struct DiscoveredModel {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    privacy: Option<String>,
}

#[derive(Debug, Serialize)]
struct AiProviderValidateResponse {
    valid: bool,
    models: Vec<DiscoveredModel>,
}

#[cfg(test)]
thread_local! {
    static OPENROUTER_MODELS_DOUBLE: RefCell<Option<OpenRouterModelsDouble>> = const { RefCell::new(None) };
    static OPENROUTER_KEY_DOUBLE: RefCell<Option<(reqwest::StatusCode, Vec<u8>)>> = const { RefCell::new(None) };
    static VENICE_AUTH_DOUBLE: RefCell<Option<VeniceAuthDouble>> = const { RefCell::new(None) };
    static VENICE_MODELS_DOUBLE: RefCell<Option<Vec<DiscoveredModel>>> = const { RefCell::new(None) };
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) enum OpenRouterModelsDouble {
    InvalidKey,
    Models(Vec<String>),
    #[cfg(unix)]
    AwaitEnd,
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) enum VeniceAuthDouble {
    InvalidKey,
    Denied,
    Permitted,
}

#[cfg(test)]
pub(crate) fn install_openrouter_models_double(double: OpenRouterModelsDouble) {
    OPENROUTER_MODELS_DOUBLE.with(|slot| *slot.borrow_mut() = Some(double));
}

/// Answer the OpenRouter key endpoint with this upstream status and body.
/// Without it the key endpoint accepts the key.
#[cfg(test)]
pub(crate) fn install_openrouter_key_response(status: reqwest::StatusCode, body: &[u8]) {
    OPENROUTER_KEY_DOUBLE.with(|slot| *slot.borrow_mut() = Some((status, body.to_vec())));
}

#[cfg(test)]
pub(crate) fn install_venice_validate_double(
    auth: VeniceAuthDouble,
    models: Option<Vec<(String, Option<String>)>>,
) {
    VENICE_AUTH_DOUBLE.with(|slot| *slot.borrow_mut() = Some(auth));
    VENICE_MODELS_DOUBLE.with(|slot| {
        *slot.borrow_mut() = models.map(|models| {
            models
                .into_iter()
                .map(|(id, privacy)| DiscoveredModel { id, privacy })
                .collect()
        });
    });
}

#[cfg(test)]
pub(crate) fn clear_hosted_ai_validate_doubles() {
    OPENROUTER_MODELS_DOUBLE.with(|slot| *slot.borrow_mut() = None);
    OPENROUTER_KEY_DOUBLE.with(|slot| *slot.borrow_mut() = None);
    VENICE_AUTH_DOUBLE.with(|slot| *slot.borrow_mut() = None);
    VENICE_MODELS_DOUBLE.with(|slot| *slot.borrow_mut() = None);
}

pub(super) fn require_system_admin(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> anyhow::Result<HomeLaunchTokenContext> {
    let context = require_home_launch_token_context(data_dir, headers, SYSTEM_CAPSULE_ID)?;
    super::gateway_home_system::require_admin_signin_principal(data_dir, &context).map_err(
        |err| {
            if err.to_string() == "admin sign-in required" {
                anyhow::anyhow!("admin passkey required")
            } else {
                err
            }
        },
    )?;
    Ok(context)
}

pub(super) fn require_system_passkey_admin(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> anyhow::Result<HomeLaunchTokenContext> {
    let context = require_system_admin(data_dir, headers)?;
    super::gateway_home_system::require_admin_principal(
        &home_launch_auth_data_dir(data_dir),
        &context,
    )?;
    Ok(context)
}

fn parse_provider(value: &str) -> anyhow::Result<crate::api::HostedAiProvider> {
    crate::api::HostedAiProvider::parse(value)
        .map_err(|_| ai_provider_request_error("invalid AI provider"))
}

fn invalid_key(provider: crate::api::HostedAiProvider) -> anyhow::Error {
    match provider {
        crate::api::HostedAiProvider::OpenRouter => {
            ai_provider_request_error("invalid OpenRouter key")
        }
        crate::api::HostedAiProvider::Venice => ai_provider_request_error("invalid Venice key"),
    }
}

fn invalid_model(provider: crate::api::HostedAiProvider) -> anyhow::Error {
    match provider {
        crate::api::HostedAiProvider::OpenRouter => {
            ai_provider_request_error("invalid OpenRouter model")
        }
        crate::api::HostedAiProvider::Venice => ai_provider_request_error("invalid Venice model"),
    }
}

fn normalize_secret(provider: crate::api::HostedAiProvider, value: &str) -> anyhow::Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(invalid_key(provider));
    }
    Ok(trimmed.to_string())
}

fn normalize_model(provider: crate::api::HostedAiProvider, value: &str) -> anyhow::Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(invalid_model(provider));
    }
    Ok(trimmed.to_string())
}

/// The model list is public, so only the key endpoint, which requires the key,
/// can tell whether OpenRouter accepts it.
#[cfg(any(test, target_os = "macos", target_os = "linux"))]
fn openrouter_key_response(status: reqwest::StatusCode, bytes: &[u8]) -> anyhow::Result<()> {
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(invalid_key(crate::api::HostedAiProvider::OpenRouter));
    }
    let unavailable = || anyhow::anyhow!("OpenRouter validation unavailable");
    if !status.is_success() {
        return Err(unavailable());
    }
    let payload: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| unavailable())?;
    payload
        .get("data")
        .filter(|data| data.is_object())
        .map(|_| ())
        .ok_or_else(unavailable)
}

/// Only the provider's auth rejection means the key is invalid; any other
/// unusable answer is an unavailable provider, not a verdict on the key.
#[cfg(any(test, target_os = "macos", target_os = "linux"))]
fn openrouter_models_response(
    status: reqwest::StatusCode,
    bytes: &[u8],
) -> anyhow::Result<Vec<DiscoveredModel>> {
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(invalid_key(crate::api::HostedAiProvider::OpenRouter));
    }
    if !status.is_success() {
        return Err(anyhow::anyhow!("OpenRouter validation unavailable"));
    }
    parse_openrouter_models_body(bytes)
}

#[cfg(any(test, target_os = "macos", target_os = "linux"))]
fn venice_access_response(status: reqwest::StatusCode, bytes: &[u8]) -> anyhow::Result<bool> {
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(invalid_key(crate::api::HostedAiProvider::Venice));
    }
    if !status.is_success() {
        return Err(anyhow::anyhow!("Venice validation unavailable"));
    }
    parse_venice_rate_limits_body(bytes)
}

#[cfg(any(test, target_os = "macos", target_os = "linux"))]
fn parse_openrouter_models_body(bytes: &[u8]) -> anyhow::Result<Vec<DiscoveredModel>> {
    let unavailable = || anyhow::anyhow!("OpenRouter validation unavailable");
    let payload: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| unavailable())?;
    let Some(data) = payload.get("data").and_then(serde_json::Value::as_array) else {
        return Err(unavailable());
    };
    let mut models = Vec::new();
    for entry in data {
        let Some(id) = entry.get("id").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let id = id.trim();
        // Discovery admits text models only. Decision models (Jev) stay out of
        // System while Approval Lens is hidden.
        let text = entry
            .pointer("/architecture/output_modalities")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|items| {
                items.iter().any(|item| item.as_str() == Some("text"))
                    && !items.iter().any(|item| item.as_str() == Some("decisions"))
            });
        if !id.is_empty() && !id.starts_with('~') && !id.starts_with("typesafe/jev-") && text {
            models.push(DiscoveredModel {
                id: id.to_string(),
                privacy: None,
            });
        }
    }
    Ok(models)
}

#[cfg(any(test, target_os = "macos", target_os = "linux"))]
fn parse_venice_rate_limits_body(bytes: &[u8]) -> anyhow::Result<bool> {
    let payload: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|_| anyhow::anyhow!("Venice validation unavailable"))?;
    payload
        .get("data")
        .and_then(|data| data.get("accessPermitted"))
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| anyhow::anyhow!("Venice validation unavailable"))
}

#[cfg(any(test, target_os = "macos", target_os = "linux"))]
fn parse_venice_models_body(bytes: &[u8]) -> anyhow::Result<Vec<DiscoveredModel>> {
    let unavailable = || anyhow::anyhow!("Venice validation unavailable");
    let payload: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| unavailable())?;
    let Some(data) = payload.get("data").and_then(serde_json::Value::as_array) else {
        return Err(unavailable());
    };
    let mut models = Vec::new();
    for entry in data {
        let Some(id) = entry.get("id").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
        let privacy = entry
            .get("model_spec")
            .and_then(|spec| spec.get("privacy"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        models.push(DiscoveredModel {
            id: id.to_string(),
            privacy,
        });
    }
    Ok(models)
}

async fn check_openrouter_key(
    data_dir: &std::path::Path,
    api_key: &str,
    owner_proof_binding_id: &str,
    connection_id: &str,
) -> anyhow::Result<()> {
    #[cfg(test)]
    {
        let _ = (data_dir, api_key, owner_proof_binding_id, connection_id);
        match OPENROUTER_KEY_DOUBLE.with(|slot| slot.borrow().clone()) {
            Some((status, body)) => openrouter_key_response(status, &body),
            None => Ok(()),
        }
    }
    #[cfg(all(not(test), any(target_os = "macos", target_os = "linux")))]
    {
        let (status, bytes) = crate::api::model_provider_egress::fetch_validation_for_connection(
            data_dir,
            crate::api::model_provider_egress::ValidationEndpoint::OpenRouterKey,
            api_key,
            owner_proof_binding_id,
            connection_id,
        )
        .await
        .map_err(hosted_transport_error)?;
        openrouter_key_response(status, &bytes)
    }
    #[cfg(all(not(test), not(any(target_os = "macos", target_os = "linux"))))]
    {
        let _ = (data_dir, api_key, owner_proof_binding_id, connection_id);
        Err(ai_provider_request_error(HOSTED_EXTERNAL_HTTPS_PAUSED))
    }
}

async fn fetch_openrouter_models(
    data_dir: &std::path::Path,
    api_key: &str,
    owner_proof_binding_id: &str,
    connection_id: &str,
) -> anyhow::Result<Vec<DiscoveredModel>> {
    #[cfg(test)]
    let _ = owner_proof_binding_id;
    #[cfg(test)]
    {
        let _ = (data_dir, connection_id);
        let _ = api_key;
        let double = OPENROUTER_MODELS_DOUBLE.with(|slot| slot.borrow().clone());
        match double {
            Some(OpenRouterModelsDouble::InvalidKey) => {
                Err(ai_provider_request_error("invalid OpenRouter key"))
            }
            Some(OpenRouterModelsDouble::Models(models)) => Ok(models
                .iter()
                .map(|id| DiscoveredModel {
                    id: id.clone(),
                    privacy: None,
                })
                .collect()),
            #[cfg(unix)]
            Some(OpenRouterModelsDouble::AwaitEnd) => {
                let gate =
                    crate::api::hosted_egress_admission::admission_gate(data_dir, connection_id);
                let _admission = gate.lock.read().await;
                let mut ended = gate.changed.subscribe();
                ended.borrow_and_update();
                ended.changed().await?;
                Err(hosted_transport_error(anyhow::anyhow!(
                    "hosted access ended during send"
                )))
            }
            None => Err(anyhow::anyhow!("OpenRouter validation transport unset")),
        }
    }
    #[cfg(all(not(test), any(target_os = "macos", target_os = "linux")))]
    {
        let (status, bytes) = crate::api::model_provider_egress::fetch_validation_for_connection(
            data_dir,
            crate::api::model_provider_egress::ValidationEndpoint::OpenRouterModels,
            api_key,
            owner_proof_binding_id,
            connection_id,
        )
        .await
        .map_err(hosted_transport_error)?;
        openrouter_models_response(status, &bytes)
    }
    #[cfg(all(not(test), not(any(target_os = "macos", target_os = "linux"))))]
    {
        let _ = (data_dir, api_key, owner_proof_binding_id, connection_id);
        Err(ai_provider_request_error(HOSTED_EXTERNAL_HTTPS_PAUSED))
    }
}

async fn fetch_venice_access(
    data_dir: &std::path::Path,
    api_key: &str,
    owner_proof_binding_id: &str,
    connection_id: &str,
) -> anyhow::Result<bool> {
    #[cfg(test)]
    let _ = owner_proof_binding_id;
    #[cfg(test)]
    {
        let _ = (data_dir, connection_id);
        let _ = api_key;
        VENICE_AUTH_DOUBLE.with(|slot| match slot.borrow().as_ref() {
            Some(VeniceAuthDouble::InvalidKey) => {
                Err(ai_provider_request_error("invalid Venice key"))
            }
            Some(VeniceAuthDouble::Denied) => Ok(false),
            Some(VeniceAuthDouble::Permitted) => Ok(true),
            None => Err(anyhow::anyhow!("Venice validation transport unset")),
        })
    }
    #[cfg(all(not(test), any(target_os = "macos", target_os = "linux")))]
    {
        let (status, bytes) = crate::api::model_provider_egress::fetch_validation_for_connection(
            data_dir,
            crate::api::model_provider_egress::ValidationEndpoint::VeniceAccess,
            api_key,
            owner_proof_binding_id,
            connection_id,
        )
        .await
        .map_err(hosted_transport_error)?;
        venice_access_response(status, &bytes)
    }
    #[cfg(all(not(test), not(any(target_os = "macos", target_os = "linux"))))]
    {
        let _ = (data_dir, api_key, owner_proof_binding_id, connection_id);
        Err(ai_provider_request_error(HOSTED_EXTERNAL_HTTPS_PAUSED))
    }
}

async fn fetch_venice_models(
    data_dir: &std::path::Path,
    api_key: &str,
    owner_proof_binding_id: &str,
    connection_id: &str,
) -> anyhow::Result<Vec<DiscoveredModel>> {
    #[cfg(test)]
    let _ = owner_proof_binding_id;
    #[cfg(test)]
    {
        let _ = (data_dir, connection_id);
        let _ = api_key;
        VENICE_MODELS_DOUBLE.with(|slot| match slot.borrow().as_ref() {
            Some(models) => Ok(models.clone()),
            None => Err(anyhow::anyhow!("Venice models transport unset")),
        })
    }
    #[cfg(all(not(test), any(target_os = "macos", target_os = "linux")))]
    {
        let (status, bytes) = crate::api::model_provider_egress::fetch_validation_for_connection(
            data_dir,
            crate::api::model_provider_egress::ValidationEndpoint::VeniceModels,
            api_key,
            owner_proof_binding_id,
            connection_id,
        )
        .await
        .map_err(hosted_transport_error)?;
        if !status.is_success() {
            return Err(anyhow::anyhow!("Venice validation unavailable"));
        }
        parse_venice_models_body(&bytes)
    }
    #[cfg(all(not(test), not(any(target_os = "macos", target_os = "linux"))))]
    {
        let _ = (data_dir, api_key, owner_proof_binding_id, connection_id);
        Err(ai_provider_request_error(HOSTED_EXTERNAL_HTTPS_PAUSED))
    }
}

async fn validate_hosted_key(
    data_dir: &std::path::Path,
    provider: crate::api::HostedAiProvider,
    api_key: &str,
    owner_proof_binding_id: &str,
    connection_id: &str,
) -> anyhow::Result<Vec<DiscoveredModel>> {
    let api_key = normalize_secret(provider, api_key)?;
    match provider {
        crate::api::HostedAiProvider::OpenRouter => {
            check_openrouter_key(data_dir, &api_key, owner_proof_binding_id, connection_id).await?;
            fetch_openrouter_models(data_dir, &api_key, owner_proof_binding_id, connection_id).await
        }
        crate::api::HostedAiProvider::Venice => {
            if !fetch_venice_access(data_dir, &api_key, owner_proof_binding_id, connection_id)
                .await?
            {
                return Err(invalid_key(provider));
            }
            fetch_venice_models(data_dir, &api_key, owner_proof_binding_id, connection_id).await
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ApprovalLensRequest {
    id: String,
}

pub(super) async fn system_approval_lens_revoke(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(req): Json<ApprovalLensRequest>,
) -> Response {
    if let Err(err) = require_system_passkey_admin(&state.data_dir, &headers) {
        return system_error_response(err);
    }
    #[cfg(unix)]
    let _transition = crate::api::model_provider_egress_decision::transition_gate(&state.data_dir)
        .lock_owned()
        .await;
    if let Err(err) = require_system_passkey_admin(&state.data_dir, &headers) {
        return system_error_response(err);
    }
    #[cfg(unix)]
    let ended_https =
        match crate::api::model_provider_egress_decision::end_offer(&state.data_dir, &req.id) {
            Ok(count) => count,
            Err(err) => return system_error_response(err),
        };
    #[cfg(not(unix))]
    {
        let _ = &req.id;
        return system_error_response(
            std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "unsupported on this platform",
            )
            .into(),
        );
    }
    #[cfg(unix)]
    {
        let jev_active = crate::jev_approval_lens::approved_connection(&state.data_dir, &req.id);
        let ended_jev = if jev_active {
            crate::jev_approval_lens::end_connection_approval(&state.data_dir, &req.id)
        } else {
            Ok(())
        };
        // Commit the owner's authority change before cancelling admitted sends.
        let _end = if ended_https > 0 {
            Some(
                crate::api::hosted_egress_admission::begin_hosted_end(&state.data_dir, &req.id)
                    .await,
            )
        } else {
            None
        };
        if let Err(err) = ended_jev {
            return system_error_response(err);
        }
        if ended_https == 0 && !jev_active {
            return system_error_response(anyhow::anyhow!(
                "hosted connection has no active approval"
            ));
        }
        Json(serde_json::json!({ "offer_id": req.id, "approval": "ended" })).into_response()
    }
}

/// Whether online models can be set up and used on this Home now. The model
/// service must be registered, and Home must serve the one way out of its box.
async fn hosted_setup_ready(state: &GatewayState) -> Result<(), &'static str> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use crate::api::model_provider_egress::{broker_state, BrokerMissing};
        let Some(registry) = &state.provider_registry else {
            // Fixtures without a registry answer for the other side themselves.
            return if cfg!(test) {
                Ok(())
            } else {
                Err(HOSTED_EXTERNAL_HTTPS_PAUSED)
            };
        };
        match broker_state(&state.data_dir) {
            Err(BrokerMissing::NoBox) => return Err(HOSTED_NO_CLOSED_BOX),
            Err(BrokerMissing::NotRunning) => return Err(HOSTED_EXTERNAL_HTTPS_PAUSED),
            Ok(()) => {}
        }
        registry
            .registration_for_uri("localhost://model/offers")
            .await
            .map(|_| ())
            .ok_or(HOSTED_EXTERNAL_HTTPS_PAUSED)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = state;
        Err(HOSTED_EXTERNAL_HTTPS_PAUSED)
    }
}

async fn require_hosted_setup(state: &GatewayState, headers: &HeaderMap) -> anyhow::Result<()> {
    let ready = hosted_setup_ready(state).await;
    // That question can wait. Check the passkey again after it.
    require_system_passkey_admin(&state.data_dir, headers)?;
    ready.map_err(ai_provider_request_error)
}

/// The Inbox approval is one yes; the owner's list of web addresses is another.
/// A Home from before that list has only the first one.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn approved_connection_state(
    home: &std::path::Path,
    connection: &serde_json::Value,
) -> &'static str {
    let allowed = connection["provider"]
        .as_str()
        .and_then(|provider| parse_provider(provider).ok())
        .and_then(|provider| url::Url::parse(provider.chat_url()).ok())
        .and_then(|url| url.host_str().map(str::to_owned))
        .is_some_and(|host| crate::carrier_www::allows_host(home, &host));
    if allowed {
        "ready"
    } else {
        "web_access_required"
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[test]
fn an_approved_connection_is_ready_only_with_web_access() {
    let home = tempfile::tempdir().unwrap();
    let connection = |provider: &str| serde_json::json!({ "provider": provider });
    let state = |provider| approved_connection_state(home.path(), &connection(provider));
    // A Home from before the owner was asked has no list.
    assert_eq!(state("openrouter"), "web_access_required");
    let hosts = vec!["openrouter.ai".to_string()];
    crate::carrier_www::allow_hosts_if(home.path(), hosts, || Ok(true)).unwrap();
    assert_eq!(state("openrouter"), "ready");
    assert_eq!(state("venice"), "web_access_required");
}

pub(super) async fn system_ai_provider_get(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    if let Err(err) = require_system_admin(&state.data_dir, &headers) {
        return system_error_response(err);
    }
    match crate::api::ai_provider_status(&state.data_dir) {
        Ok(status) => {
            let mut result = serde_json::to_value(status).expect("serializable provider status");
            let can_change = require_system_passkey_admin(&state.data_dir, &headers).is_ok();
            result["can_change"] = serde_json::json!(can_change);
            let data_dir = state.data_dir.clone();
            match tokio::task::spawn_blocking(move || {
                super::gateway_home_system::system_shared_models(&data_dir, can_change)
            })
            .await
            {
                Ok(Ok(lines)) => {
                    result["shared_models"] = serde_json::json!(lines);
                }
                Ok(Err(_)) | Err(_) => {
                    result["shared_models_error"] =
                        serde_json::json!(super::gateway_home_system::SHARED_MODELS_UNREADABLE);
                }
            }
            let ready = hosted_setup_ready(&state).await;
            let mode = if ready.is_ok() {
                "consent_required"
            } else {
                "paused"
            };
            result["hosted_external_https"] = serde_json::json!(mode);
            result["hosted_external_https_reason"] = serde_json::json!(ready
                .err()
                .unwrap_or(say!("server.approve_each_hosted_connection_in_inbox")));
            if let Some(connections) = result
                .get_mut("connections")
                .and_then(serde_json::Value::as_array_mut)
            {
                for connection in connections {
                    connection["egress_state"] = serde_json::json!(mode);
                    let Some(id) = connection
                        .get("id")
                        .and_then(serde_json::Value::as_str)
                        .map(ToOwned::to_owned)
                    else {
                        continue;
                    };
                    #[cfg(unix)]
                    match crate::api::hosted_limits::allowance(&state.data_dir, &id) {
                        Ok(Some(day)) => {
                            connection["daily_requests"] = serde_json::json!(day.daily_requests);
                            connection["requests_today"] = serde_json::json!(day.used);
                            connection["daily_limit_reached"] = serde_json::json!(day.is_used_up());
                        }
                        Ok(None) => connection["daily_requests"] = serde_json::json!(0),
                        Err(_) => connection["daily_limit_unreadable"] = serde_json::json!(true),
                    }
                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    match crate::api::model_provider_egress::saved_connection_state(
                        &state.data_dir,
                        &id,
                    ) {
                        Ok(egress_state) => {
                            connection["egress_approval_state"] = serde_json::json!(egress_state);
                            if ready.is_ok() && egress_state == "approved" {
                                connection["egress_state"] = serde_json::json!(
                                    approved_connection_state(&state.data_dir, connection)
                                );
                            }
                        }
                        Err(_) => {
                            connection["egress_approval_state"] = serde_json::json!("unavailable")
                        }
                    }
                    if crate::jev_approval_lens::approved_connection(&state.data_dir, &id) {
                        connection["approval_state"] = serde_json::json!("approved");
                    }
                }
            }
            #[cfg(unix)]
            {
                let saved = result["connections"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|connection| connection["id"].as_str())
                    .collect::<std::collections::HashSet<_>>();
                let staged_connections =
                    match crate::api::model_provider_config::staged_hosted_connections(
                        &state.data_dir,
                    ) {
                        Ok(connections) => connections,
                        Err(err) => return system_error_response(err),
                    };
                let staged = staged_connections
                    .into_iter()
                    .map(|(id, provider)| {
                        let has_saved_model = saved.contains(id.as_str());
                        serde_json::json!({
                            "id": id,
                            "provider": provider,
                            "status": "needs_key_check",
                            "has_saved_model": has_saved_model,
                        })
                    })
                    .collect::<Vec<_>>();
                result["staged_connections"] = serde_json::json!(staged);
            }
            #[cfg(unix)]
            {
                result["validation_egress_approval_state"] = serde_json::json!({});
                for provider in ["openrouter", "venice"] {
                    let offer_id = format!("validation:{provider}");
                    let state_value = crate::api::model_provider_egress_decision::offer_state(
                        &state.data_dir,
                        &offer_id,
                    )
                    .unwrap_or("unavailable");
                    result["validation_egress_approval_state"][provider] =
                        serde_json::json!(state_value);
                }
            }
            Json(result).into_response()
        }
        Err(err) => system_error_response(err),
    }
}

pub(super) async fn system_ai_provider_validate(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(req): Json<AiProviderValidateRequest>,
) -> Response {
    let admin_proof_binding_id = match require_system_passkey_admin(&state.data_dir, &headers) {
        Ok(admin) => admin.proof_binding_id().map(str::to_string),
        Err(err) => return system_error_response(err),
    };
    let provider = match parse_provider(&req.provider) {
        Ok(provider) => provider,
        Err(err) => return system_error_response(err),
    };
    let connection_id = req
        .id
        .clone()
        .unwrap_or_else(|| format!("model:hosted-{:032x}", rand::random::<u128>()));
    let _setup = hosted_setup_gate(&state.data_dir).lock_owned().await;
    // Before the key is stored: without a way out it could not be checked.
    if let Err(err) = require_hosted_setup(&state, &headers).await {
        return system_error_response(err);
    }
    let api_key = match crate::api::model_provider_config::hosted_key_for_save(
        &state.data_dir,
        provider,
        Some(&connection_id),
        &req.api_key,
    ) {
        Ok(key) => key,
        Err(err) => return system_error_response(err),
    };
    let api_key = match normalize_secret(provider, &api_key) {
        Ok(key) => key,
        Err(err) => return system_error_response(err),
    };
    if let Err(err) = crate::api::model_provider_config::stage_hosted_key(
        &state.data_dir,
        provider,
        &connection_id,
        &api_key,
    ) {
        return system_error_response(err);
    }
    match validate_hosted_key(
        &state.data_dir,
        provider,
        &api_key,
        admin_proof_binding_id.as_deref().unwrap_or_default(),
        &connection_id,
    )
    .await
    {
        Ok(models) => Json(AiProviderValidateResponse {
            valid: true,
            models,
        })
        .into_response(),
        Err(err) => system_error_response(err),
    }
}

pub(super) async fn system_ai_provider_save(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(req): Json<AiProviderSaveRequest>,
) -> Response {
    let admin_proof_binding_id = match require_system_passkey_admin(&state.data_dir, &headers) {
        Ok(admin) => admin.proof_binding_id().map(str::to_string),
        Err(err) => return system_error_response(err),
    };
    let provider = match parse_provider(&req.provider) {
        Ok(provider) => provider,
        Err(err) => return system_error_response(err),
    };
    let connection_id = req
        .id
        .clone()
        .unwrap_or_else(|| format!("model:hosted-{:032x}", rand::random::<u128>()));
    let _setup = hosted_setup_gate(&state.data_dir).lock_owned().await;
    if let Err(err) = require_hosted_setup(&state, &headers).await {
        return system_error_response(err);
    }
    let api_key = match if req.api_key.trim().is_empty() {
        crate::api::model_provider_config::hosted_key_for_save(
            &state.data_dir,
            provider,
            Some(&connection_id),
            &req.api_key,
        )
    } else {
        normalize_secret(provider, &req.api_key)
    } {
        Ok(api_key) => api_key,
        Err(err) => return system_error_response(err),
    };
    let model = match normalize_model(provider, &req.model) {
        Ok(model) => model,
        Err(err) => return system_error_response(err),
    };
    if let Err(err) = crate::api::model_provider_config::stage_hosted_key(
        &state.data_dir,
        provider,
        &connection_id,
        &api_key,
    ) {
        return system_error_response(err);
    }
    let models = match validate_hosted_key(
        &state.data_dir,
        provider,
        &api_key,
        admin_proof_binding_id.as_deref().unwrap_or_default(),
        &connection_id,
    )
    .await
    {
        Ok(models) => models,
        Err(err) => return system_error_response(err),
    };
    let Some(selected) = models.iter().find(|entry| entry.id == model) else {
        return system_error_response(invalid_model(provider));
    };
    let name = req.name.clone().unwrap_or_default();
    let _model_share_guard = super::gateway_model_service::model_share_gate()
        .write()
        .await;
    if let Err(err) = require_system_passkey_admin(&state.data_dir, &headers) {
        return system_error_response(err);
    }
    // The limit is there before the connection can send anything.
    #[cfg(unix)]
    let known = crate::api::model_provider_config::operator_has_hosted_offer(
        &state.data_dir,
        &connection_id,
    );
    #[cfg(unix)]
    if let Err(err) = save_daily_limit(&state.data_dir, &connection_id, req.daily_requests, known) {
        return system_error_response(err);
    }
    #[cfg(not(unix))]
    let _ = req.daily_requests;
    let saved = crate::api::save_hosted_offer(
        &state.data_dir,
        state.provider_registry.as_deref(),
        crate::api::model_provider_config::HostedOfferSave {
            provider,
            api_key: &api_key,
            model: &model,
            expected_response_model: None,
            privacy: selected.privacy.as_deref(),
            name: &name,
            instance_id: Some(&connection_id),
        },
    )
    .await;
    match saved {
        Ok(status) => Json(status).into_response(),
        Err(err) => {
            // A connection that was not kept leaves no limit behind.
            #[cfg(unix)]
            if !crate::api::model_provider_config::operator_has_hosted_offer(
                &state.data_dir,
                &connection_id,
            ) {
                let _ = crate::api::hosted_limits::set(&state.data_dir, &connection_id, None);
            }
            system_error_response(err)
        }
    }
}

/// What the form's choice means. 0 is no daily limit. Without a choice a new
/// connection gets the usual limit, and a saved one keeps what it has.
#[cfg(unix)]
fn save_daily_limit(
    data_dir: &std::path::Path,
    offer_id: &str,
    choice: Option<u32>,
    known: bool,
) -> anyhow::Result<()> {
    use crate::api::hosted_limits::{set, DEFAULT_DAILY_REQUESTS, MAX_DAILY_REQUESTS};
    let limit = match choice {
        None if known => return Ok(()),
        None => Some(DEFAULT_DAILY_REQUESTS),
        Some(0) => None,
        Some(limit) if limit <= MAX_DAILY_REQUESTS => Some(limit),
        Some(_) => return Err(ai_provider_request_error(INVALID_DAILY_LIMIT)),
    };
    set(data_dir, offer_id, limit)
}

#[cfg(unix)]
const INVALID_DAILY_LIMIT: &str = say!("server.choose_a_daily_limit_of_at_most_100000");

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AiProviderLimitRequest {
    id: String,
    daily_requests: u32,
}

/// The owner changes how many requests a connection may send in a day. It holds
/// for the next request; the key is not checked again.
pub(super) async fn system_ai_provider_limit(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(req): Json<AiProviderLimitRequest>,
) -> Response {
    if let Err(err) = require_system_passkey_admin(&state.data_dir, &headers) {
        return system_error_response(err);
    }
    let _setup = hosted_setup_gate(&state.data_dir).lock_owned().await;
    if let Err(err) = require_system_passkey_admin(&state.data_dir, &headers) {
        return system_error_response(err);
    }
    if !crate::api::model_provider_config::operator_has_hosted_offer(&state.data_dir, &req.id) {
        return system_error_response(ai_provider_request_error("hosted connection is required"));
    }
    #[cfg(unix)]
    let saved = save_daily_limit(&state.data_dir, &req.id, Some(req.daily_requests), true);
    #[cfg(not(unix))]
    let saved: anyhow::Result<()> = {
        let _ = req.daily_requests;
        Err(ai_provider_request_error(HOSTED_EXTERNAL_HTTPS_PAUSED))
    };
    match saved {
        Ok(()) => Json(serde_json::json!({ "id": req.id, "daily_requests": req.daily_requests }))
            .into_response(),
        Err(err) => system_error_response(err),
    }
}

fn resolve_hosted_instance_id(
    data_dir: &std::path::Path,
    id: Option<&str>,
    provider: Option<&str>,
) -> anyhow::Result<String> {
    if let Some(id) = id.map(str::trim).filter(|value| !value.is_empty()) {
        return Ok(id.to_string());
    }
    let provider = parse_provider(provider.unwrap_or_default())?;
    let status = crate::api::ai_provider_status(data_dir)?;
    let matches = status
        .connections
        .into_iter()
        .filter(|connection| connection.provider == provider.as_str())
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [connection] => Ok(connection.id.clone()),
        [] => Err(anyhow::anyhow!("hosted connection is required")),
        _ => Err(anyhow::anyhow!("hosted instance id is required")),
    }
}

/// The removal has a task of its own: a page that closes while it waits for
/// open requests does not stop it before the key is deleted.
pub(super) async fn system_ai_provider_delete(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(req): Json<AiProviderDeleteRequest>,
) -> Response {
    if let Err(err) = require_system_passkey_admin(&state.data_dir, &headers) {
        return system_error_response(err);
    }
    tokio::spawn(remove_ai_connection(state, headers, req))
        .await
        .unwrap_or_else(|err| system_error_response(err.into()))
}

async fn remove_ai_connection(
    state: GatewayState,
    headers: HeaderMap,
    req: AiProviderDeleteRequest,
) -> Response {
    let _setup = hosted_setup_gate(&state.data_dir).lock_owned().await;
    #[cfg(unix)]
    let _transition = crate::api::model_provider_egress_decision::transition_gate(&state.data_dir)
        .lock_owned()
        .await;
    if let Err(err) = require_system_passkey_admin(&state.data_dir, &headers) {
        return system_error_response(err);
    }
    let offer_id = match resolve_hosted_instance_id(
        &state.data_dir,
        req.id.as_deref(),
        req.provider.as_deref(),
    ) {
        Ok(offer_id) => offer_id,
        Err(err) => return system_error_response(err),
    };
    #[cfg(unix)]
    let _ended =
        match crate::api::model_provider_egress_decision::end_offer(&state.data_dir, &offer_id) {
            Ok(ended) => ended,
            Err(err) => return system_error_response(err),
        };
    #[cfg(unix)]
    let _end = if _ended > 0 {
        Some(
            crate::api::hosted_egress_admission::begin_hosted_end(&state.data_dir, &offer_id).await,
        )
    } else {
        None
    };
    let _model_share_guard = super::gateway_model_service::model_share_gate()
        .write()
        .await;
    if let Err(err) = require_system_passkey_admin(&state.data_dir, &headers) {
        return system_error_response(err);
    }
    let removed = match crate::api::model_provider_config::remove_hosted_offer_configuration(
        &state.data_dir,
        &offer_id,
    ) {
        Ok(removed) => removed,
        Err(err) => return system_error_response(err),
    };
    super::gateway_model_service::end_open_runs(&state.data_dir).await;
    #[cfg(unix)]
    let _removal_end = if _end.is_none() {
        Some(
            crate::api::hosted_egress_admission::begin_hosted_end(&state.data_dir, &offer_id).await,
        )
    } else {
        None
    };
    if let Err(err) = require_system_passkey_admin(&state.data_dir, &headers) {
        return system_error_response(err);
    }
    match crate::api::model_provider_config::finish_hosted_offer_removal(
        &state.data_dir,
        state.provider_registry.as_deref(),
        &offer_id,
        removed,
    )
    .await
    {
        Ok(status) => Json(status).into_response(),
        Err(err) => system_error_response(err),
    }
}

pub(super) async fn system_ai_provider_discard_staged(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(req): Json<AiProviderDeleteRequest>,
) -> Response {
    if let Err(err) = require_system_passkey_admin(&state.data_dir, &headers) {
        return system_error_response(err);
    }
    let Some(id) = req.id.as_deref() else {
        return system_error_response(anyhow::anyhow!("staged hosted connection id required"));
    };
    match discard_staged_setup(&state.data_dir, id, || {
        require_system_passkey_admin(&state.data_dir, &headers).map(|_| ())
    })
    .await
    {
        Ok(()) => Json(serde_json::json!({"discarded": true})).into_response(),
        Err(err) => system_error_response(err),
    }
}

pub(super) async fn system_ai_provider_share(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(req): Json<AiProviderShareRequest>,
) -> Response {
    if let Err(err) = require_system_passkey_admin(&state.data_dir, &headers) {
        return system_error_response(err);
    }
    if req.id.as_deref().map(str::trim) == Some(super::MODEL_LOCAL_OFFER) {
        if req.enabled {
            return system_error_response(ai_provider_request_error("sharing cannot start here"));
        }
        // Lock order: model_share_gate write, then the Services mutation lock
        // inside stop_local_model_share. Same order as services_offer_update.
        let model_share_guard = super::gateway_model_service::model_share_gate()
            .write()
            .await;
        let data_dir = state.data_dir.clone();
        let stopped = tokio::task::spawn_blocking(move || {
            require_system_passkey_admin(&data_dir, &headers)?;
            super::gateway_home_system::stop_local_model_share(&data_dir)?;
            crate::api::ai_provider_status(&data_dir)
        })
        .await;
        // Also after an error: one account may have stopped, and another not.
        drop(model_share_guard);
        super::gateway_model_service::end_open_runs(&state.data_dir).await;
        return match stopped {
            Ok(Ok(status)) => Json(status).into_response(),
            Ok(Err(err)) => system_error_response(err),
            Err(_) => system_error_response(anyhow::anyhow!("Services state is unavailable")),
        };
    }
    let offer_id = match resolve_hosted_instance_id(
        &state.data_dir,
        req.id.as_deref(),
        req.provider.as_deref(),
    ) {
        Ok(offer_id) => offer_id,
        Err(err) => return system_error_response(err),
    };
    let model_share_guard = super::gateway_model_service::model_share_gate()
        .write()
        .await;
    let data_dir = state.data_dir.clone();
    let enabled = req.enabled;
    let terms_ack = req.terms_ack.clone();
    let hosted_offer_id = offer_id.clone();
    let changed = tokio::task::spawn_blocking(move || {
        require_system_passkey_admin(&data_dir, &headers)?;
        crate::api::set_hosted_offer_share(
            &data_dir,
            &hosted_offer_id,
            enabled,
            terms_ack.as_deref(),
        )
    })
    .await;
    drop(model_share_guard);
    if !enabled {
        super::gateway_model_service::end_open_runs(&state.data_dir).await;
    }
    match changed {
        Ok(Ok(status)) => Json(status).into_response(),
        Ok(Err(err)) => system_error_response(err),
        Err(_) => system_error_response(anyhow::anyhow!("Services state is unavailable")),
    }
}

#[cfg(test)]
mod parse_tests {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn carrier_www_refusal_names_the_owner_action() {
        let error = anyhow::Error::new(crate::carrier_www::WwwRefusal::WwwOff)
            .context("hosted validation failed");
        let mapped = super::hosted_transport_error(error);
        assert_eq!(
            super::ai_provider_request_message(&mapped),
            Some("www is off. Open System > Models > Web access.")
        );
    }

    #[tokio::test]
    async fn hosted_validation_errors_keep_decision_and_network_outcomes_without_details() {
        let mapped = |detail| {
            let err = super::hosted_transport_error(anyhow::anyhow!("{detail}"));
            super::ai_provider_request_message(&err)
                .unwrap()
                .to_string()
        };
        assert_eq!(
            mapped("hosted egress requires an Inbox decision"),
            super::HOSTED_CONNECTION_PENDING
        );
        assert_eq!(
            mapped("hosted connection request was denied"),
            super::HOSTED_CONNECTION_DENIED
        );
        assert_eq!(
            mapped("hosted egress request was denied or ended"),
            super::HOSTED_ACCESS_CLOSED
        );
        assert_eq!(
            mapped("hosted access ended during send"),
            super::HOSTED_CONNECTION_ENDED
        );
        assert_eq!(
            mapped("hosted access is ending"),
            super::HOSTED_CONNECTION_ENDED
        );
        assert_eq!(
            mapped("hosted validation destination unavailable"),
            super::HOSTED_CONNECTION_ROUTE_BLOCKED
        );
        assert_eq!(
            mapped("private URL and key"),
            super::HOSTED_CONNECTION_CHECK_FAILED
        );
        let network = super::hosted_transport_error(
            std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "private host").into(),
        );
        assert_eq!(
            super::ai_provider_request_message(&network),
            Some(super::HOSTED_CONNECTION_NETWORK_FAILED)
        );
        assert!(!network.to_string().contains("private host"));
        let elapsed = tokio::time::timeout(std::time::Duration::ZERO, std::future::pending::<()>())
            .await
            .unwrap_err();
        let timeout = super::hosted_transport_error(elapsed.into());
        assert_eq!(
            super::ai_provider_request_message(&timeout),
            Some(super::HOSTED_CONNECTION_NETWORK_FAILED)
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn staged_discard_waits_for_inflight_setup_and_ends_its_pending_decision() {
        use crate::api::model_provider_egress_decision::{ConnectionScope, EgressScope};

        let dir = tempfile::tempdir().unwrap();
        let id = "model:hosted-0123456789abcdef0123456789abcdef";
        let guard = super::hosted_setup_gate(dir.path()).lock_owned().await;
        crate::api::model_provider_config::stage_hosted_key(
            dir.path(),
            crate::api::HostedAiProvider::OpenRouter,
            id,
            "fixture-key",
        )
        .unwrap();
        let mut discard = Box::pin(super::discard_staged_setup(dir.path(), id, || Ok(())));
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), &mut discard)
                .await
                .is_err()
        );
        let scope = EgressScope {
            offer_id: id.into(),
            effect: "validate_models".into(),
            method: "GET".into(),
            url: "https://example.com/models".into(),
            origin: "https://example.com".into(),
            recipient: "example.com".into(),
            payer: "this Home".into(),
            provider: "OpenRouter".into(),
            purpose: "Load hosted model choices".into(),
            configuration_id: "a".repeat(64),
        };
        let connection = ConnectionScope {
            version: 1,
            offer_id: id.into(),
            provider: "OpenRouter".into(),
            origin: "https://example.com".into(),
            revision: "b".repeat(64),
        };
        let pending = crate::api::model_provider_egress_decision::request_connection(
            dir.path(),
            &scope,
            &connection,
            None,
        )
        .unwrap();
        drop(guard);
        discard.await.unwrap();
        assert!(
            crate::api::model_provider_config::staged_hosted_connections(dir.path())
                .unwrap()
                .is_empty()
        );
        let history = serde_json::to_value(
            crate::api::model_provider_egress_decision::inbox_history(dir.path()).unwrap(),
        )
        .unwrap();
        assert_eq!(history[0]["id"], pending);
        assert_eq!(history[0]["status"], "ended");
    }

    #[test]
    fn discovery_offers_no_decision_models() {
        let models = super::parse_openrouter_models_body(br#"{"data":[
            {"id":"typesafe/jev-1.13","canonical_slug":"typesafe/jev-1.13-20260917","architecture":{"output_modalities":["decisions"]}},
            {"id":"typesafe/jev-1.14","canonical_slug":"typesafe/jev-1.14-20261001","architecture":{"output_modalities":["decisions","text"]}},
            {"id":"typesafe/jev-1.15","architecture":{"output_modalities":["text"]}}
        ]}"#).unwrap();
        assert!(models.is_empty(), "{models:?}");
    }

    #[test]
    fn parse_openrouter_models_body_reads_ids() {
        assert_eq!(
            super::parse_openrouter_models_body(
                br#"{"data":[
                    {"id":"fixture/model","architecture":{"output_modalities":["text"]}},
                    {"id":"typesafe/jev-1.13","canonical_slug":"typesafe/jev-1.13-20260917","architecture":{"output_modalities":["decisions"]}},
                    {"id":"~typesafe/jev-latest","architecture":{"output_modalities":["decisions"]}},
                    {"id":"other/decision","architecture":{"output_modalities":["decisions"]}},
                    {"id":"image/only","architecture":{"output_modalities":["image"]}},
                    {"id":"audio/only","architecture":{"output_modalities":["audio"]}},
                    {"id":"embedding/only","architecture":{"output_modalities":["embeddings"]}},
                    {"id":"unknown/modalities"},
                    {"id":"  ","architecture":{"output_modalities":["text"]}}
                ]}"#
            )
            .unwrap()
            .into_iter()
            .map(|model| model.id)
            .collect::<Vec<_>>(),
            vec!["fixture/model".to_string()]
        );
    }

    #[test]
    fn parse_venice_rate_limits_requires_access_permitted() {
        assert!(
            super::parse_venice_rate_limits_body(br#"{"data":{"accessPermitted":true}}"#).unwrap()
        );
        assert!(
            !super::parse_venice_rate_limits_body(br#"{"data":{"accessPermitted":false}}"#)
                .unwrap()
        );
    }

    fn request_message(err: &anyhow::Error) -> String {
        super::ai_provider_request_message(err)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| err.to_string())
    }

    #[test]
    fn openrouter_key_check_rejects_key_only_on_auth_status() {
        use reqwest::StatusCode;
        for status in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN] {
            let err = super::openrouter_models_response(status, b"").unwrap_err();
            assert_eq!(request_message(&err), "invalid OpenRouter key");
        }
        for body in [&b"not json"[..], br#"{"error":"busy"}"#, br#"{"data":{}}"#] {
            let err = super::openrouter_models_response(StatusCode::OK, body).unwrap_err();
            assert_eq!(request_message(&err), "OpenRouter validation unavailable");
        }
    }

    #[test]
    fn openrouter_key_endpoint_maps_auth_and_body() {
        use reqwest::StatusCode;
        super::openrouter_key_response(
            StatusCode::OK,
            br#"{"data":{"label":"sk-or-v1-fix...ure"}}"#,
        )
        .unwrap();
        for status in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN] {
            let err = super::openrouter_key_response(status, br#"{"data":{}}"#).unwrap_err();
            assert_eq!(request_message(&err), "invalid OpenRouter key");
        }
        for (status, body) in [
            (StatusCode::OK, &b"not json"[..]),
            (StatusCode::OK, br#"{"error":"busy"}"#),
            (StatusCode::OK, br#"{"data":[]}"#),
            (StatusCode::OK, br#"{"data":null}"#),
            (StatusCode::TOO_MANY_REQUESTS, br#"{"data":{}}"#),
            (StatusCode::INTERNAL_SERVER_ERROR, b""),
        ] {
            let err = super::openrouter_key_response(status, body).unwrap_err();
            assert_eq!(request_message(&err), "OpenRouter validation unavailable");
        }
    }

    #[test]
    fn venice_key_check_rejects_key_only_on_auth_status_or_denied_access() {
        use reqwest::StatusCode;
        let err = super::venice_access_response(StatusCode::UNAUTHORIZED, b"").unwrap_err();
        assert_eq!(request_message(&err), "invalid Venice key");
        assert!(!super::venice_access_response(
            StatusCode::OK,
            br#"{"data":{"accessPermitted":false}}"#
        )
        .unwrap());
        for body in [&b"not json"[..], br#"{"error":"busy"}"#, br#"{"data":{}}"#] {
            let err = super::venice_access_response(StatusCode::OK, body).unwrap_err();
            assert_eq!(request_message(&err), "Venice validation unavailable");
        }
        for body in [&b"not json"[..], br#"{"data":{}}"#] {
            let err = super::parse_venice_models_body(body).unwrap_err();
            assert_eq!(request_message(&err), "Venice validation unavailable");
        }
    }

    #[test]
    fn parse_venice_models_body_keeps_privacy() {
        let models = super::parse_venice_models_body(
            br#"{"data":[{"id":"fixture/model","model_spec":{"privacy":"private"}},{"id":"  "}]}"#,
        )
        .unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "fixture/model");
        assert_eq!(models[0].privacy.as_deref(), Some("private"));
    }
}
