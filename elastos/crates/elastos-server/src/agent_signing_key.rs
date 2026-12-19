use crate::agents::{Refused, StoredAgent};
#[cfg(unix)]
use crate::auth::{
    b64_url, b64_url_decode, decrypt_aes256_gcm_bytes_with_aad, encrypt_aes256_gcm_bytes_with_aad,
    ensure_no_symlink_components, open_principal_root_object_file, principal_root_object_aad,
    PrincipalRootObjectEnvelopeV1, PrincipalRootObjectExpectation, PRINCIPAL_ROOT_OBJECT_SCHEMA,
};
use ed25519_dalek::SigningKey;
use elastos_common::localhost::rooted_localhost_fs_path;
#[cfg(unix)]
use elastos_runtime::auth::DEFAULT_PRINCIPAL_ROOT_CIPHER;
#[cfg(unix)]
use hkdf::Hkdf;
#[cfg(unix)]
use rand::RngCore;
#[cfg(unix)]
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use sha2::Sha256;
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
/// Domain that separates this file from every ordinary principal-root object.
/// The custody key and its AAD are both derived from the agent data key under
/// this domain, so `read_principal_root_object` cannot open the file.
/// Recovery restores the ciphertext with the rest of the agent root. Opening
/// it still needs that agent data key, through this custody opener.
#[cfg(unix)]
const SIGNING_KEY_CUSTODY_DOMAIN: &str = "elastos.agent.signing-key.custody/v1";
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

/// HKDF-SHA256 over the agent data key. `purpose` is `key` or `aad`, so the
/// AES key and the extra AAD label cannot be swapped or reused as the data key.
#[cfg(unix)]
fn signing_key_custody_bytes(
    agent_data_key: &[u8; 32],
    purpose: &str,
    agent_id: &str,
    data_key_id: &str,
    object_uri: &str,
) -> anyhow::Result<Zeroizing<[u8; 32]>> {
    let mut info = Vec::new();
    for part in [
        SIGNING_KEY_CUSTODY_DOMAIN,
        purpose,
        agent_id,
        data_key_id,
        object_uri,
    ] {
        info.extend_from_slice(&(part.len() as u64).to_be_bytes());
        info.extend_from_slice(part.as_bytes());
    }
    let mut out = Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(None, agent_data_key)
        .expand(&info, out.as_mut_slice())
        .map_err(|_| anyhow::anyhow!("agent signing key custody derivation failed"))?;
    Ok(out)
}

/// AAD for one signing-key envelope. It starts with the custody domain and a
/// label derived from the agent data key, then the ordinary principal-root
/// binding. The ordinary reader authenticates only that binding, with the
/// data key itself, so it cannot open this ciphertext.
#[cfg(unix)]
fn signing_key_custody_aad(
    agent_data_key: &[u8; 32],
    envelope: &PrincipalRootObjectEnvelopeV1,
) -> anyhow::Result<Vec<u8>> {
    let label = signing_key_custody_bytes(
        agent_data_key,
        "aad",
        &envelope.principal_id,
        &envelope.data_key_id,
        &envelope.object_uri,
    )?;
    let mut aad = Vec::new();
    aad.extend_from_slice(SIGNING_KEY_CUSTODY_DOMAIN.as_bytes());
    aad.push(0);
    aad.extend_from_slice(label.as_slice());
    aad.extend_from_slice(principal_root_object_aad(envelope).as_bytes());
    Ok(aad)
}

/// Seals the bundle as a principal-root envelope under the custody key.
/// The schema stays `elastos.principal-root.object/v1`. The key and AAD do not.
#[cfg(unix)]
pub(crate) fn seal_agent_signing_key_bundle(
    agent_id: &str,
    localhost_root: &str,
    object_uri: &str,
    data_key_id: &str,
    agent_data_key: &[u8; 32],
    plaintext: &[u8],
) -> anyhow::Result<Vec<u8>> {
    let mut nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let mut envelope = PrincipalRootObjectEnvelopeV1 {
        schema: PRINCIPAL_ROOT_OBJECT_SCHEMA.to_string(),
        principal_id: agent_id.to_string(),
        localhost_root: localhost_root.to_string(),
        data_key_id: data_key_id.to_string(),
        object_uri: object_uri.to_string(),
        cipher: DEFAULT_PRINCIPAL_ROOT_CIPHER.to_string(),
        nonce: b64_url(&nonce),
        ciphertext: String::new(),
    };
    let aad = signing_key_custody_aad(agent_data_key, &envelope)?;
    let custody_key =
        signing_key_custody_bytes(agent_data_key, "key", agent_id, data_key_id, object_uri)?;
    envelope.ciphertext =
        encrypt_aes256_gcm_bytes_with_aad(custody_key.as_slice(), &nonce, plaintext, &aad)?;
    nonce.zeroize();
    serde_json::to_vec_pretty(&envelope).map_err(Into::into)
}

