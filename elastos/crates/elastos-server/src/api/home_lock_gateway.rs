//! The running gateway owns all Home key transitions.
use super::gateway::{self, GatewayState};
use crate::auth::{self, reads::verify_ready};
use crate::home_key_custody::{
    self as custody, HomeKeyVault, NO_WRAPPED_KEY, PASSPHRASE_UNLOCK_DISABLED, PLAINTEXT_PRESENT,
};
use crate::wallet_key_custody as wallet;
use anyhow::{anyhow, Context, Result};
use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use elastos_runtime::provider::ProviderRegistry;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// One gate per gateway. A receiver lives in each accepted blocking task,
/// even if the HTTP future drops its JoinHandle during the two-second drain.
#[derive(Clone, Default)]
pub(crate) struct KeyTasks(tokio::sync::watch::Sender<bool>);

impl KeyTasks {
    async fn run(&self, change: impl FnOnce() -> Response + Send + 'static) -> Response {
        // Subscribe before checking shutdown so every admitted task is counted.
        let active = self.0.subscribe();
        if *active.borrow() {
            return (StatusCode::SERVICE_UNAVAILABLE, STOPPING).into_response();
        }
        tokio::task::spawn_blocking(move || {
            let _active = active;
            change()
        })
        .await
        .unwrap_or_else(|_| (StatusCode::SERVICE_UNAVAILABLE, CHECK_FAILED).into_response())
    }

    pub(super) async fn lock_on_shutdown(
        &self,
        dir: &Path,
        registry: Option<&ProviderRegistry>,
    ) -> Result<()> {
        // Wait without the Home mutex. Each worker releases it before its
        // receiver drops, so the final lock follows the last signed change.
        self.0.send_replace(true);
        self.0.closed().await;
        wallet::lock_home_wallet(dir, registry).await
    }
}

const STOPPING: &str = "The Home gateway is shutting down";
const UNAVAILABLE: &str = "Home unlock is unavailable";
const OWNER_REQUIRED: &str = "A signed-in Home owner is required";
const NO_PLAINTEXT: &str = "This Home has no plaintext recovery key to wrap";
const STATUS_UNAVAILABLE: &str = "Home lock status is unavailable";
const LENGTH: &str = "Use 12 to 128 characters";
const FAILED: &str = "Home unlock failed";
const CHECK_FAILED: &str = "Home could not finish the key check";

