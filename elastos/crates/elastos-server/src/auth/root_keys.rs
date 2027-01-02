//! The keys of people's files: how they come out of a Recovery Kit, a stored Kit
//! or an owner's key, and what works with them.
//!
//! In the process that serves a person's Home none of these keys is ever here. It
//! asks the key keeper ([`crate::key_keeper`]) at the same places, and a
//! [`RootDataKey`] is then only the keeper's word for the key.

use super::*;
use crate::home_key_custody::SecretKey32;
#[cfg(unix)]
use crate::key_keeper::{kept, FileName, Keeper};
use elastos_runtime::auth::PrincipalRootCryptoProfileV1;
use elastos_wallet_contract::WipingJson;

/// The key of one person's files, or the word of the process that keeps it.
pub(crate) enum RootDataKey {
    /// Keep the original decrypted allocation through verification and dispatch.
    /// Moving an inline array could leave unowned copies on the stack.
    Here(SecretKey32),
    #[cfg(unix)]
    Kept {
        keeper: std::sync::Arc<Keeper>,
        token: String,
    },
}

impl RootDataKey {
    pub(crate) fn new(
        bytes: zeroize::Zeroizing<Vec<u8>>,
        error: &'static str,
    ) -> anyhow::Result<Self> {
        SecretKey32::from_slice(&bytes, error).map(Self::Here)
    }

    #[cfg(test)]
    pub(crate) fn from_secret(key: SecretKey32) -> Self {
        Self::Here(key)
    }

    pub(crate) fn decode(encoded: &[u8]) -> Result<Self, hex::FromHexError> {
        // The half of a refused text is erased as the whole one is.
        let mut decoded = Self::Here(SecretKey32::default());
        if let Self::Here(key) = &mut decoded {
            hex::decode_to_slice(encoded, key.as_mut_slice())?;
        }
        Ok(decoded)
    }

    /// The key itself, in a process that may have it.
    pub(crate) fn here(&self) -> anyhow::Result<&SecretKey32> {
        match self {
            Self::Here(key) => Ok(key),
            #[cfg(unix)]
            Self::Kept { .. } => anyhow::bail!("this process does not have the key of these files"),
        }
    }
}

impl std::fmt::Debug for RootDataKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RootDataKey")
    }
}

impl Drop for RootDataKey {
    fn drop(&mut self) {
        if let Self::Here(key) = self {
            zeroize::Zeroize::zeroize(key);
            #[cfg(all(test, unix))]
            crate::library::context_tests::observe_wipe(key.as_slice());
        }
    }
}

/// What reads and writes protected files with a key, wherever the key is.
pub(crate) trait FilesKey {
    fn key_id(&self) -> String;
    /// Full parse, binding and AES-GCM over an envelope's whole bytes.
    fn open(
        &self,
        expected: &PrincipalRootObjectExpectation<'_>,
        bytes: &[u8],
    ) -> anyhow::Result<zeroize::Zeroizing<Vec<u8>>>;
    /// For a file that is being put under protection or taken back: it comes as
    /// it is, also when it is one that holds a key.
    fn open_moving(
        &self,
        expected: &PrincipalRootObjectExpectation<'_>,
        bytes: &[u8],
    ) -> anyhow::Result<zeroize::Zeroizing<Vec<u8>>> {
        self.open(expected, bytes)
    }
    fn seal(
        &self,
        expected: &PrincipalRootObjectExpectation<'_>,
        plaintext: &[u8],
    ) -> anyhow::Result<Vec<u8>>;
}

impl FilesKey for [u8; 32] {
    fn key_id(&self) -> String {
        principal_data_key_id(self)
    }

    fn open(
        &self,
        expected: &PrincipalRootObjectExpectation<'_>,
        bytes: &[u8],
    ) -> anyhow::Result<zeroize::Zeroizing<Vec<u8>>> {
        let envelope: PrincipalRootObjectEnvelopeV1 = serde_json::from_slice(bytes)?;
        validate_principal_root_object_envelope(
            &envelope,
            expected.principal_id,
            expected.localhost_root,
            expected
                .data_key_id
                .ok_or_else(|| anyhow!("principal-root object has no key to open it"))?,
            expected.object_uri,
        )?;
        let nonce = b64_url_decode(&envelope.nonce)?;
        if nonce.len() != 12 {
            anyhow::bail!("principal-root object nonce must be 12 bytes");
        }
        let ciphertext = b64_url_decode(&envelope.ciphertext)?;
        decrypt_aes256_gcm_bytes_with_aad(
            self,
            &nonce,
            &ciphertext,
            principal_root_object_aad(&envelope).as_bytes(),
        )
    }

