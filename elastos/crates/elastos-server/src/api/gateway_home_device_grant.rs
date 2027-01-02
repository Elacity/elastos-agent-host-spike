//! The launch grant of the device itself, before Home has an owner: one file, held
//! under a lock, and taken away when setup is done.

use super::*;

pub(super) const DEVICE_GRANT_FILE: &str = "ElastOS/System/device-launch-grant.json";
#[cfg(unix)]
pub(super) const DEVICE_GRANT_MAX_BYTES: u64 = 4096;
static DEVICE_LAUNCH_GRANT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn device_grant_reason(reason: &str) -> anyhow::Error {
    anyhow::anyhow!("device launch grant {DEVICE_GRANT_FILE} is {reason}")
}

pub(super) fn device_launch_grant_path(
    dir: &std::path::Path,
) -> anyhow::Result<std::path::PathBuf> {
    elastos_common::localhost::rooted_localhost_fs_path(dir, DEVICE_GRANT_FILE)
        .ok_or_else(|| anyhow::anyhow!("device grant path escaped its Home"))
}

pub(super) fn read_device_launch_grant(
    dir: &std::path::Path,
) -> anyhow::Result<Option<SessionGrant>> {
    let Some(bytes) = read_device_grant_bytes(&device_launch_grant_path(dir)?)? else {
        return Ok(None);
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| device_grant_reason("corrupt"))
}

#[cfg(unix)]
fn read_device_grant_bytes(path: &std::path::Path) -> anyhow::Result<Option<Vec<u8>>> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(device_grant_reason("unreadable")),
    };
    if meta.file_type().is_symlink() {
        return Err(device_grant_reason("a symlink"));
    }
    let uid = unsafe { libc::geteuid() };
    if !meta.is_file() || meta.uid() != uid {
        return Err(device_grant_reason("refused"));
    }
    if meta.len() > DEVICE_GRANT_MAX_BYTES {
        return Err(device_grant_reason("oversized"));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|_| device_grant_reason("unreadable"))?;
    let held = file.metadata()?;
    if !held.is_file() || held.uid() != uid || held.len() > DEVICE_GRANT_MAX_BYTES {
        return Err(device_grant_reason("refused"));
    }
    let mut bytes = Vec::new();
    file.take(DEVICE_GRANT_MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

#[cfg(not(unix))]
fn read_device_grant_bytes(_path: &std::path::Path) -> anyhow::Result<Option<Vec<u8>>> {
    Err(device_grant_reason("unsupported on this platform"))
}

pub(super) fn write_device_launch_grant(
    dir: &std::path::Path,
    grant: &SessionGrant,
) -> anyhow::Result<()> {
    let path = device_launch_grant_path(dir)?;
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("device grant has no folder"))?;
    crate::auth_state_files::ensure_regular_auth_parent(dir, parent)?;
    crate::auth_state_files::write_secret_json_atomic(&path, grant)
}

fn device_grant_is_for(grant: &SessionGrant, principal_id: &str) -> bool {
    grant.schema == SessionGrant::SCHEMA
        && grant.principal_id == principal_id
        && grant.proof_binding_id.is_empty()
        && grant.apps == [HOME_CAPSULE_ID.to_string(), HOME_CLI_SHELL_ID.to_string()]
        && valid_local_authority_id(&grant.session_id, "local:")
        && valid_local_authority_id(&grant.grant_id, "grant:local:")
}

#[cfg(unix)]
fn lock_device_launch_grant(dir: &std::path::Path) -> anyhow::Result<crate::host_lock::FileLock> {
    let path = device_launch_grant_path(dir)?;
    let lock_path = path.with_file_name("device-launch-grant.json.lock");
    let parent = lock_path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("device grant lock has no folder"))?;
    crate::auth_state_files::ensure_regular_auth_parent(dir, parent)?;
    let file = crate::auth_state_files::open_regular_lock_file(&lock_path, "device launch grant")?;
    crate::host_lock::FileLock::exclusive(file)
        .map_err(|err| anyhow::anyhow!("failed to lock device launch grant: {err}"))
}

fn with_device_grant_lock<T>(
    dir: &std::path::Path,
    operation: impl FnOnce(&std::path::Path) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let _held = DEVICE_LAUNCH_GRANT_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let auth_dir = home_launch_auth_data_dir(dir);
    // The mutex separates threads in this process. The file lock separates processes.
    #[cfg(unix)]
    let _grant_file_lock = lock_device_launch_grant(&auth_dir)?;
    operation(&auth_dir)
}

/// Setup has committed. Verification checks the permanent setup marker
/// independently of whether the retired file could be removed. The setup
/// marker also closes verification if unlink fails.
pub(in crate::api) fn retire_device_launch_grant(data_dir: &std::path::Path) {
    let result = with_device_grant_lock(data_dir, |dir| {
        match std::fs::remove_file(device_launch_grant_path(dir)?) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    });
    if result.is_err() {
        tracing::warn!("Could not remove the retired device launch grant");
    }
}

pub(super) fn load_or_create_device_launch_grant(
    dir: &std::path::Path,
    principal_id: &str,
    now: u64,
) -> anyhow::Result<SessionGrant> {
    let _held = DEVICE_LAUNCH_GRANT_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let auth_dir = home_launch_auth_data_dir(dir);
    // The mutex separates threads in this process. The file lock separates processes.
    #[cfg(unix)]
    let _grant_file_lock = lock_device_launch_grant(&auth_dir)?;
    if crate::api::auth_gateway::owner_setup_completed(&auth_dir)? {
        anyhow::bail!(say!("server.this_home_has_an_owner_run_elastos_home_cli"));
    }
    if let Some(stored) = read_device_launch_grant(&auth_dir)? {
        if !device_grant_is_for(&stored, principal_id) {
            return Err(device_grant_reason("foreign"));
        }
        if stored.expires_at > now {
            return Ok(stored);
        }
    }
    #[cfg(test)]
    tests::pause_before_device_grant_create();
    let grant = SessionGrant {
        schema: SessionGrant::SCHEMA.to_string(),
        grant_id: format!("grant:local:{}", uuid_like_token()),
        session_id: format!("local:{}", uuid_like_token()),
        principal_id: principal_id.to_string(),
        principal_did: None,
        proof_binding_id: String::new(),
        issued_at: now,
        expires_at: now.saturating_add(HOME_LAUNCH_TOKEN_TTL_SECS),
        apps: vec![HOME_CAPSULE_ID.to_string(), HOME_CLI_SHELL_ID.to_string()],
    };
    write_device_launch_grant(&auth_dir, &grant)?;
    Ok(grant)
}