/// The CLI may show these gateway messages. Keep unexpected response data
/// (including echoed request bodies) out of terminal output.
pub fn is_displayable_home_lock_error(text: &str) -> bool {
    matches!(
        text,
        OWNER_REQUIRED
            | PLAINTEXT_PRESENT
            | NO_WRAPPED_KEY
            | NO_PLAINTEXT
            | STATUS_UNAVAILABLE
            | LENGTH
            | FAILED
            | STOPPING
            | UNAVAILABLE
            | wallet::AUDIT_FAILED
            | wallet::UNCONFIRMED
            | CHECK_FAILED
            | PASSPHRASE_UNLOCK_DISABLED
    ) || wallet::is_wallet_refusal(text)
        || text
            .strip_prefix("Too many Home unlock attempts. Try again in ")
            .and_then(|s| s.strip_suffix(" seconds."))
            .is_some_and(|s| s.parse::<u64>().is_ok())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HomeLockStatus {
    pub locked: bool,
    pub kek_backend: String,
    pub legacy_plaintext_keys_present: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UnlockBody {
    passphrase: super::auth_gateway::RecoveryField<String>,
}

pub(crate) async fn lock_status(State(state): State<GatewayState>) -> Response {
    status_response(&state.data_dir)
}

// Called before counting attempts or reading the body, then again under the
// vault guard before a slow unlock can commit.
pub(in crate::api) fn owner_session(
    dir: &Path,
    headers: &HeaderMap,
    wrap: bool,
) -> Result<gateway::HomeLaunchTokenContext> {
    let context = gateway::require_home_page_or_cli_launch_context(dir, headers)?;
    let auth_dir = gateway::home_launch_auth_data_dir(dir);
    let proof = context.proof_binding_id().context(OWNER_REQUIRED)?;
    let principal = auth::load_principal_for_proof_binding(&auth_dir, proof)?;
    let cli = !headers.contains_key("origin");
    anyhow::ensure!(
        verify_ready(&auth_dir)?.owner_setup_completed()
            && principal.principal_id == context.principal_id()
            && principal.kind == auth::PrincipalKind::Human
            && principal.retired_at.is_none()
            && auth::is_admin(&principal)
            && (!wrap || cli)
            && (auth::active_passkey(&principal)
                || (!cli && proof.starts_with("proof:signin-wallet:"))),
        OWNER_REQUIRED
    );
    Ok(context)
}

pub(crate) async fn unlock(
    State(state): State<GatewayState>,
    Extension(tasks): Extension<KeyTasks>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Json(body): Json<UnlockBody>,
) -> Response {
    let wrap = uri.path() == "/api/auth/home/wrap-keys";
    let dir = state.data_dir;
    // Acquire the FIFO gate and KDF capacity before occupying a blocking
    // worker. Shutdown can close admission while either wait is pending.
    let gate = wallet::operation(&dir).lock_owned().await;
    let permit = match wallet::KDF.acquire().await {
        Ok(permit) => permit,
        Err(error) => return refusal(error.into()),
    };
    let (request, _live) = tokio::sync::oneshot::channel::<()>();
    let draining = tasks.0.clone();
    tasks
        .run(move || {
            let registry = state.provider_registry.as_deref();
            let result = change_keys(&dir, &headers, &body.passphrase, wrap, registry, || {
                // During shutdown a detached, vault-only change drains before
                // the final lock. Provider delivery always needs a live request.
                request.is_closed()
                    && (!*draining.borrow() || registry.is_some() || wallet::has_bridge(&dir))
            });
            drop(permit);
            drop(gate);
            match result {
                Ok(()) => {
                    if !wrap && HomeKeyVault::resume_startup(&dir).is_err() {
                        tracing::warn!("Home could not resume deferred startup work");
                    }
                    status_response(&dir)
                }
                Err(error) => refusal(error),
            }
        })
        .await
}

pub(crate) async fn lock(
    State(state): State<GatewayState>,
    Extension(tasks): Extension<KeyTasks>,
    headers: HeaderMap,
) -> Response {
    let dir = state.data_dir;
    let gate = wallet::operation(&dir).lock_owned().await;
    tasks
        .run(move || {
            let _gate = gate;
            let Ok(owner) = owner_session(&dir, &headers, false) else {
                return (StatusCode::FORBIDDEN, OWNER_REQUIRED).into_response();
            };
            if let Err(error) = wallet::lock_under_gate(
                &dir,
                &gateway::home_launch_auth_data_dir(&dir),
                state.provider_registry.as_deref(),
                Some(owner.principal_id()),
                "owner locked home",
            ) {
                return refusal(error);
            }
            status_response(&dir)
        })
        .await
}

fn change_keys(
    dir: &Path,
    headers: &HeaderMap,
    passphrase: &str,
    wrap: bool,
    registry: Option<&ProviderRegistry>,
    cancelled: impl Fn() -> bool,
) -> Result<()> {
    anyhow::ensure!(
        cfg!(feature = "passphrase-unlock"),
        PASSPHRASE_UNLOCK_DISABLED
    );
    let (plain, enc) = archive_paths(dir)?;
    let phrase = passphrase.trim();
    anyhow::ensure!((12..=128).contains(&phrase.chars().count()), LENGTH);
    let key = Zeroizing::new(phrase.to_owned());
    if wrap {
        anyhow::ensure!(regular_file_present(&plain)?, NO_PLAINTEXT);
        let authorize = || {
            anyhow::ensure!(!cancelled(), CHECK_FAILED);
            owner_session(dir, headers, true)
                .map(|session| session.principal_id().to_owned())
                .map_err(|_| anyhow!(OWNER_REQUIRED))
        };
        // A wrap ends with Home locked. Confirm that transition before
        // writing the archive. Custody checks the owner again after derivation.
        let owner = authorize()?;
        wallet::lock_under_gate(
            dir,
            &gateway::home_launch_auth_data_dir(dir),
            registry,
            Some(&owner),
            "owner wrapped home keys",
        )?;
        return custody::wrap(dir, key, authorize);
    }
    if !regular_file_present(&enc)? {
        anyhow::bail!(if regular_file_present(&plain)? {
            PLAINTEXT_PRESENT
        } else {
            NO_WRAPPED_KEY
        });
    }
    wallet::open_home_wallet(dir, registry, key, || {
        anyhow::ensure!(!cancelled(), CHECK_FAILED);
        let owner = owner_session(dir, headers, false).map_err(|_| anyhow!(OWNER_REQUIRED))?;
        Ok((owner.principal_id().to_owned(), owner.session_id))
    })
}

fn refusal(error: anyhow::Error) -> Response {
    if error.is::<custody::HomePassphraseMismatch>() {
        return (StatusCode::UNAUTHORIZED, FAILED).into_response();
    }
    if error.is::<tokio::sync::AcquireError>() {
        return (StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE).into_response();
    }
    let message = error.to_string();
    match message.as_str() {
        wallet::AUDIT_FAILED => {
            (StatusCode::SERVICE_UNAVAILABLE, wallet::AUDIT_FAILED).into_response()
        }
        wallet::UNCONFIRMED => (StatusCode::CONFLICT, wallet::UNCONFIRMED).into_response(),
        text if wallet::is_wallet_refusal(text) => (StatusCode::CONFLICT, message).into_response(),
        OWNER_REQUIRED => (StatusCode::FORBIDDEN, OWNER_REQUIRED).into_response(),
        PLAINTEXT_PRESENT | NO_WRAPPED_KEY | NO_PLAINTEXT | LENGTH => {
            (StatusCode::UNPROCESSABLE_ENTITY, message).into_response()
        }
        PASSPHRASE_UNLOCK_DISABLED => {
            (StatusCode::SERVICE_UNAVAILABLE, PASSPHRASE_UNLOCK_DISABLED).into_response()
        }
        _ => (StatusCode::SERVICE_UNAVAILABLE, CHECK_FAILED).into_response(),
    }
}

pub(crate) fn home_lock_status(dir: &Path) -> Result<HomeLockStatus> {
    let (plain, enc) = archive_paths(dir)?;
    let legacy = regular_file_present(&plain)?;
    let kek_backend = if std::fs::symlink_metadata(&enc).is_ok() {
        match custody::WrappedHomeKeyEnvelopeV1::read(&enc, "recovery-archive") {
            Ok(envelope) if envelope.passphrase_backend() => "passphrase-argon2id",
            _ => "unsupported",
        }
    } else if legacy {
        "legacy-plaintext"
    } else {
        "none"
    };
    Ok(HomeLockStatus {
        // A malformed or linked envelope cannot authorize reads, even if
        // the vault still holds a key from a previously valid envelope.
        locked: kek_backend == "unsupported" || auth::reads::archive_key_state(dir)?.locked,
        kek_backend: kek_backend.to_string(),
        legacy_plaintext_keys_present: legacy,
    })
}

fn archive_paths(dir: &Path) -> Result<(PathBuf, PathBuf)> {
    let root = elastos_common::localhost::rooted_localhost_fs_path(dir, "ElastOS/System/Auth")
        .context("invalid auth state root")?;
    let plain = root.join("recovery-archive.key");
    Ok((plain.clone(), plain.with_extension("key.enc")))
}

fn regular_file_present(path: &Path) -> Result<bool> {
    Ok(
        crate::auth_state_files::observe_optional_regular_file_identity(path, "recovery key")?
            .is_some(),
    )
}

fn status_response(dir: &Path) -> Response {
    match home_lock_status(dir) {
        Ok(status) => Json(status).into_response(),
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, STATUS_UNAVAILABLE).into_response(),
    }
}

#[cfg(test)]
#[tokio::test]
async fn closed_kdf_reports_unlock_unavailable() {
    let permits = tokio::sync::Semaphore::new(0);
    permits.close();
    let response = refusal(permits.acquire().await.unwrap_err().into());
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = axum::body::to_bytes(response.into_body(), 128)
        .await
        .unwrap();
    assert_eq!(body, "Home unlock is unavailable");
}

#[cfg(test)]
#[tokio::test]
async fn home_errors_show_only_known_guidance() {
    for (error, status, expected) in [
        (
            anyhow!("private detail"),
            StatusCode::SERVICE_UNAVAILABLE,
            "Home could not finish the key check",
        ),
        (
            anyhow!(PASSPHRASE_UNLOCK_DISABLED),
            StatusCode::SERVICE_UNAVAILABLE,
            "This version of Home cannot unlock with a passphrase.",
        ),
        (
            anyhow!(wallet::UNCONFIRMED),
            StatusCode::CONFLICT,
            "The wallet provider did not confirm the lock.",
        ),
    ] {
        let response = refusal(error);
        assert_eq!(response.status(), status);
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 256)
                .await
                .unwrap(),
            expected
        );
        assert!(is_displayable_home_lock_error(expected));
    }
    assert!(!is_displayable_home_lock_error("private detail"));
}

#[cfg(test)]
#[test]
fn home_unlock_wipes_passphrase_on_late_rejection() {
    super::auth_gateway::assert_recovery_rejection::<UnlockBody>(
        r#"{"passphrase":"test Home passphrase","zzz_unknown":0}"#,
        1,
    );
}