    fn seal(
        &self,
        expected: &PrincipalRootObjectExpectation<'_>,
        plaintext: &[u8],
    ) -> anyhow::Result<Vec<u8>> {
        let mut nonce = [0u8; 12];
        rand::rngs::OsRng.fill_bytes(&mut nonce);
        let mut envelope = PrincipalRootObjectEnvelopeV1 {
            schema: PRINCIPAL_ROOT_OBJECT_SCHEMA.to_string(),
            principal_id: expected.principal_id.to_string(),
            localhost_root: expected.localhost_root.to_string(),
            data_key_id: expected
                .data_key_id
                .ok_or_else(|| anyhow!("principal-root object has no key to seal it"))?
                .to_string(),
            object_uri: expected.object_uri.to_string(),
            cipher: DEFAULT_PRINCIPAL_ROOT_CIPHER.to_string(),
            nonce: b64_url(&nonce),
            ciphertext: String::new(),
        };
        envelope.ciphertext = encrypt_aes256_gcm_bytes_with_aad(
            self,
            &nonce,
            plaintext,
            principal_root_object_aad(&envelope).as_bytes(),
        )?;
        serde_json::to_vec_pretty(&envelope).map_err(Into::into)
    }
}

#[cfg(unix)]
fn file_name(expected: &PrincipalRootObjectExpectation<'_>) -> anyhow::Result<FileName> {
    Ok(FileName {
        principal_id: expected.principal_id.to_string(),
        localhost_root: expected.localhost_root.to_string(),
        object_uri: expected.object_uri.to_string(),
        data_key_id: expected
            .data_key_id
            .ok_or_else(|| anyhow!("principal-root object has no key to open it"))?
            .to_string(),
    })
}

impl FilesKey for RootDataKey {
    fn key_id(&self) -> String {
        match self {
            Self::Here(key) => principal_data_key_id(key.as_slice()),
            #[cfg(unix)]
            Self::Kept { token, .. } => crate::key_keeper::token::name_of(token)
                .unwrap_or_default()
                .to_string(),
        }
    }

    fn open(
        &self,
        expected: &PrincipalRootObjectExpectation<'_>,
        bytes: &[u8],
    ) -> anyhow::Result<zeroize::Zeroizing<Vec<u8>>> {
        match self {
            Self::Here(key) => (**key).open(expected, bytes),
            #[cfg(unix)]
            Self::Kept { keeper, token } => {
                keeper.open_file(token, file_name(expected)?, false, bytes)
            }
        }
    }

    fn open_moving(
        &self,
        expected: &PrincipalRootObjectExpectation<'_>,
        bytes: &[u8],
    ) -> anyhow::Result<zeroize::Zeroizing<Vec<u8>>> {
        match self {
            Self::Here(key) => (**key).open(expected, bytes),
            #[cfg(unix)]
            Self::Kept { keeper, token } => {
                keeper.open_file(token, file_name(expected)?, true, bytes)
            }
        }
    }

    fn seal(
        &self,
        expected: &PrincipalRootObjectExpectation<'_>,
        plaintext: &[u8],
    ) -> anyhow::Result<Vec<u8>> {
        match self {
            Self::Here(key) => (**key).seal(expected, plaintext),
            #[cfg(unix)]
            Self::Kept { keeper, token } => {
                keeper.seal_file(token, file_name(expected)?, plaintext)
            }
        }
    }
}

/// One envelope for a file of this person, sealed under their key.
#[cfg(unix)]
pub(crate) fn encrypt_principal_root_object_bytes(
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    protection: &PrincipalRootProtectionV1,
    data_key: &dyn FilesKey,
    plaintext: &[u8],
) -> anyhow::Result<Vec<u8>> {
    data_key.seal(
        &PrincipalRootObjectExpectation {
            principal_id,
            localhost_root,
            object_uri,
            data_key_id: Some(&protection.data_key_id),
        },
        plaintext,
    )
}

// -- the key of a person's files --------------------------------------------

