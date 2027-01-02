use crate::agents::{Refused, StoredAgent};
use crate::auth::FilesKey;
#[cfg(unix)]
use crate::auth::{
    encrypt_principal_root_object_bytes, ensure_no_symlink_components,
    open_principal_root_object_file, PrincipalRootObjectExpectation,
};
use elastos_common::localhost::rooted_localhost_fs_path;
use elastos_identity::DidSigner;
use elastos_runtime::auth::PrincipalRootProtectionV1;
#[cfg(unix)]
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::io::Read;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use zeroize::{Zeroize, Zeroizing};
#[cfg(unix)]
pub(crate) const AGENT_SIGNING_KEY_BUNDLE_SCHEMA: &str = "elastos.agent.signing-key-bundle/v1";
#[cfg(unix)]
pub(crate) const MAX_AGENT_SIGNING_KEY_BUNDLE_BYTES: usize = 8 * 1024;

#[cfg(not(unix))]
const PLATFORM_REFUSED: &str = "agent file custody is unsupported on this platform";
#[cfg(unix)]
const BUNDLE_TOO_LARGE: &str = "agent signing key bundle is too large";
#[cfg(unix)]
const BUNDLE_MISMATCH: &str = "agent signing key bundle does not match this agent";
#[cfg(unix)]
const MISSING_BUNDLE: &str = "agent signing key bundle is missing or unreadable";
#[cfg(unix)]
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentSigningKeyBundleV1 {
    schema: String,
    agent_id: String,
    agent_did: String,
    signing_seed_hex: String,
    created_at: u64,
}

#[cfg(unix)]
impl Drop for AgentSigningKeyBundleV1 {
    fn drop(&mut self) {
        self.signing_seed_hex.zeroize();
    }
}

pub(crate) fn agent_signing_key_uri(localhost_root: &str) -> String {
    format!("{localhost_root}/.AppData/ElastOS/Agent/signing-key.json")
}

/// Each exchange writes a file of its own, so the key that counts stays whole
/// until the agent's record names the next one.
fn agent_signing_key_uri_after(localhost_root: &str, exchanges: u64) -> String {
    match exchanges {
        0 => agent_signing_key_uri(localhost_root),
        number => {
            format!("{localhost_root}/.AppData/ElastOS/Agent/signing-key-{number}.json")
        }
    }
}

/// Opens a signing-key envelope through the existing protected-object reader.
#[cfg(unix)]
pub(crate) fn open_agent_signing_key_plaintext(
    agent_data_key: &dyn FilesKey,
    expected: &PrincipalRootObjectExpectation<'_>,
    encrypted: &[u8],
) -> anyhow::Result<Vec<u8>> {
    // The caller takes ownership and wraps this allocation in Zeroizing at once.
    // Transfer it without copying its contents.
    let mut plain = agent_data_key.open(expected, encrypted)?;
    Ok(std::mem::take(&mut *plain))
}

fn agent_signing_key_path(
    data_dir: &Path,
    localhost_root: &str,
    exchanges: u64,
) -> anyhow::Result<PathBuf> {
    rooted_localhost_fs_path(
        data_dir,
        &agent_signing_key_uri_after(localhost_root, exchanges),
    )
    .ok_or_else(|| anyhow::anyhow!("agent signing key path is outside the data root"))
}

pub(crate) fn mint_and_store_agent_signing_key(
    data_dir: &Path,
    agent_id: &str,
    localhost_root: &str,
    agent_data_key: &dyn FilesKey,
    protection: &PrincipalRootProtectionV1,
    created_at: u64,
) -> anyhow::Result<String> {
    mint_and_store_agent_signing_key_after(
        data_dir,
        agent_id,
        localhost_root,
        agent_data_key,
        protection,
        0,
        created_at,
    )
}

