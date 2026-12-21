//! The running gateway owns all Home key transitions.
use super::gateway::{self, GatewayState};
use crate::auth::{self, reads::verify_ready};
use crate::home_key_custody::{
    self as custody, HomeKeyVault, HomeVaultPoisonedError, NO_WRAPPED_KEY,
    PASSPHRASE_UNLOCK_DISABLED, PLAINTEXT_PRESENT,
};
use anyhow::{anyhow, Context, Result};
use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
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

    pub(super) async fn lock_on_shutdown(&self, dir: &Path) {
        // Wait without the Home mutex. Each worker releases it before its
        // receiver drops, so the final lock follows the last signed change.
        self.0.send_replace(true);
        self.0.closed().await;
        let home = dir.to_owned();
        let close = move || custody::lock_and_record(&home, None, "gateway shutdown");
        if !matches!(tokio::task::spawn_blocking(close).await, Ok(Ok(()))) {
            tracing::warn!("Home shutdown could not confirm all stops and the lock audit");
        }
    }
}

const STOPPING: &str = "The Home gateway is shutting down";
const STOP_FAILED: &str = "Home locked, but Runtime could not confirm that all apps stopped.";

// Only the shell session middleware admits this internal Runtime request.
pub(super) async fn lock_residents(
    Extension(runtime): Extension<std::sync::Arc<crate::runtime::Runtime>>,
) -> StatusCode {
    if runtime.lock_active_home_state().await {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}

pub(crate) async fn stop_managed(dir: &Path) -> Result<()> {
    use crate::runtime_control::{home_runtime_coord_path, RUNTIME_KIND_MANAGED_HOME};
    if !home_runtime_coord_path(dir).try_exists()? {
        return Ok(());
    }
    let coords = gateway::load_live_runtime_coords(dir)
        .await
        .context(STOP_FAILED)?;
    anyhow::ensure!(
        coords.runtime_kind == RUNTIME_KIND_MANAGED_HOME,
        STOP_FAILED
    );
    // The child waits up to 40 s for an activation. The HTTP deadline is
    // 45 s. The CLI gives the complete lock request 60 s.
    let client = crate::tls_provider::reqwest_client_builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(45))
        .build()?;
    let (url, secret) = (&coords.api_url, &coords.attach_secret);
    let token = gateway::gateway_attach_runtime_token(&client, url, secret, "shell").await?;
    let response = client
        .post(format!("{url}/api/capsules/lock-home"))
        .bearer_auth(token)
        .send()
        .await?;
    anyhow::ensure!(response.status() == StatusCode::NO_CONTENT, STOP_FAILED);
    Ok(())
}

const LOCK_AUDIT_FAILED: &str = "Home locked, but its audit record could not be saved";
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
            | STOP_FAILED
            | LOCK_AUDIT_FAILED
            | CHECK_FAILED
            | PASSPHRASE_UNLOCK_DISABLED
    ) || text == HomeVaultPoisonedError.to_string()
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
    passphrase: String,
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
            && (!wrap || !proof.starts_with("proof:signin-wallet:"))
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
    let passphrase = Zeroizing::new(body.passphrase);
    let wrap = uri.path() == "/api/auth/home/wrap-keys";
    let dir = state.data_dir;
    tasks
        .run(
            move || match change_keys(&dir, &headers, passphrase, wrap) {
                Ok(()) => status_response(&dir),
                Err(err) => refusal(err),
            },
        )
        .await
}

pub(crate) async fn lock(
    State(state): State<GatewayState>,
    Extension(tasks): Extension<KeyTasks>,
    headers: HeaderMap,
) -> Response {
    let dir = state.data_dir;
    tasks
        .run(move || {
            let Ok(owner) = owner_session(&dir, &headers, false) else {
                return (StatusCode::FORBIDDEN, OWNER_REQUIRED).into_response();
            };
            if let Err(error) =
                custody::lock_and_record(&dir, Some(owner.principal_id()), "owner locked home")
            {
                let message = if error.is::<custody::StopFailed>() {
                    STOP_FAILED
                } else {
                    LOCK_AUDIT_FAILED
                };
                return (StatusCode::SERVICE_UNAVAILABLE, message).into_response();
            }
            status_response(&dir)
        })
        .await
}

fn change_keys(
    dir: &Path,
    headers: &HeaderMap,
    passphrase: Zeroizing<String>,
    wrap: bool,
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
        return custody::wrap(dir, key, || {
            owner_session(dir, headers, true)
                .map(|session| session.principal_id().to_owned())
                .map_err(|_| anyhow!(OWNER_REQUIRED))
        });
    }
    if !regular_file_present(&enc)? {
        anyhow::bail!(if regular_file_present(&plain)? {
            PLAINTEXT_PRESENT
        } else {
            NO_WRAPPED_KEY
        });
    }
    HomeKeyVault::open(
        dir,
        key,
        Some(&|| {
            let owner = owner_session(dir, headers, false).map_err(|_| anyhow!(OWNER_REQUIRED))?;
            custody::record_home_audit(
                &gateway::home_launch_auth_data_dir(dir),
                "auth.home.unlocked",
                Some(owner.principal_id()),
                "home unlocked",
            )
            .map_err(|_| anyhow!(CHECK_FAILED))?;
            Ok(owner.session_id)
        }),
    )
}

fn refusal(error: anyhow::Error) -> Response {
    if error.is::<custody::StopFailed>() {
        return (StatusCode::SERVICE_UNAVAILABLE, STOP_FAILED).into_response();
    }
    if error.is::<custody::HomePassphraseMismatch>() {
        return (StatusCode::UNAUTHORIZED, FAILED).into_response();
    }
    if error.is::<HomeVaultPoisonedError>() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            HomeVaultPoisonedError.to_string(),
        )
            .into_response();
    }
    let message = error.to_string();
    match message.as_str() {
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