pub(crate) fn principal_root_data_key_from_protection(
    data_dir: &Path,
    protection: &PrincipalRootProtectionV1,
) -> anyhow::Result<RootDataKey> {
    if protection.crypto.cipher != DEFAULT_PRINCIPAL_ROOT_CIPHER {
        anyhow::bail!("unsupported principal-root cipher");
    }
    if protection
        .protectors
        .iter()
        .any(|protector| protector.kind == PrincipalRootProtectorKind::OwnerRoot)
    {
        return open_agent_root_data_key(data_dir, protection);
    }
    #[cfg(unix)]
    if let Some(keeper) = kept(data_dir) {
        archive_custody::ensure_open(data_dir)?;
        return keeper.files_key(protection);
    }
    let archive = reads::recovery_kit_archive(protection)?;
    let kit = recovery_kit_from_archive(data_dir, archive)?;
    let key = verify_recovery_kit_material(&kit)?;
    if kit.principal_id != protection.principal_id
        || kit.localhost_root != protection.localhost_root
        || kit.data_key_id != protection.data_key_id
    {
        anyhow::bail!("recovery kit archive is not bound to this principal root");
    }
    Ok(key)
}

/// An agent's data key, opened from the wrap its own stored protection holds.
/// Nothing but the checked key leaves this function.
pub(crate) fn open_agent_root_data_key(
    data_dir: &Path,
    protection: &PrincipalRootProtectionV1,
) -> anyhow::Result<RootDataKey> {
    let (owner_id, nonce, wrapped) = crate::agents::stored_wrap(data_dir, protection)?;
    let owner_root =
        principal_stored_localhost_root(Some(data_dir), &owner_id).map_err(anyhow::Error::msg)?;
    let owner = load_principal_root_protection(data_dir, &owner_id, &owner_root)?
        .ok_or_else(|| anyhow!("agent's owner holds no storage protection"))?;
    #[cfg(unix)]
    if let Some(keeper) = kept(data_dir) {
        archive_custody::ensure_open(data_dir)?;
        return keeper.open_agent_key(&owner, protection, &nonce, &wrapped);
    }
    let owner_key = principal_root_data_key_from_protection(data_dir, &owner)?;
    unwrap_agent_data_key(&owner_key, &owner, protection, &nonce, &wrapped)
}

/// Opens an agent's data key with its owner's.
pub(crate) fn unwrap_agent_data_key(
    owner_key: &RootDataKey,
    owner: &PrincipalRootProtectionV1,
    agent: &PrincipalRootProtectionV1,
    nonce: &[u8],
    wrapped: &[u8],
) -> anyhow::Result<RootDataKey> {
    let wrap_key = agent_wrap_key(owner_key, &owner.principal_id, agent)?;
    let key = decrypt_aes256_gcm_bytes(wrap_key.as_slice(), nonce, wrapped)
        .map_err(|_| anyhow!("principal-root decrypt failed"))?;
    let key = RootDataKey::new(key, "agent data key has the wrong length")?;
    if key.key_id() != agent.data_key_id {
        anyhow::bail!("agent data key does not match its protection");
    }
    Ok(key)
}

/// What an owner-root wrap key is derived for. Each part is length-prefixed
/// in the derivation, so no two inputs can run together.
const OWNER_ROOT_WRAP_INFO: &str = "elastos/usersai-owner-root/v1";

/// [`agent_wrap_key`] for the owner whose record is stored here.
#[cfg(test)]
pub(crate) fn owner_root_wrap_key(
    data_dir: &Path,
    owner_id: &str,
    owner_root: &str,
    agent: &PrincipalRootProtectionV1,
) -> anyhow::Result<Option<SecretKey32>> {
    let Some(owner) = load_principal_root_protection(data_dir, owner_id, owner_root)? else {
        return Ok(None);
    };
    let owner_key = principal_root_data_key_from_protection(data_dir, &owner)?;
    agent_wrap_key(&owner_key, owner_id, agent).map(Some)
}