/// The key of an agent after `exchanges` exchanges. It counts once the agent's
/// record names it.
pub(crate) fn mint_and_store_agent_signing_key_after(
    data_dir: &Path,
    agent_id: &str,
    localhost_root: &str,
    agent_data_key: &dyn FilesKey,
    protection: &PrincipalRootProtectionV1,
    exchanges: u64,
    created_at: u64,
) -> anyhow::Result<String> {
    #[cfg(not(unix))]
    {
        let _ = (
            data_dir,
            agent_id,
            localhost_root,
            agent_data_key,
            protection,
            exchanges,
            created_at,
        );
        Err(Refused(PLATFORM_REFUSED.to_string()).into())
    }
    #[cfg(unix)]
    {
        let (seed, signing_key) =
            crate::auth::new_signing_seed(data_dir, crate::auth::SeedOf::Agent)?;
        let agent_did = signing_key.did().to_string();
        if crate::collaboration_profile_authority::load_existing_device_did(data_dir)
            .map_err(|_| Refused(crate::agents::DEVICE_KEY_UNREADABLE.to_string()))?
            .as_deref()
            == Some(agent_did.as_str())
        {
            anyhow::bail!("The new agent's signing identity matched this Home's own identity");
        }
        let mut bundle = AgentSigningKeyBundleV1 {
            schema: AGENT_SIGNING_KEY_BUNDLE_SCHEMA.to_string(),
            agent_id: agent_id.to_string(),
            agent_did: agent_did.clone(),
            signing_seed_hex: seed.to_string(),
            created_at,
        };
        let plaintext = Zeroizing::new(serde_json::to_vec(&bundle)?);
        bundle.signing_seed_hex.zeroize();
        if plaintext.len() > MAX_AGENT_SIGNING_KEY_BUNDLE_BYTES {
            return Err(Refused(BUNDLE_TOO_LARGE.to_string()).into());
        }
        let object_uri = agent_signing_key_uri_after(localhost_root, exchanges);
        let path = agent_signing_key_path(data_dir, localhost_root, exchanges)?;
        // The one principal-root envelope writer seals the bundle, so the
        // key file and every other protected object share one format.
        // That envelope is compatible with future agent recovery, and the
        // existing protected-object reader opens it. Test
        // `agent_signing_key_file_uses_the_shared_principal_root_envelope`
        // fails if the key file's envelope drifts from that writer's.
        let encrypted = encrypt_principal_root_object_bytes(
            agent_id,
            localhost_root,
            &object_uri,
            protection,
            agent_data_key,
            plaintext.as_slice(),
        )?;
        ensure_agent_signing_key_parent(data_dir, &path)?;
        crate::auth::atomic_write(&path, &encrypted)?;
        Ok(agent_did)
    }
}

