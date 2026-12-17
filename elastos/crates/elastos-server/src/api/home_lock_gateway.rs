//! Home lock routes. Unlock attempts are counted by the sign-in front door.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::gateway::GatewayState;
use crate::auth::reads::{
    load_active_session_grant, load_principal_for_proof_binding, verify_ready,
};
use crate::home_key_custody::{self, lock_and_record, record_home_audit};
use crate::HomeKeyVault;

pub const OWNER_REQUIRED: &str = "Home owner setup is not complete";
pub const OWNER_SESSION_REQUIRED: &str = "A Home owner session is required";
pub const PLAINTEXT_PRESENT: &str =
    "This Home still has a plaintext recovery key. Run elastos security wrap-keys.";
pub const NO_WRAPPED_KEY: &str = "This Home has no wrapped recovery key";
pub const PASSPHRASE_REQUIRED: &str = "A Home passphrase is required";
pub const UNLOCK_FAILED: &str = "Home unlock failed";
pub const CHECK_FAILED: &str = "Home unlock could not finish the key check";
pub const CLI_GRANT_REQUIRED: &str = "This Home needs a passkey-approved CLI grant";
const NO_PLAINTEXT: &str = "This Home has no plaintext recovery key to wrap";
const WRAP_FAILED: &str = "Home wrap-keys could not replace the plaintext recovery key";
const STATUS_UNAVAILABLE: &str = "Home lock status is unavailable";

#[derive(Debug, Serialize)]
pub struct HomeLockStatus {
    pub locked: bool,
    pub kek_backend: String,
    pub legacy_plaintext_keys_present: bool,
}