/// Derives the key that wraps an agent's data key under its owner's root:
/// HKDF-SHA256 over the owner's data key, bound to the owner, the agent, the
/// agent's root and the agent's data key id.
fn agent_wrap_key(
    owner_key: &RootDataKey,
    owner_id: &str,
    agent: &PrincipalRootProtectionV1,
) -> anyhow::Result<SecretKey32> {
    let mut info = Vec::new();
    for part in [
        OWNER_ROOT_WRAP_INFO,
        owner_id,
        agent.principal_id.as_str(),
        agent.localhost_root.as_str(),
        agent.data_key_id.as_str(),
    ] {
        info.extend_from_slice(&(part.len() as u64).to_be_bytes());
        info.extend_from_slice(part.as_bytes());
    }
    let mut key = zeroize::Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(None, owner_key.here()?.as_slice())
        .expand(&info, key.as_mut_slice())
        .map_err(|_| anyhow!("owner-root wrap key derivation failed"))?;
    Ok(SecretKey32::from_zeroizing(key))
}

/// A new key for an agent's files, and its wrap under the owner's key.
pub(crate) struct NewAgentKey {
    pub(crate) key: RootDataKey,
    pub(crate) nonce: Vec<u8>,
    pub(crate) wrapped: String,
}

/// Makes a new key for an agent's files and wraps it under its owner's, whose
/// record stays in here. `agent` gets the new key's id. `None`: the owner has no
/// storage protection.
pub(crate) fn new_agent_data_key(
    data_dir: &Path,
    owner_id: &str,
    owner_root: &str,
    agent: &mut PrincipalRootProtectionV1,
) -> anyhow::Result<Option<NewAgentKey>> {
    let Some(owner) = load_principal_root_protection(data_dir, owner_id, owner_root)? else {
        return Ok(None);
    };
    #[cfg(unix)]
    if let Some(keeper) = kept(data_dir) {
        archive_custody::ensure_open(data_dir)?;
        let new = keeper.new_agent_key(&owner, agent)?;
        agent.data_key_id = new.key.key_id();
        return Ok(Some(new));
    }
    let owner_key = principal_root_data_key_from_protection(data_dir, &owner)?;
    make_agent_data_key(&owner_key, &owner, agent).map(Some)
}

pub(crate) fn make_agent_data_key(
    owner_key: &RootDataKey,
    owner: &PrincipalRootProtectionV1,
    agent: &mut PrincipalRootProtectionV1,
) -> anyhow::Result<NewAgentKey> {
    let mut key = SecretKey32::default();
    rand::rngs::OsRng.fill_bytes(key.as_mut_slice());
    agent.data_key_id = principal_data_key_id(key.as_slice());
    let wrap_key = agent_wrap_key(owner_key, &owner.principal_id, agent)?;
    let (nonce, wrapped) = wrap_agent_data_key(&wrap_key, &key)?;
    Ok(NewAgentKey {
        key: RootDataKey::Here(key),
        nonce,
        wrapped,
    })
}