/// Opens a signing-key envelope with the custody key and custody AAD.
#[cfg(unix)]
pub(crate) fn open_agent_signing_key_plaintext(
    agent_data_key: &[u8; 32],
    expected: &PrincipalRootObjectExpectation<'_>,
    encrypted: &[u8],
) -> anyhow::Result<Vec<u8>> {
    let envelope: PrincipalRootObjectEnvelopeV1 = serde_json::from_slice(encrypted)?;
    let data_key_id = expected
        .data_key_id
        .ok_or_else(|| anyhow::anyhow!("principal-root object has no key to open it"))?;
    if envelope.schema != PRINCIPAL_ROOT_OBJECT_SCHEMA
        || envelope.cipher != DEFAULT_PRINCIPAL_ROOT_CIPHER
        || envelope.principal_id != expected.principal_id
        || envelope.localhost_root != expected.localhost_root
        || envelope.data_key_id != data_key_id
        || envelope.object_uri != expected.object_uri
    {
        anyhow::bail!("principal-root object binding mismatch");
    }
    let nonce = b64_url_decode(&envelope.nonce)?;
    if nonce.len() != 12 {
        anyhow::bail!("principal-root object nonce must be 12 bytes");
    }
    let ciphertext = b64_url_decode(&envelope.ciphertext)?;
    let aad = signing_key_custody_aad(agent_data_key, &envelope)?;
    let custody_key = signing_key_custody_bytes(
        agent_data_key,
        "key",
        expected.principal_id,
        data_key_id,
        expected.object_uri,
    )?;
    decrypt_aes256_gcm_bytes_with_aad(custody_key.as_slice(), &nonce, &ciphertext, &aad)
}

fn agent_signing_key_path(data_dir: &Path, localhost_root: &str) -> anyhow::Result<PathBuf> {
    rooted_localhost_fs_path(data_dir, &agent_signing_key_uri(localhost_root))
        .ok_or_else(|| anyhow::anyhow!("agent signing key path is outside the data root"))
}