/// The Home data directory may stay group- or world-readable. A normal Home
/// creates it with the process umask. The signing key lives strictly below
/// that directory, and only those components are created and narrowed to
/// owner-only. Every directory in the chain from `data_dir` through the key's
/// immediate parent is synced before `atomic_write` commits the key file, so
/// the complete path survives a crash before `agent-records.json` is written.
/// Test `create_syncs_signing_key_directory_chain_before_committing_record`
/// fails if any directory in that chain is skipped or if a sync failure still
/// commits the agent record.
#[cfg(unix)]
fn ensure_agent_signing_key_parent(data_dir: &Path, path: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let data_meta = std::fs::symlink_metadata(data_dir)
        .map_err(|_| anyhow::anyhow!("agent signing key data directory cannot be inspected"))?;
    if data_meta.file_type().is_symlink() || !data_meta.is_dir() {
        anyhow::bail!("agent signing key data directory must be a real directory");
    }
    let euid = unsafe { libc::geteuid() };
    if data_meta.uid() != euid {
        anyhow::bail!("agent signing key data directory must be owned by this Runtime");
    }
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("agent signing key path has no parent"))?;
    let relative = parent
        .strip_prefix(data_dir)
        .map_err(|_| anyhow::anyhow!("agent signing key path escapes the data directory"))?;
    if relative.as_os_str().is_empty() {
        anyhow::bail!("agent signing key path must sit below the data directory");
    }
    // Refuse a symlink before creating anything. The owner-only creator
    // follows a directory symlink, and a refused create must not leave the
    // key outside this Home.
    let mut current = data_dir.to_path_buf();
    for component in relative.components() {
        current.push(component.as_os_str());
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
                anyhow::bail!("agent signing key directory must be a real directory");
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) => anyhow::bail!("agent signing key directory cannot be inspected"),
        }
    }
    crate::auth::create_owner_only_dir_all(data_dir, parent)?;

    let mut dirs_to_sync = Vec::new();
    let data_dir_handle = open_signing_key_dir(
        data_dir,
        "agent signing key data directory must be a real directory",
    )?;
    let data_opened = data_dir_handle
        .metadata()
        .map_err(|_| anyhow::anyhow!("agent signing key data directory cannot be inspected"))?;
    if data_opened.uid() != euid {
        anyhow::bail!("agent signing key data directory must be owned by this Runtime");
    }
    dirs_to_sync.push((data_dir.to_path_buf(), data_dir_handle));

    current = data_dir.to_path_buf();
    for component in relative.components() {
        current.push(component.as_os_str());
        let metadata = std::fs::symlink_metadata(&current)
            .map_err(|_| anyhow::anyhow!("agent signing key directory cannot be inspected"))?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            anyhow::bail!("agent signing key directory must be a real directory");
        }
        let directory = open_signing_key_dir(
            &current,
            "agent signing key directory must be a real directory",
        )?;
        let opened = directory
            .metadata()
            .map_err(|_| anyhow::anyhow!("agent signing key directory cannot be inspected"))?;
        if opened.uid() != euid || opened.permissions().mode() & 0o077 != 0 {
            anyhow::bail!("agent signing key directory must be owner-only");
        }
        dirs_to_sync.push((current.clone(), directory));
    }
    ensure_no_symlink_components(data_dir, path)?;
    for (dir_path, directory) in dirs_to_sync.into_iter().rev() {
        sync_signing_key_directory(&directory, &dir_path)?;
    }
    Ok(())
}

#[cfg(unix)]
fn open_signing_key_dir(path: &Path, not_dir: &'static str) -> anyhow::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;

    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
        .map_err(|_| anyhow::anyhow!("{not_dir}"))
}

#[cfg(unix)]
fn sync_signing_key_directory(directory: &std::fs::File, path: &Path) -> anyhow::Result<()> {
    directory
        .sync_all()
        .map_err(|_| anyhow::anyhow!("agent signing key directory could not be synced"))?;
    #[cfg(test)]
    SIGNING_KEY_DIR_SYNC_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook(path)
        } else {
            Ok(())
        }
    })?;
    #[cfg(not(test))]
    let _ = path;
    Ok(())
}

#[cfg(all(test, unix))]
type SigningKeyDirSyncHook = Box<dyn FnMut(&Path) -> anyhow::Result<()>>;

#[cfg(all(test, unix))]
thread_local! {
    static SIGNING_KEY_DIR_SYNC_HOOK: std::cell::RefCell<Option<SigningKeyDirSyncHook>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, unix))]
pub(crate) struct SigningKeyDirSyncHookGuard;

#[cfg(all(test, unix))]
impl Drop for SigningKeyDirSyncHookGuard {
    fn drop(&mut self) {
        SIGNING_KEY_DIR_SYNC_HOOK.with(|slot| *slot.borrow_mut() = None);
    }
}

#[cfg(all(test, unix))]
pub(crate) fn install_signing_key_dir_sync_hook(
    hook: impl FnMut(&Path) -> anyhow::Result<()> + 'static,
) -> SigningKeyDirSyncHookGuard {
    SIGNING_KEY_DIR_SYNC_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    SigningKeyDirSyncHookGuard
}