/// The nonce is fresh and random each time, so two wraps of one key never match.
pub(crate) fn wrap_agent_data_key(
    wrap_key: &[u8; 32],
    data_key: &[u8; 32],
) -> anyhow::Result<(Vec<u8>, String)> {
    let mut nonce = vec![0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let wrapped = encrypt_aes256_gcm_bytes(wrap_key, &nonce, data_key)?;
    Ok((nonce, wrapped))
}

// -- Recovery Kits ------------------------------------------------------------

pub(crate) fn recovery_archive_from_kit(
    data_dir: &Path,
    kit: &RecoveryKitV1,
) -> anyhow::Result<PrincipalRootRecoveryArchiveV1> {
    #[cfg(unix)]
    if let Some(keeper) = kept(data_dir) {
        archive_custody::ensure_open(data_dir)?;
        return keeper.store_kit(kit);
    }
    let archive_key = load_or_create_recovery_archive_key(data_dir)?;
    let mut nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let bytes = zeroize::Zeroizing::new(serde_json::to_vec(kit)?);
    Ok(PrincipalRootRecoveryArchiveV1 {
        cipher: kit.crypto.cipher.clone(),
        nonce: b64_url(&nonce),
        encrypted_recovery_kit: encrypt_aes256_gcm_bytes(archive_key.as_ref(), &nonce, &bytes)?,
        created_at: kit.created_at,
    })
}

/// The stored Kit of a person. With a key keeper the phrase in it is only the
/// keeper's word for the phrase: see [`hand_over`].
pub(crate) fn stored_recovery_kit(
    data_dir: &Path,
    principal_id: &str,
    archive: &PrincipalRootRecoveryArchiveV1,
) -> anyhow::Result<RecoveryKitV1> {
    #[cfg(unix)]
    if let Some(keeper) = kept(data_dir) {
        if archive.cipher != DEFAULT_PRINCIPAL_ROOT_CIPHER {
            anyhow::bail!("unsupported recovery kit archive cipher");
        }
        archive_custody::ensure_open(data_dir)?;
        return keeper.stored_kit(principal_id, archive);
    }
    #[cfg(not(unix))]
    let _ = principal_id;
    recovery_kit_from_archive(data_dir, archive)
}

/// In the process that has the key.
pub(crate) fn recovery_kit_from_archive(
    data_dir: &Path,
    archive: &PrincipalRootRecoveryArchiveV1,
) -> anyhow::Result<RecoveryKitV1> {
    if archive.cipher != DEFAULT_PRINCIPAL_ROOT_CIPHER {
        anyhow::bail!("unsupported recovery kit archive cipher");
    }
    let archive_key = reads::load_existing_recovery_archive_key(data_dir)?;
    let nonce = b64_url_decode(&archive.nonce)?;
    if nonce.len() != 12 {
        anyhow::bail!("recovery kit archive nonce must be 12 bytes");
    }
    let ciphertext = b64_url_decode(&archive.encrypted_recovery_kit)?;
    let plaintext = decrypt_aes256_gcm_bytes(&archive_key[..], &nonce, &ciphertext)?;
    serde_json::from_slice(&plaintext).map_err(Into::into)
}

/// Both are the same Kit. The caller has opened both with their phrases, so where
/// these are only named, the same key behind the same salt says that they agree.
pub(crate) fn same_kit(one: &RecoveryKitV1, other: &RecoveryKitV1) -> bool {
    #[cfg(unix)]
    if [one, other]
        .iter()
        .all(|kit| crate::key_keeper::token::from_phrase(&kit.recovery_phrase).is_some())
    {
        let mut one = one.clone();
        one.recovery_phrase.clone_from(&other.recovery_phrase);
        return one == *other;
    }
    one == other
}

pub(crate) fn verify_recovery_kit_material(kit: &RecoveryKitV1) -> anyhow::Result<RootDataKey> {
    elastos_runtime::auth::validate_recovery_kit(kit).map_err(anyhow::Error::msg)?;
    #[cfg(unix)]
    if let Some(keeper) = crate::key_keeper::keeper_of_kit(kit)? {
        return keeper.kit_key(kit);
    }
    let data_key = recovery_kit_data_key(kit)?;
    let descriptor = decrypt_root_descriptor(kit, data_key.here()?.as_slice())?;
    if descriptor.get("schema").and_then(Value::as_str) != Some(RECOVERY_DESCRIPTOR_SCHEMA)
        || descriptor.get("principal_id").and_then(Value::as_str) != Some(kit.principal_id.as_str())
        || descriptor.get("localhost_root").and_then(Value::as_str)
            != Some(kit.localhost_root.as_str())
        || descriptor.get("data_key_id").and_then(Value::as_str) != Some(kit.data_key_id.as_str())
    {
        anyhow::bail!("recovery kit root descriptor binding mismatch");
    }
    Ok(data_key)
}

pub(crate) fn recovery_kit_data_key(kit: &RecoveryKitV1) -> anyhow::Result<RootDataKey> {
    #[cfg(unix)]
    if let Some(keeper) = crate::key_keeper::keeper_of_kit(kit)? {
        return keeper.kit_key(kit);
    }
    let salt = b64_url_decode(&kit.salt)?;
    let nonce = b64_url_decode(&kit.nonce)?;
    if salt.len() != 32 {
        anyhow::bail!("recovery kit salt must be 32 bytes");
    }
    if nonce.len() != 12 {
        anyhow::bail!("recovery kit nonce must be 12 bytes");
    }
    let wrapping_key = derive_recovery_wrapping_key(
        &kit.recovery_phrase,
        &salt,
        &kit.principal_id,
        &kit.localhost_root,
    )?;
    let wrapped_data_key = b64_url_decode(&kit.wrapped_data_key)?;
    let raw = decrypt_aes256_gcm_bytes(&wrapping_key[..], &nonce, &wrapped_data_key)?;
    let key = RootDataKey::new(raw, "recovered principal data key must be 32 bytes")?;
    if key.key_id() != kit.data_key_id {
        anyhow::bail!("recovery kit data key binding mismatch");
    }
    Ok(key)
}

pub(crate) fn derive_recovery_wrapping_key(
    recovery_phrase: &str,
    salt: &[u8],
    principal_id: &str,
    localhost_root: &str,
) -> anyhow::Result<SecretKey32> {
    let hk = Hkdf::<Sha256>::new(Some(salt), recovery_phrase.as_bytes());
    let mut key = zeroize::Zeroizing::new([0u8; 32]);
    let info = format!("elastos:root-recovery:v1:{principal_id}:{localhost_root}");
    hk.expand(info.as_bytes(), key.as_mut_slice())
        .map_err(|_| anyhow!("recovery key derivation failed"))?;
    Ok(SecretKey32::from_zeroizing(key))
}

/// A new Recovery Kit with a new key for this person's files.
pub(crate) fn new_recovery_kit(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    created_at: u64,
) -> anyhow::Result<RecoveryKitV1> {
    #[cfg(unix)]
    if let Some(keeper) = kept(data_dir) {
        return keeper.new_kit(principal_id, localhost_root, created_at);
    }
    #[cfg(not(unix))]
    let _ = data_dir;
    make_recovery_kit(principal_id, localhost_root, created_at)
}

pub(crate) fn make_recovery_kit(
    principal_id: &str,
    localhost_root: &str,
    created_at: u64,
) -> anyhow::Result<RecoveryKitV1> {
    let mut data_key = SecretKey32::default();
    let mut salt = [0u8; 32];
    let mut wrap_nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(data_key.as_mut_slice());
    rand::rngs::OsRng.fill_bytes(&mut salt);
    rand::rngs::OsRng.fill_bytes(&mut wrap_nonce);
    let recovery_phrase = random_recovery_phrase();
    let crypto = PrincipalRootCryptoProfileV1 {
        recovery_kdf: "hkdf-sha256".to_string(),
        ..PrincipalRootCryptoProfileV1::default()
    };
    let wrapping_key =
        derive_recovery_wrapping_key(&recovery_phrase, &salt, principal_id, localhost_root)?;
    let wrapped_data_key =
        encrypt_aes256_gcm_bytes(&wrapping_key[..], &wrap_nonce, data_key.as_slice())?;
    let data_key_id = principal_data_key_id(data_key.as_slice());
    let descriptor = serde_json::json!({
        "schema": RECOVERY_DESCRIPTOR_SCHEMA,
        "principal_id": principal_id,
        "localhost_root": localhost_root,
        "data_key_id": data_key_id,
        "created_at": created_at,
    });
    let mut descriptor_nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut descriptor_nonce);
    let descriptor_bytes = serde_json::to_vec(&descriptor)?;
    let descriptor_ciphertext =
        encrypt_aes256_gcm_bytes(data_key.as_slice(), &descriptor_nonce, &descriptor_bytes)?;
    let encrypted_root_descriptor = format!(
        "aes-256-gcm:v1:{}:{}",
        b64_url(&descriptor_nonce),
        descriptor_ciphertext
    );
    let short = |text: String| hex::encode(&Sha256::digest(text.as_bytes())[..16]);
    let kit_id = format!(
        "kit:{}",
        short(format!(
            "{principal_id}:{localhost_root}:{created_at}:{}",
            b64_url(&salt)
        ))
    );
    let protector_id = format!(
        "protector:recovery:{}",
        short(format!("{kit_id}:{data_key_id}"))
    );
    Ok(RecoveryKitV1 {
        schema: elastos_runtime::auth::RECOVERY_KIT_SCHEMA.to_string(),
        kit_id,
        protector_id,
        principal_id: principal_id.to_string(),
        localhost_root: localhost_root.to_string(),
        data_key_id,
        recovery_phrase,
        salt: b64_url(&salt),
        nonce: b64_url(&wrap_nonce),
        wrapped_data_key,
        encrypted_root_descriptor,
        crypto,
        created_at,
        instructions: vec![
            say!("server.keep_this_recovery_kit_private_and_offline_it_2").to_string(),
            say!("server.to_use_it_on_a_home_you_cannot_sign_in_to_use").to_string(),
        ],
    })
}