#[derive(Debug)]
pub struct SecurityCliGrant {
    pub principal_id: String,
    pub session_id: String,
    pub proof_binding_id: String,
    pub grant_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UnlockBody {
    #[serde(default)]
    passphrase: Option<String>,
}

pub(crate) async fn lock_status(State(state): State<GatewayState>) -> Response {
    if home_key_custody::lock_home_if_no_active_human_sessions(
        &state.data_dir,
        &state.data_dir,
        None,
    )
    .is_err()
    {
        return (StatusCode::SERVICE_UNAVAILABLE, STATUS_UNAVAILABLE).into_response();
    }
    status_response(&state.data_dir)
}

pub(crate) async fn unlock(
    State(state): State<GatewayState>,
    Json(body): Json<UnlockBody>,
) -> Response {
    if let Err(message) = require_owner(&state.data_dir) {
        return (StatusCode::FORBIDDEN, message).into_response();
    }
    let Some(passphrase) = body.passphrase.filter(|value| !value.trim().is_empty()) else {
        return (StatusCode::UNPROCESSABLE_ENTITY, PASSPHRASE_REQUIRED).into_response();
    };
    match unlock_home(&state.data_dir, Zeroizing::new(passphrase)) {
        Ok(status) => Json(status).into_response(),
        Err(error) => refusal(&error.to_string()),
    }
}

pub(crate) async fn lock(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    let principal = match require_owner_session(&state.data_dir, &headers) {
        Ok(principal) => principal,
        Err(message) => return (StatusCode::FORBIDDEN, message).into_response(),
    };
    if lock_and_record(
        &state.data_dir,
        Some(principal.as_str()),
        "owner locked home",
    )
    .is_err()
    {
        return (StatusCode::BAD_REQUEST, CHECK_FAILED).into_response();
    }
    status_response(&state.data_dir)
}

pub fn home_lock_status(dir: &Path) -> Result<HomeLockStatus> {
    let (plain, enc) = archive_paths(dir)?;
    let legacy = regular_file_present(&plain);
    let kek_backend = if std::fs::symlink_metadata(&enc).is_ok() {
        match home_key_custody::WrappedHomeKeyEnvelopeV1::read(&enc, "recovery-archive") {
            Ok(envelope) if envelope.passphrase_backend() => "passphrase-argon2id",
            _ => "unsupported",
        }
    } else if legacy {
        "legacy-plaintext"
    } else {
        "none"
    };
    Ok(HomeLockStatus {
        locked: !HomeKeyVault::is_unlocked(dir),
        kek_backend: kek_backend.to_string(),
        legacy_plaintext_keys_present: legacy,
    })
}

pub fn lock_home(dir: &Path, principal: Option<&str>) -> Result<HomeLockStatus> {
    lock_and_record(dir, principal, "owner locked home")?;
    home_lock_status(dir)
}

pub fn unlock_home(dir: &Path, passphrase: Zeroizing<String>) -> Result<HomeLockStatus> {
    let (plain, enc) = archive_paths(dir)?;
    if regular_file_present(&plain) {
        anyhow::bail!(PLAINTEXT_PRESENT);
    }
    if std::fs::symlink_metadata(&enc).is_err() {
        anyhow::bail!(NO_WRAPPED_KEY);
    }
    open_with_passphrase(dir, passphrase)?;
    if super::auth_gateway::verify_configured_principal_roots_ready(dir).is_err() {
        HomeKeyVault::lock(dir);
        anyhow::bail!(CHECK_FAILED);
    }
    if record_home_audit(dir, "auth.home.unlocked", None, "home unlocked").is_err() {
        HomeKeyVault::lock(dir);
        anyhow::bail!(CHECK_FAILED);
    }
    home_lock_status(dir)
}

pub fn wrap_legacy_keys(dir: &Path, passphrase: Zeroizing<String>) -> Result<HomeLockStatus> {
    let (plain, _) = archive_paths(dir)?;
    if !regular_file_present(&plain) {
        anyhow::bail!(NO_PLAINTEXT);
    }
    if open_with_passphrase(dir, passphrase).is_err() {
        HomeKeyVault::lock(dir);
        anyhow::bail!(UNLOCK_FAILED);
    }
    if wipe_plaintext_key(&plain).is_err() {
        HomeKeyVault::lock(dir);
        anyhow::bail!(WRAP_FAILED);
    }
    let (plain, enc) = archive_paths(dir)?;
    if regular_file_present(&plain) || std::fs::symlink_metadata(&enc).is_err() {
        HomeKeyVault::lock(dir);
        anyhow::bail!(WRAP_FAILED);
    }
    HomeKeyVault::lock(dir);
    home_lock_status(dir)
}

pub fn authorize_cli_mutation(dir: &Path, grant: Option<&SecurityCliGrant>) -> Result<()> {
    let ready = verify_ready(dir).map_err(|_| anyhow!("Home auth state cannot be read"))?;
    if !ready.owner_setup_completed() {
        return Ok(());
    }
    let Some(grant) = grant else {
        anyhow::bail!(CLI_GRANT_REQUIRED);
    };
    let ids = [
        grant.principal_id.as_str(),
        grant.session_id.as_str(),
        grant.proof_binding_id.as_str(),
        grant.grant_id.as_str(),
    ];
    if ids.iter().any(|value| !acceptable_id(value)) {
        anyhow::bail!(CLI_GRANT_REQUIRED);
    }
    let stored = load_active_session_grant(dir, &grant.session_id, crate::auth::now_ts())
        .map_err(|_| anyhow!(CLI_GRANT_REQUIRED))?;
    let principal = load_principal_for_proof_binding(dir, &grant.proof_binding_id)
        .map_err(|_| anyhow!(CLI_GRANT_REQUIRED))?;
    let passkey_live = principal
        .proof_binding
        .passkey
        .as_ref()
        .is_some_and(|passkey| passkey.revoked_at.is_none());
    if stored.principal_id != grant.principal_id
        || stored.proof_binding_id != grant.proof_binding_id
        || stored.grant_id != grant.grant_id
        || !stored.apps.iter().any(|app| app == "home")
        || principal.principal_id != grant.principal_id
        || principal.kind != crate::auth::PrincipalKind::Human
        || !crate::auth::is_admin(&principal)
        || !passkey_live
    {
        anyhow::bail!(CLI_GRANT_REQUIRED);
    }
    Ok(())
}

fn require_owner(dir: &Path) -> Result<(), &'static str> {
    match verify_ready(dir) {
        Ok(ready) if ready.owner_setup_completed() => Ok(()),
        Ok(_) => Err(OWNER_REQUIRED),
        Err(_) => Err("Home auth state cannot be read"),
    }
}