pub(crate) fn remove_agent_signing_key_file(data_dir: &Path, localhost_root: &str) {
    remove_agent_signing_key_file_after(data_dir, localhost_root, 0);
}

pub(crate) fn remove_agent_signing_key_file_after(
    data_dir: &Path,
    localhost_root: &str,
    exchanges: u64,
) {
    let Ok(path) = agent_signing_key_path(data_dir, localhost_root, exchanges) else {
        return;
    };
    if crate::auth::ensure_no_symlink_components(data_dir, &path).is_err() {
        return;
    }
    let _ = std::fs::remove_file(path);
}

fn open_verified_signing_key(
    data_dir: &Path,
    stored: &StoredAgent,
    agent_data_key: &dyn FilesKey,
    recorded_did: &str,
) -> anyhow::Result<(String, DidSigner)> {
    #[cfg(not(unix))]
    {
        let _ = (data_dir, stored, agent_data_key, recorded_did);
        Err(Refused(PLATFORM_REFUSED.to_string()).into())
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let agent_id = stored.record.principal_id.as_str();
        let localhost_root = stored.record.localhost_root.as_str();
        let exchanges = stored.signing_key.as_ref().map_or(0, |key| key.exchanges);
        let object_uri = agent_signing_key_uri_after(localhost_root, exchanges);
        let path = agent_signing_key_path(data_dir, localhost_root, exchanges)?;
        ensure_no_symlink_components(data_dir, &path)
            .map_err(|_| Refused(MISSING_BUNDLE.to_string()))?;
        let (file, len) = open_principal_root_object_file(&path)
            .map_err(|_| Refused(MISSING_BUNDLE.to_string()))?;
        let metadata = file
            .metadata()
            .map_err(|_| Refused(MISSING_BUNDLE.to_string()))?;
        // Owner read and write only. Owner-exec and setuid/setgid/sticky are
        // refused; group and world bits are refused with them.
        if metadata.uid() != unsafe { libc::geteuid() }
            || (metadata.permissions().mode() & 0o7777 & !0o600u32) != 0
        {
            return Err(Refused(MISSING_BUNDLE.to_string()).into());
        }
        if len > MAX_AGENT_SIGNING_KEY_BUNDLE_BYTES as u64 * 4 {
            return Err(Refused(BUNDLE_TOO_LARGE.to_string()).into());
        }
        let mut encrypted = Vec::new();
        file.take(len.saturating_add(1))
            .read_to_end(&mut encrypted)
            .map_err(|_| Refused(MISSING_BUNDLE.to_string()))?;
        // Length must match the open. A body that is not JSON is unreadable.
        // Schema is checked after decode by the shared principal-root reader,
        // so a valid envelope whose schema slash is escaped still opens.
        // Test `verify_opens_signing_key_envelope_with_escaped_schema_slash`
        // fails if a raw substring check refuses that encoding. Test
        // `sign_agent_envelope_refuses_oversized_signing_key_bundle` fails if
        // a non-JSON body at the encrypted cap is accepted.
        if encrypted.len() as u64 != len
            || serde_json::from_slice::<serde_json::Value>(&encrypted).is_err()
        {
            return Err(Refused(MISSING_BUNDLE.to_string()).into());
        }
        let expected = PrincipalRootObjectExpectation {
            principal_id: agent_id,
            localhost_root,
            object_uri: object_uri.as_str(),
            data_key_id: Some(stored.protection.data_key_id.as_str()),
        };
        let plaintext = Zeroizing::new(
            open_agent_signing_key_plaintext(agent_data_key, &expected, &encrypted)
                .map_err(|_| Refused(BUNDLE_MISMATCH.to_string()))?,
        );
        if plaintext.len() > MAX_AGENT_SIGNING_KEY_BUNDLE_BYTES {
            return Err(Refused(BUNDLE_TOO_LARGE.to_string()).into());
        }
        let mut bundle: AgentSigningKeyBundleV1 =
            serde_json::from_slice(&plaintext).map_err(|_| Refused(BUNDLE_MISMATCH.to_string()))?;
        if bundle.schema != AGENT_SIGNING_KEY_BUNDLE_SCHEMA
            || bundle.agent_id != agent_id
            || bundle.agent_did != recorded_did
        {
            bundle.signing_seed_hex.zeroize();
            return Err(Refused(BUNDLE_MISMATCH.to_string()).into());
        }
        let signing_key = crate::auth::seed_signer(&bundle.signing_seed_hex);
        bundle.signing_seed_hex.zeroize();
        let signing_key = signing_key.map_err(|_| Refused(BUNDLE_MISMATCH.to_string()))?;
        let derived = signing_key.did().to_string();
        if derived != recorded_did {
            return Err(Refused(BUNDLE_MISMATCH.to_string()).into());
        }
        if crate::collaboration_profile_authority::load_existing_device_did(data_dir)
            .map_err(|_| Refused(crate::agents::DEVICE_KEY_UNREADABLE.to_string()))?
            .as_deref()
            == Some(derived.as_str())
        {
            return Err(Refused(BUNDLE_MISMATCH.to_string()).into());
        }
        Ok((derived, signing_key))
    }
}

