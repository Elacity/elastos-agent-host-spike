//! Passphrase unlock and explicit lock for the Home wallet key.
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
#[cfg(unix)]
use std::sync::LazyLock;
#[cfg(unix)]
use zeroize::Zeroizing;

use super::GatewayState;

#[cfg(unix)]
static KDF: LazyLock<tokio::sync::Semaphore> = LazyLock::new(|| tokio::sync::Semaphore::new(2));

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
            Err(_) => text(
                StatusCode::CONFLICT,
                "wallet provider did not acknowledge lock",
            ),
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
    if let Some(response) = admit_unlock(&state, &headers) {
        return response;
    }
    let passphrase = Zeroizing::new(passphrase.to_string());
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
    let permit = match KDF.acquire().await {
        Ok(permit) => permit,
        Err(_) => {
            return text(
                StatusCode::SERVICE_UNAVAILABLE,
                "Home unlock is unavailable",
            )
        }
    };
    let dir = state.data_dir.clone();
    let unlocked = match tokio::task::spawn_blocking(move || {
        crate::home_key_custody::HomeKeyVault::unlock_with_kek(&dir, passphrase)
    })
    .await
    {
        Ok(result) => result,
        Err(_) => Err(anyhow::anyhow!("Home unlock failed")),
    };
    drop(permit);
    if let Err(err) = unlocked {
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
fn admit_unlock(state: &GatewayState, headers: &HeaderMap) -> Option<Response> {
    if !super::gateway_frontdoor::same_gateway_origin(headers) {
        return Some(owner_refused());
    }
    let missing =
        match crate::wallet_key_custody::recovery_archive_envelope_missing(&state.data_dir) {
            Ok(missing) => missing,
            Err(err) => return Some(home_error(err)),
        };
    if missing {
        return admit_owner(state, headers);
    }
    None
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
    text(StatusCode::FORBIDDEN, "Home owner authority is required")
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
    if err.is::<crate::home_key_custody::HomeLockedError>() {
        return text(StatusCode::UNAUTHORIZED, "home_locked");
    }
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
mod tests {
    #[test]
    fn home_unlock_holds_at_most_two_kdf_permits() {
        let src = include_str!("home_lock_gateway.rs");
        let production = src.split("mod tests").next().expect("production unlock");
        assert!(
            production.contains("Semaphore::new(2)"),
            "Home unlock must bound concurrent Argon2id to two"
        );
        assert!(
            production.contains("KDF.acquire()"),
            "Home unlock must take a KDF permit before Argon2id"
        );
    }
}