fn require_owner_session(dir: &Path, headers: &HeaderMap) -> Result<String, &'static str> {
    let context = super::gateway::require_home_token_context(dir, headers)
        .map_err(|_| OWNER_SESSION_REQUIRED)?;
    let proof = context
        .proof_binding_id()
        .filter(|value| !value.is_empty())
        .ok_or(OWNER_SESSION_REQUIRED)?;
    let auth_dir = super::gateway::home_launch_auth_data_dir(dir);
    let principal =
        load_principal_for_proof_binding(&auth_dir, proof).map_err(|_| OWNER_SESSION_REQUIRED)?;
    if principal.principal_id != context.principal_id()
        || principal.kind != crate::auth::PrincipalKind::Human
        || !crate::auth::is_admin(&principal)
    {
        return Err(OWNER_SESSION_REQUIRED);
    }
    Ok(principal.principal_id)
}

fn acceptable_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && !value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
}

fn open_with_passphrase(dir: &Path, passphrase: Zeroizing<String>) -> Result<()> {
    let trimmed = passphrase.trim();
    if !(12..=128).contains(&trimmed.chars().count()) {
        anyhow::bail!(UNLOCK_FAILED);
    }
    HomeKeyVault::unlock_with_kek(dir, Zeroizing::new(trimmed.to_string()))
        .map_err(|_| anyhow!(UNLOCK_FAILED))
}

fn archive_paths(dir: &Path) -> Result<(PathBuf, PathBuf)> {
    let root = elastos_common::localhost::rooted_localhost_fs_path(dir, "ElastOS/System/Auth")
        .context("invalid auth state root")?;
    let plain = root.join("recovery-archive.key");
    Ok((plain.clone(), plain.with_extension("key.enc")))
}

fn regular_file_present(path: &Path) -> bool {
    match crate::auth_state_files::observe_optional_regular_file_identity(path, "recovery key") {
        Ok(value) => value.is_some(),
        Err(_) => std::fs::symlink_metadata(path).is_ok(),
    }
}

fn status_response(dir: &Path) -> Response {
    match home_lock_status(dir) {
        Ok(status) => Json(status).into_response(),
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, STATUS_UNAVAILABLE).into_response(),
    }
}

fn refusal(message: &str) -> Response {
    let known = message == PLAINTEXT_PRESENT
        || message == NO_WRAPPED_KEY
        || message == PASSPHRASE_REQUIRED
        || message == CHECK_FAILED;
    let status = if message == UNLOCK_FAILED {
        StatusCode::UNAUTHORIZED
    } else if known {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::BAD_REQUEST
    };
    let body: &'static str = if status == StatusCode::BAD_REQUEST {
        UNLOCK_FAILED
    } else if message == PLAINTEXT_PRESENT {
        PLAINTEXT_PRESENT
    } else if message == NO_WRAPPED_KEY {
        NO_WRAPPED_KEY
    } else if message == PASSPHRASE_REQUIRED {
        PASSPHRASE_REQUIRED
    } else if message == CHECK_FAILED {
        CHECK_FAILED
    } else {
        UNLOCK_FAILED
    };
    (status, body).into_response()
}

#[cfg(unix)]
fn wipe_plaintext_key(path: &Path) -> Result<()> {
    use std::io::{Seek, SeekFrom, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let parent = path.parent().context("missing key directory")?;
    let directory = crate::auth_state_files::open_auth_directory(parent)?;
    let checked = crate::auth_state_files::open_secret_key(path)?;
    anyhow::ensure!(
        checked.metadata()?.len() == 32,
        "invalid recovery archive key"
    );
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .context("cannot open the plaintext recovery key")?;
    let held = checked.metadata()?;
    let opened = file.metadata()?;
    anyhow::ensure!(
        held.dev() == opened.dev() && held.ino() == opened.ino(),
        "the plaintext recovery key changed"
    );
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&[0u8; 32])?;
    file.sync_all()?;
    let name = std::ffi::CString::new(path.file_name().context("missing key name")?.as_bytes())?;
    // SAFETY: `name` is one NUL-terminated path component and `directory` is
    // that parent opened with O_DIRECTORY. unlinkat removes only this name.
    if unsafe { libc::unlinkat(directory.as_raw_fd(), name.as_ptr(), 0) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    crate::auth_state_files::sync_parent_directory(path)
}

#[cfg(not(unix))]
fn wipe_plaintext_key(path: &Path) -> Result<()> {
    let _ = path;
    anyhow::bail!("wrapping a Home key is unsupported on this platform")
}