pub(crate) fn mint_and_store_agent_signing_key(
    data_dir: &Path,
    agent_id: &str,
    localhost_root: &str,
    agent_data_key: &[u8; 32],
    data_key_id: &str,
    created_at: u64,
) -> anyhow::Result<String> {
    #[cfg(not(unix))]
    {
        let _ = (
            data_dir,
            agent_id,
            localhost_root,
            agent_data_key,
            data_key_id,
            created_at,
        );
        Err(Refused(PLATFORM_REFUSED.to_string()).into())
    }
    #[cfg(unix)]
    {
        let mut seed = Zeroizing::new([0u8; 32]);
        rand::rngs::OsRng.fill_bytes(seed.as_mut_slice());
        let signing_key = SigningKey::from_bytes(&seed);
        let agent_did = crate::crypto::encode_signing_key_did(&signing_key);
        if crate::collaboration_profile_authority::load_existing_device_did(data_dir)
            .map_err(|_| Refused(crate::agents::DEVICE_KEY_UNREADABLE.to_string()))?
            .as_deref()
            == Some(agent_did.as_str())
        {
            anyhow::bail!("agent signing DID collided with the Home device DID");
        }
        let mut bundle = AgentSigningKeyBundleV1 {
            schema: AGENT_SIGNING_KEY_BUNDLE_SCHEMA.to_string(),
            agent_id: agent_id.to_string(),
            agent_did: agent_did.clone(),
            signing_seed_hex: hex::encode(seed.as_slice()),
            created_at,
        };
        let plaintext = Zeroizing::new(serde_json::to_vec(&bundle)?);
        bundle.signing_seed_hex.zeroize();
        if plaintext.len() > MAX_AGENT_SIGNING_KEY_BUNDLE_BYTES {
            return Err(Refused(BUNDLE_TOO_LARGE.to_string()).into());
        }
        let object_uri = agent_signing_key_uri(localhost_root);
        let path = agent_signing_key_path(data_dir, localhost_root)?;
        let encrypted = seal_agent_signing_key_bundle(
            agent_id,
            localhost_root,
            &object_uri,
            data_key_id,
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
/// owner-only.
#[cfg(unix)]
fn ensure_agent_signing_key_parent(data_dir: &Path, path: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

    let data_meta = std::fs::symlink_metadata(data_dir)
        .map_err(|_| anyhow::anyhow!("agent signing key data directory cannot be inspected"))?;
    if data_meta.file_type().is_symlink() || !data_meta.is_dir() {
        anyhow::bail!("agent signing key data directory must be a real directory");
    }
    if data_meta.uid() != unsafe { libc::geteuid() } {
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
    current = data_dir.to_path_buf();
    for component in relative.components() {
        current.push(component.as_os_str());
        let metadata = std::fs::symlink_metadata(&current)
            .map_err(|_| anyhow::anyhow!("agent signing key directory cannot be inspected"))?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            anyhow::bail!("agent signing key directory must be a real directory");
        }
        let mut options = std::fs::OpenOptions::new();
        options
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW);
        let directory = options
            .open(&current)
            .map_err(|_| anyhow::anyhow!("agent signing key directory must be a real directory"))?;
        let opened = directory
            .metadata()
            .map_err(|_| anyhow::anyhow!("agent signing key directory cannot be inspected"))?;
        if opened.uid() != unsafe { libc::geteuid() } || opened.permissions().mode() & 0o077 != 0 {
            anyhow::bail!("agent signing key directory must be owner-only");
        }
    }
    ensure_no_symlink_components(data_dir, path)?;
    Ok(())
}

pub(crate) fn remove_agent_signing_key_file(data_dir: &Path, localhost_root: &str) {
    let Ok(path) = agent_signing_key_path(data_dir, localhost_root) else {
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
    agent_data_key: &[u8; 32],
    recorded_did: &str,
) -> anyhow::Result<(String, SigningKey)> {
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
        let object_uri = agent_signing_key_uri(localhost_root);
        let path = agent_signing_key_path(data_dir, localhost_root)?;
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
        if encrypted.len() as u64 != len
            || !String::from_utf8_lossy(&encrypted).contains(PRINCIPAL_ROOT_OBJECT_SCHEMA)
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
        let decoded_hex = hex::decode(&bundle.signing_seed_hex);
        bundle.signing_seed_hex.zeroize();
        let decoded =
            Zeroizing::new(decoded_hex.map_err(|_| Refused(BUNDLE_MISMATCH.to_string()))?);
        let seed_bytes: [u8; 32] = decoded
            .as_slice()
            .try_into()
            .map_err(|_| Refused(BUNDLE_MISMATCH.to_string()))?;
        drop(decoded);
        let seed = Zeroizing::new(seed_bytes);
        let signing_key = SigningKey::from_bytes(&seed);
        let derived = crate::crypto::encode_signing_key_did(&signing_key);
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
    agent_data_key: &[u8; 32],
) -> anyhow::Result<(String, SigningKey)> {
    let Some(recorded_did) = stored.agent_did.as_deref() else {
        return Err(Refused(crate::agent_admission::NO_SIGNING_KEY.to_string()).into());
    };
    open_verified_signing_key(data_dir, stored, agent_data_key, recorded_did)
}

/// Verifies the sealed signing-key bundle for a stored agent and returns its
/// verified DID. The private `SigningKey` stays inside this module.
pub(crate) fn verify_agent_signing_key(
    data_dir: &Path,
    stored: &StoredAgent,
    agent_data_key: &[u8; 32],
) -> anyhow::Result<String> {
    open_verified_signing_key_for_stored(data_dir, stored, agent_data_key)
        .map(|(did, _signing_key)| did)
}

/// Signs one domain-separated envelope with the agent's own signing key.
///
/// Admission verifies the sealed bundle through `verify_agent_signing_key`.
/// The agent launch route then calls this signer to prove the verified key
/// can domain-sign. `stored_agent` refuses a Home with agents off, an
/// inactive agent, a retired agent, and an owner who is not an admin, before
/// the key is opened. Guests never receive the key.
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
        let key = Zeroizing::new(crate::auth::open_agent_root_data_key(
            data_dir,
            &stored.protection,
        )?);
        let (_did, signing_key) = open_verified_signing_key_for_stored(data_dir, &stored, &key)?;
        crate::signature_envelope::sign_envelope(&signing_key, payload, domain)
    }
}