fn open_verified_signing_key_for_stored(
    data_dir: &Path,
    stored: &StoredAgent,
    agent_data_key: &dyn FilesKey,
) -> anyhow::Result<(String, DidSigner)> {
    let Some(recorded_did) = stored.signing_did() else {
        return Err(Refused(crate::agent_admission::NO_SIGNING_KEY.to_string()).into());
    };
    open_verified_signing_key(data_dir, stored, agent_data_key, recorded_did)
}

/// Verifies the sealed signing-key bundle for a stored agent and returns the
/// agent's DID. It is the name of its first key and stays when the key is
/// exchanged. The private `SigningKey` stays inside this module.
pub(crate) fn verify_agent_signing_key(
    data_dir: &Path,
    stored: &StoredAgent,
    agent_data_key: &dyn FilesKey,
) -> anyhow::Result<String> {
    open_verified_signing_key_for_stored(data_dir, stored, agent_data_key)?;
    stored
        .agent_did
        .clone()
        .ok_or_else(|| Refused(crate::agent_admission::NO_SIGNING_KEY.to_string()).into())
}

/// Domain separator for Runtime-signed pending agent plans.
pub(crate) const AGENT_PLAN_ENVELOPE_DOMAIN: &str = "elastos.agent.plan.v1";

/// Signs one domain-separated envelope with the agent's own signing key.
///
/// Admission verifies the sealed bundle through `verify_agent_signing_key`.
/// Signing is a separate helper. `stored_agent` refuses a Home with agents
/// off, an inactive agent, a retired agent, and an owner who is not an
/// admin, before the key is opened. Guests never receive the key.
pub(crate) fn sign_agent_envelope(
    data_dir: &Path,
    owner_id: &str,
    agent_id: &str,
    domain: &str,
    payload: &[u8],
) -> anyhow::Result<Vec<u8>> {
    let stored = crate::agents::stored_agent(data_dir, owner_id, agent_id)?;
    #[cfg(not(unix))]
    {
        let _ = (domain, payload);
        verify_agent_signing_key(data_dir, &stored, &[0u8; 32]).map(|_| Vec::new())
    }
    #[cfg(unix)]
    {
        let key = crate::auth::open_agent_root_data_key(data_dir, &stored.protection)?;
        let (_did, signing_key) = open_verified_signing_key_for_stored(data_dir, &stored, &key)?;
        crate::signature_envelope::sign_envelope(&signing_key.for_person(agent_id), payload, domain)
    }
}
