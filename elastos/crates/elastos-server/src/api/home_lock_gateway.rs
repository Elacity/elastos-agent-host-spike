//! Passphrase unlock and explicit lock for the Home wallet key.
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
#[cfg(unix)]
use zeroize::Zeroizing;

use super::GatewayState;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UnlockBody {
    passphrase: crate::api::auth_gateway::RecoveryField<String>,
}

pub(super) async fn home_unlock(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<UnlockBody>,
) -> Response {
    #[cfg(unix)]
    {
        unix_home_unlock(state, headers, body.passphrase).await
    }
    #[cfg(not(unix))]
    {
        let _ = (state, headers, body.passphrase);
        unavailable("Home unlock is unavailable")
    }
}

pub(super) async fn home_lock(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    #[cfg(unix)]
    {
        if let Some(response) = admit_owner(&state, &headers) {
            return response;
        }
        match crate::wallet_key_custody::lock_home_wallet(
            &state.data_dir,
            state.provider_registry.as_deref(),
        )
        .await
        {
            Ok(()) => json_body(serde_json::json!({"locked": true})),
            Err(err) => text(StatusCode::CONFLICT, &err.to_string()),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (state, headers);
        unavailable("Home lock is unavailable")
    }
}

#[cfg(unix)]
async fn unix_home_unlock(
    state: GatewayState,
    headers: HeaderMap,
    passphrase: crate::api::auth_gateway::RecoveryField<String>,
) -> Response {
    if let Some(response) = admit_owner(&state, &headers) {
        return response;
    }
    let passphrase = Zeroizing::new(passphrase.to_string());
    let len = passphrase.chars().count();
    if !(12..=128).contains(&len) {
        return text(
            StatusCode::BAD_REQUEST,
            if len > 128 {
                "Home passphrase is too long"
            } else {
                "use at least 12 characters"
            },
        );
    }
    if let Err(err) = crate::wallet_key_custody::open_home_wallet(
        &state.data_dir,
        state.provider_registry.clone(),
        passphrase,
        || {
            super::gateway_home_cli_mint::home_admin_context(&state.data_dir, &headers)
                .map(|owner| Some(owner.principal_id().to_owned()))
                .map_err(|_| crate::wallet_key_custody::OwnerRequired.into())
        },
    )
    .await
    {
        return home_error(err);
    }
    json_body(serde_json::json!({"locked": false}))
}

#[cfg(unix)]
fn admit_owner(state: &GatewayState, headers: &HeaderMap) -> Option<Response> {
    if !super::gateway_frontdoor::same_gateway_origin(headers)
        || super::gateway_home_cli_mint::home_admin_context(&state.data_dir, headers).is_err()
    {
        return Some(owner_refused());
    }
    None
}

#[cfg(unix)]
fn owner_refused() -> Response {
    text(
        StatusCode::FORBIDDEN,
        &crate::wallet_key_custody::OwnerRequired.to_string(),
    )
}

#[cfg(unix)]
fn json_body(body: serde_json::Value) -> Response {
    no_store(Json(body).into_response())
}

fn text(status: StatusCode, message: &str) -> Response {
    no_store((status, message.to_string()).into_response())
}

#[cfg(not(unix))]
fn unavailable(message: &'static str) -> Response {
    text(StatusCode::NOT_IMPLEMENTED, message)
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(unix)]
fn home_error(err: anyhow::Error) -> Response {
    if err.is::<crate::wallet_key_custody::OwnerRequired>() {
        return owner_refused();
    }
    if err.is::<tokio::sync::AcquireError>() {
        return text(
            StatusCode::SERVICE_UNAVAILABLE,
            "Home unlock is unavailable",
        );
    }
    if err.is::<crate::home_key_custody::HomeLockedError>() {
        return text(StatusCode::UNAUTHORIZED, "home_locked");
    }
    #[cfg(not(feature = "passphrase-unlock"))]
    if err.is::<crate::home_key_custody::PassphraseUnlockDisabled>() {
        return text(
            StatusCode::NOT_IMPLEMENTED,
            crate::home_key_custody::PASSPHRASE_UNLOCK_DISABLED,
        );
    }
    if err.is::<crate::home_key_custody::UnsupportedHomePassphraseSettings>() {
        return text(StatusCode::CONFLICT, "unsupported Home passphrase settings");
    }
    let raw = err.to_string();
    if raw == crate::home_key_custody::PASSPHRASE_UNLOCK_DISABLED {
        return text(StatusCode::NOT_IMPLEMENTED, &raw);
    }
    if raw == "unsupported Home passphrase settings" {
        return text(StatusCode::CONFLICT, &raw);
    }
    if raw == "use at least 12 characters" || raw == "Home passphrase is too long" {
        return text(StatusCode::BAD_REQUEST, &raw);
    }
    if raw.contains("wrong Home passphrase") {
        return text(StatusCode::UNAUTHORIZED, &raw);
    }
    let message = if raw.contains('/') || raw.len() > 160 {
        "Home unlock failed".to_string()
    } else {
        raw
    };
    text(StatusCode::CONFLICT, &message)
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn closed_kdf_reports_unlock_unavailable() {
    let permits = tokio::sync::Semaphore::new(0);
    permits.close();
    let response = home_error(permits.acquire().await.unwrap_err().into());
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = axum::body::to_bytes(response.into_body(), 128)
        .await
        .unwrap();
    assert_eq!(body, "Home unlock is unavailable");
}