fn random_recovery_phrase() -> String {
    let mut bytes = [0u8; 20];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
        .as_bytes()
        .chunks(4)
        .map(|chunk| std::str::from_utf8(chunk).unwrap_or_default().to_string())
        .collect::<Vec<_>>()
        .join("-")
}

/// A person brought this Kit. With a key keeper its phrase goes there at once, and
/// Home works on with the keeper's word for it.
pub(crate) fn take_kit(data_dir: &Path, kit: RecoveryKitV1) -> anyhow::Result<RecoveryKitV1> {
    #[cfg(unix)]
    if let Some(keeper) = kept(data_dir) {
        return keeper.take_kit(kit);
    }
    #[cfg(not(unix))]
    let _ = data_dir;
    Ok(kit)
}

/// The person has just proved who they are and takes this record with them, under
/// their password when they gave one. Its secrets are in place then.
pub(crate) fn hand_over(
    data_dir: &Path,
    principal_id: &str,
    record: WipingJson,
    password: Option<&str>,
) -> anyhow::Result<WipingJson> {
    #[cfg(unix)]
    if let Some(keeper) = kept(data_dir) {
        return keeper.hand_over(principal_id, &record, password);
    }
    let _ = (data_dir, principal_id);
    crate::api::auth_gateway::sealed_for_person(record.into_value(), password)
}

