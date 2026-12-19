//! Passphrase unlock and explicit lock for the Home wallet key.
use axum::extract::State;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
#[cfg(unix)]
use zeroize::Zeroizing;

use super::GatewayState;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UnlockBody {
    passphrase: String,
}

pub(super) async fn home_unlock(
    State(state): State<GatewayState>,
    Json(body): Json<UnlockBody>,
) -> Response {
    #[cfg(unix)]
    {
        unix_home_unlock(state, body.passphrase).await
    }
    #[cfg(not(unix))]
    {
        let _ = (state, body);
        unavailable("Home unlock is unavailable")
    }
}

pub(super) async fn home_lock(State(state): State<GatewayState>) -> Response {
    #[cfg(unix)]
    {
        match crate::wallet_key_custody::lock_home_wallet(
            &state.data_dir,
            state.provider_registry.as_deref(),
        )
        .await
        {
            Ok(()) => json_body(serde_json::json!({"locked": true})),
            Err(_) => text(
                StatusCode::CONFLICT,
                "wallet provider did not acknowledge lock",
            ),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = state;
        unavailable("Home lock is unavailable")
    }
}

#[cfg(unix)]
async fn unix_home_unlock(state: GatewayState, passphrase: String) -> Response {
    let passphrase = Zeroizing::new(passphrase);
    let len = passphrase.chars().count();
    if !(12..=1024).contains(&len) {
        return text(
            StatusCode::BAD_REQUEST,
            if len > 1024 {
                "Home passphrase is too long"
            } else {
                "use at least 12 characters"
            },
        );
    }
    if let Err(err) =
        crate::home_key_custody::HomeKeyVault::unlock_with_kek(&state.data_dir, passphrase)
    {
        return home_error(err);
    }
    if let Err(err) = crate::wallet_key_custody::open_home_wallet(
        &state.data_dir,
        state.provider_registry.as_deref(),
    )
    .await
    {
        return home_error(err);
    }
    json_body(serde_json::json!({"locked": false}))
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
    let raw = err.to_string();
    let message = if raw.contains('/') || raw.len() > 160 {
        "Home unlock failed".to_string()
    } else {
        raw
    };
    let status = if message.starts_with("use at") || message.ends_with("too long") {
        StatusCode::BAD_REQUEST
    } else if message.contains("passphrase") || message == "home_locked" {
        StatusCode::UNAUTHORIZED
    } else {
        StatusCode::CONFLICT
    };
    text(status, &message)
}