/// A person brought this record back, open or under their password. The answer is the
/// open record and its digest. With a key keeper its secrets stay there.
pub(crate) fn take_back(
    data_dir: &Path,
    bundle: Option<&Value>,
    package: Option<&Value>,
    password: Option<&str>,
) -> anyhow::Result<(WipingJson, String)> {
    #[cfg(unix)]
    if let Some(keeper) = kept(data_dir) {
        // Both forms name their person in the open. One that does not is refused, and
        // the reason can be that a later version of Home made it.
        let Some(person) = bundle
            .or(package)
            .and_then(|record| record.get("principal_id"))
            .and_then(Value::as_str)
        else {
            return Err(crate::api::recovery_note::names_nobody(bundle, package));
        };
        let opened = keeper.take_back(
            person,
            &crate::key_keeper::BroughtBack {
                bundle: bundle.cloned(),
                package: package.cloned(),
                password: password.map(str::to_string),
            },
        )?;
        return Ok((opened.bundle, opened.sha256));
    }
    #[cfg(not(unix))]
    let _ = data_dir;
    crate::api::auth_gateway::opened_from_person(bundle, package, password)
}

// -- signing keys inside protected files --------------------------------------

/// Whose signing key a protected file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SeedOf {
    Profile,
    Agent,
}

/// A new signing key for a Profile or an agent, as the text that its protected file
/// holds, and what signs with it.
pub(crate) fn new_signing_seed(
    data_dir: &Path,
    of: SeedOf,
) -> anyhow::Result<(zeroize::Zeroizing<String>, elastos_identity::DidSigner)> {
    #[cfg(unix)]
    if let Some(keeper) = kept(data_dir) {
        archive_custody::ensure_open(data_dir)?;
        let text = zeroize::Zeroizing::new(keeper.new_seed(of)?);
        let signer = seed_signer(&text)?;
        return Ok((text, signer));
    }
    let _ = (data_dir, of);
    let mut seed = zeroize::Zeroizing::new([0u8; 32]);
    rand::rngs::OsRng.fill_bytes(seed.as_mut_slice());
    let text = zeroize::Zeroizing::new(hex::encode(seed.as_slice()));
    Ok((text, ed25519_dalek::SigningKey::from_bytes(&seed).into()))
}

/// What signs with the key in a protected file: the text there is the key in hex,
/// or the keeper's word for it.
pub(crate) fn seed_signer(text: &str) -> anyhow::Result<elastos_identity::DidSigner> {
    #[cfg(unix)]
    if let Some(signer) = crate::key_keeper::signer_of_token(text)? {
        return Ok(signer);
    }
    // Decode straight into the zeroizing array. A plain `[u8; 32]` would
    // be copied, and that copy would not be erased.
    let mut seed = zeroize::Zeroizing::new([0u8; 32]);
    hex::decode_to_slice(text.as_bytes(), seed.as_mut_slice())
        .map_err(|error| anyhow!("invalid signing seed: {error}"))?;
    Ok(ed25519_dalek::SigningKey::from_bytes(&seed).into())
}
