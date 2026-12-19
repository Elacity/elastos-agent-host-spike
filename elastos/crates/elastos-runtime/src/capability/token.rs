//! Capability token types and cryptographic operations
//!
//! CRITICAL: This structure is signed. Adding fields later breaks existing tokens.
//! Design for extensibility NOW.

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use uuid::Uuid;

use crate::primitives::time::SecureTimestamp;

/// Unique identifier for a capability token
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TokenId(pub(crate) [u8; 16]);

impl TokenId {
    /// Generate a new random token ID
    pub fn new() -> Self {
        Self(*Uuid::new_v4().as_bytes())
    }

    /// Create from bytes
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// Get the raw bytes
    pub fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    /// Create from hex string
    pub fn from_hex(hex_str: &str) -> Result<Self, String> {
        let bytes = hex::decode(hex_str).map_err(|e| format!("Invalid hex: {}", e))?;
        if bytes.len() != 16 {
            return Err(format!("Expected 16 bytes, got {}", bytes.len()));
        }
        let mut arr = [0u8; 16];
        arr.copy_from_slice(&bytes);
        Ok(Self(arr))
    }
}

impl Default for TokenId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for TokenId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", hex::encode(self.0))
    }
}

/// Resource identifier (elastos://Qm123 or localhost://Users/self/Documents/photos/*)
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ResourceId(pub(crate) String);

impl ResourceId {
    pub fn new(resource: impl Into<String>) -> Self {
        Self(resource.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Normalize a resource path: collapse repeated `/` and reject `.`/`..` segments
    /// in the path portion (after the `://` scheme).
    fn normalize(s: &str) -> String {
        // Find the path portion (after "://host" or "://")
        if let Some(scheme_end) = s.find("://") {
            let (scheme, rest) = s.split_at(scheme_end + 3);
            let normalized: Vec<&str> = rest
                .split('/')
                .filter(|seg| !seg.is_empty() && *seg != ".")
                .collect();
            format!("{}{}", scheme, normalized.join("/"))
        } else {
            s.to_string()
        }
    }

    /// Check if this resource ID matches a pattern
    /// Supports wildcards: localhost://Users/self/Documents/photos/* matches localhost://Users/self/Documents/photos/vacation.jpg
    /// Normalizes paths (collapses `//`, rejects `.`/`..` segments) before comparison
    pub fn matches(&self, pattern: &ResourceId) -> bool {
        let pattern_norm = Self::normalize(pattern.as_str());
        let resource_norm = Self::normalize(self.as_str());

        if pattern_norm.ends_with("/*") {
            let prefix = &pattern_norm[..pattern_norm.len() - 1];
            if !resource_norm.starts_with(prefix) {
                return false;
            }
            // Reject path traversal: the suffix after the prefix must not contain ".."
            let suffix = &resource_norm[prefix.len()..];
            !suffix.split('/').any(|seg| seg == "..")
        } else {
            resource_norm == pattern_norm
        }
    }
}

impl fmt::Display for ResourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Actions that can be performed on a resource
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Read,
    Write,
    Execute,
    Message,
    Delete,
    Admin,
    /// Spend the user's money. Distinct from `Write` so that generic write
    /// authority on a resource (e.g. `elastos://object/*`) never doubles as
    /// authority to purchase against it.
    Buy,
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Action::Read => write!(f, "read"),
            Action::Write => write!(f, "write"),
            Action::Execute => write!(f, "execute"),
            Action::Message => write!(f, "message"),
            Action::Delete => write!(f, "delete"),
            Action::Admin => write!(f, "admin"),
            Action::Buy => write!(f, "buy"),
        }
    }
}

/// Extensible constraints for capability tokens
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenConstraints {
    /// Revocation epoch - reject if < global epoch
    pub(crate) epoch: u64,

    /// Can this token be passed to another capsule?
    pub(crate) delegatable: bool,

    /// Ceiling for data classification (0-255, None = no restriction)
    pub(crate) max_classification: Option<u8>,

    /// Use-limited tokens (None = unlimited)
    pub(crate) max_uses: Option<u32>,
}

impl TokenConstraints {
    /// Create constraints with specific values
    pub fn new(
        epoch: u64,
        delegatable: bool,
        max_classification: Option<u8>,
        max_uses: Option<u32>,
    ) -> Self {
        Self {
            epoch,
            delegatable,
            max_classification,
            max_uses,
        }
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn delegatable(&self) -> bool {
        self.delegatable
    }
    pub fn max_classification(&self) -> Option<u8> {
        self.max_classification
    }
    pub fn max_uses(&self) -> Option<u32> {
        self.max_uses
    }
}

/// Capability token - cryptographic proof of permission
///
/// NOTE: This structure is signed. An unbound token is stored as version 1,
/// with no `principal_did` on the wire, so a Home that already saved a grant
/// can still read it and an older Runtime can still read a grant this Runtime
/// writes for no principal. A bound token is version 2, which an older
/// Runtime cannot read.
///
/// Fields are `pub(crate)` — only the runtime can construct and mutate tokens.
/// External consumers use the read-only accessor methods.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilityToken {
    // === VERSIONING (future-proofing) ===
    /// 1 is an unbound token on the original wire. 2 signs `principal_did`.
    pub(crate) version: u8,

    // === CORE IDENTITY ===
    /// Unique token identifier
    pub(crate) id: TokenId,

    /// Who can use this token (capsule ID)
    pub(crate) capsule: String,

    /// Principal this grant binds. Absent on the version-1 wire. Version 2
    /// always writes it, including `None`, so later fields stay aligned.
    #[serde(default)]
    pub(crate) principal_did: Option<String>,

    /// Ed25519 pubkey of issuer (for multi-key future)
    pub(crate) issuer: [u8; 32],

    // === PERMISSION ===
    /// What resource this grants access to
    pub(crate) resource: ResourceId,

    /// What action is allowed
    pub(crate) action: Action,

    // === CONSTRAINTS (extensible) ===
    pub(crate) constraints: TokenConstraints,

    // === TEMPORAL ===
    /// When created (audit + anti-backdating)
    pub(crate) issued_at: SecureTimestamp,

    /// When expires (None = until revoked)
    pub(crate) expiry: Option<SecureTimestamp>,

    // === SIGNATURE ===
    /// Ed25519 signature over all above fields
    #[serde(with = "signature_serde")]
    pub(crate) signature: [u8; 64],
}

mod signature_serde {
    use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S>(sig: &[u8; 64], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        BASE64.encode(sig).serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<[u8; 64], D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        let bytes = BASE64.decode(&s).map_err(serde::de::Error::custom)?;
        bytes
            .try_into()
            .map_err(|_| serde::de::Error::custom("signature must be 64 bytes"))
    }
}

/// Version-1 bincode layout, from before `principal_did`.
///
/// Field order is the stored token an installed Home already has. `to_bytes`
/// emits this for an unbound token. `from_bytes` reads it when byte 0 is 1.
#[derive(Serialize, Deserialize)]
struct VersionOneToken {
    version: u8,
    id: TokenId,
    capsule: String,
    issuer: [u8; 32],
    resource: ResourceId,
    action: Action,
    constraints: TokenConstraints,
    issued_at: SecureTimestamp,
    expiry: Option<SecureTimestamp>,
    #[serde(with = "signature_serde")]
    signature: [u8; 64],
}

impl VersionOneToken {
    fn from_unbound(token: &CapabilityToken) -> Self {
        debug_assert_eq!(token.version, CapabilityToken::UNBOUND_VERSION);
        debug_assert!(token.principal_did.is_none());
        Self {
            version: token.version,
            id: token.id,
            capsule: token.capsule.clone(),
            issuer: token.issuer,
            resource: token.resource.clone(),
            action: token.action,
            constraints: token.constraints.clone(),
            issued_at: token.issued_at,
            expiry: token.expiry,
            signature: token.signature,
        }
    }

    fn into_token(self) -> CapabilityToken {
        CapabilityToken {
            version: self.version,
            id: self.id,
            capsule: self.capsule,
            principal_did: None,
            issuer: self.issuer,
            resource: self.resource,
            action: self.action,
            constraints: self.constraints,
            issued_at: self.issued_at,
            expiry: self.expiry,
            signature: self.signature,
        }
    }
}

/// Fields of [`CapabilityToken::new_for_principal`]. One value keeps the argument list short.
pub struct CapabilityTokenParts {
    pub capsule: String,
    pub principal_did: Option<String>,
    pub issuer: [u8; 32],
    pub resource: ResourceId,
    pub action: Action,
    pub constraints: TokenConstraints,
    pub issued_at: SecureTimestamp,
    pub expiry: Option<SecureTimestamp>,
}

impl CapabilityToken {
    /// Unbound tokens stay on this version so stored grants keep their bytes.
    pub const UNBOUND_VERSION: u8 = 1;

    /// Current token format version. 2 covers `principal_did` in the signature.
    pub const CURRENT_VERSION: u8 = 2;

    /// Create a new unsigned token (signature will be zeroed)
    pub fn new(
        capsule: String,
        issuer: [u8; 32],
        resource: ResourceId,
        action: Action,
        constraints: TokenConstraints,
        issued_at: SecureTimestamp,
        expiry: Option<SecureTimestamp>,
    ) -> Self {
        Self::new_for_principal(CapabilityTokenParts {
            capsule,
            principal_did: None,
            issuer,
            resource,
            action,
            constraints,
            issued_at,
            expiry,
        })
    }

    pub fn new_for_principal(parts: CapabilityTokenParts) -> Self {
        let version = if parts.principal_did.is_none() {
            Self::UNBOUND_VERSION
        } else {
            Self::CURRENT_VERSION
        };
        Self {
            version,
            id: TokenId::new(),
            capsule: parts.capsule,
            principal_did: parts.principal_did,
            issuer: parts.issuer,
            resource: parts.resource,
            action: parts.action,
            constraints: parts.constraints,
            issued_at: parts.issued_at,
            expiry: parts.expiry,
            signature: [0u8; 64],
        }
    }

    // === Read-only accessors ===

    pub fn version(&self) -> u8 {
        self.version
    }

    /// Version 1 is an unbound token on the original wire. Version 2 signs
    /// `principal_did`. Any other version is not live.
    pub(crate) fn version_is_live(&self) -> bool {
        self.version == Self::UNBOUND_VERSION || self.version == Self::CURRENT_VERSION
    }

    pub fn id(&self) -> &TokenId {
        &self.id
    }
    pub fn capsule(&self) -> &str {
        &self.capsule
    }
    pub fn principal_did(&self) -> Option<&str> {
        self.principal_did.as_deref()
    }
    pub fn issuer(&self) -> &[u8; 32] {
        &self.issuer
    }
    pub fn resource(&self) -> &ResourceId {
        &self.resource
    }
    pub fn action(&self) -> Action {
        self.action
    }
    pub fn constraints(&self) -> &TokenConstraints {
        &self.constraints
    }
    pub fn issued_at(&self) -> &SecureTimestamp {
        &self.issued_at
    }
    pub fn expiry(&self) -> Option<&SecureTimestamp> {
        self.expiry.as_ref()
    }

    /// Get the bytes to be signed (everything except signature)
    ///
    /// All variable-length fields are length-prefixed (8-byte LE) to prevent
    /// collision between tokens with different field boundaries (e.g.,
    /// capsule="abc",resource="def" vs capsule="ab",resource="cdef").
    ///
    /// All `Option` fields use explicit `[0]`/`[1]` discriminants so that
    /// `None` and `Some(0)` hash differently.
    pub fn signable_bytes(&self) -> Vec<u8> {
        let mut hasher = Sha256::new();

        // Version
        hasher.update([self.version]);

        // ID (fixed-length, no prefix needed)
        hasher.update(self.id.0);

        // Capsule (variable-length: length-prefix)
        hasher.update((self.capsule.len() as u64).to_le_bytes());
        hasher.update(self.capsule.as_bytes());

        // Version 1 has no principal in the signature, matching tokens already
        // stored on a Home. Version 2 mixes it in. None is [0]. Some is [1],
        // an 8-byte little-endian length, then the bytes.
        if self.version != Self::UNBOUND_VERSION {
            match &self.principal_did {
                None => hasher.update([0u8]),
                Some(did) => {
                    hasher.update([1u8]);
                    hasher.update((did.len() as u64).to_le_bytes());
                    hasher.update(did.as_bytes());
                }
            }
        }

        // Issuer (fixed-length, no prefix needed)
        hasher.update(self.issuer);

        // Resource (variable-length: length-prefix)
        hasher.update((self.resource.0.len() as u64).to_le_bytes());
        hasher.update(self.resource.0.as_bytes());

        // Action
        hasher.update([self.action as u8]);

        // Constraints
        hasher.update(self.constraints.epoch.to_le_bytes());
        hasher.update([self.constraints.delegatable as u8]);

        // Option fields: explicit discriminant
        match self.constraints.max_classification {
            None => hasher.update([0u8]),
            Some(v) => {
                hasher.update([1u8]);
                hasher.update([v]);
            }
        }
        match self.constraints.max_uses {
            None => hasher.update([0u8]),
            Some(v) => {
                hasher.update([1u8]);
                hasher.update(v.to_le_bytes());
            }
        }

        // Temporal
        hasher.update(self.issued_at.unix_secs.to_le_bytes());
        hasher.update(self.issued_at.monotonic_seq.to_le_bytes());
        match &self.expiry {
            None => hasher.update([0u8]),
            Some(expiry) => {
                hasher.update([1u8]);
                hasher.update(expiry.unix_secs.to_le_bytes());
                hasher.update(expiry.monotonic_seq.to_le_bytes());
            }
        }

        hasher.finalize().to_vec()
    }

    /// Sign the token with the given signing key
    pub fn sign(&mut self, signing_key: &SigningKey) {
        let message = self.signable_bytes();
        let signature = signing_key.sign(&message);
        self.signature = signature.to_bytes();
    }

    /// Verify the token's signature against the given public key
    pub fn verify_signature(&self, public_key: &VerifyingKey) -> bool {
        // A version-1 signature does not cover `principal_did`. A principal
        // on that token is unsigned.
        if self.version == Self::UNBOUND_VERSION && self.principal_did.is_some() {
            return false;
        }
        let message = self.signable_bytes();
        let signature = Signature::from_bytes(&self.signature);
        public_key.verify(&message, &signature).is_ok()
    }

    /// Serialize to bytes for storage.
    ///
    /// Byte 0 is the version. Version 1 is the original layout, with no
    /// `principal_did`. Version 2 is this struct, including `principal_did`.
    pub fn to_bytes(&self) -> Result<Vec<u8>, String> {
        let encoded = if self.version == Self::UNBOUND_VERSION {
            if self.principal_did.is_some() {
                return Err(
                    "token serialization failed: a version 1 token cannot carry a principal"
                        .to_string(),
                );
            }
            bincode::serialize(&VersionOneToken::from_unbound(self))
        } else {
            bincode::serialize(self)
        };
        encoded.map_err(|e| format!("token serialization failed: {}", e))
    }

    /// Deserialize from bytes. Byte 0 selects the version-1 or version-2 layout.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let version = match bytes.first() {
            Some(version) => *version,
            None => return Err("failed to deserialize token: empty".to_string()),
        };
        match version {
            Self::UNBOUND_VERSION => {
                let wire = bincode::deserialize::<VersionOneToken>(bytes)
                    .map_err(|e| format!("failed to deserialize token: {}", e))?;
                if wire.version != Self::UNBOUND_VERSION {
                    return Err("failed to deserialize token: version mismatch".to_string());
                }
                Ok(wire.into_token())
            }
            Self::CURRENT_VERSION => {
                let token = bincode::deserialize::<Self>(bytes)
                    .map_err(|e| format!("failed to deserialize token: {}", e))?;
                if token.version != Self::CURRENT_VERSION {
                    return Err("failed to deserialize token: version mismatch".to_string());
                }
                Ok(token)
            }
            other => Err(format!(
                "failed to deserialize token: unsupported version {other}"
            )),
        }
    }

    /// Serialize to base64 for JSON transport
    pub fn to_base64(&self) -> Result<String, String> {
        self.to_bytes().map(|bytes| BASE64.encode(bytes))
    }

    /// Deserialize from base64
    pub fn from_base64(s: &str) -> Result<Self, String> {
        let bytes = BASE64
            .decode(s)
            .map_err(|e| format!("invalid base64: {}", e))?;
        Self::from_bytes(&bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::time::SecureTimestamp;
    use serde::{Deserialize, Serialize};
    use sha2::{Digest, Sha256};

    /// Parent layout, copied here so `to_bytes` cannot be its own oracle.
    #[derive(Serialize, Deserialize)]
    struct StoredVersionOneToken {
        version: u8,
        id: TokenId,
        capsule: String,
        issuer: [u8; 32],
        resource: ResourceId,
        action: Action,
        constraints: TokenConstraints,
        issued_at: SecureTimestamp,
        expiry: Option<SecureTimestamp>,
        #[serde(with = "super::signature_serde")]
        signature: [u8; 64],
    }

    fn version_one_signature_input(token: &CapabilityToken) -> Vec<u8> {
        let mut hasher = Sha256::new();
        hasher.update([token.version]);
        hasher.update(token.id.0);
        hasher.update((token.capsule.len() as u64).to_le_bytes());
        hasher.update(token.capsule.as_bytes());
        hasher.update(token.issuer);
        hasher.update((token.resource.0.len() as u64).to_le_bytes());
        hasher.update(token.resource.0.as_bytes());
        hasher.update([token.action as u8]);
        hasher.update(token.constraints.epoch.to_le_bytes());
        hasher.update([token.constraints.delegatable as u8]);
        match token.constraints.max_classification {
            None => hasher.update([0u8]),
            Some(value) => {
                hasher.update([1u8]);
                hasher.update([value]);
            }
        }
        match token.constraints.max_uses {
            None => hasher.update([0u8]),
            Some(value) => {
                hasher.update([1u8]);
                hasher.update(value.to_le_bytes());
            }
        }
        hasher.update(token.issued_at.unix_secs.to_le_bytes());
        hasher.update(token.issued_at.monotonic_seq.to_le_bytes());
        match &token.expiry {
            None => hasher.update([0u8]),
            Some(expiry) => {
                hasher.update([1u8]);
                hasher.update(expiry.unix_secs.to_le_bytes());
                hasher.update(expiry.monotonic_seq.to_le_bytes());
            }
        }
        hasher.finalize().to_vec()
    }

    fn create_test_token() -> CapabilityToken {
        let signing_key = SigningKey::generate(&mut rand10::rng());
        let verifying_key = signing_key.verifying_key();

        let mut token = CapabilityToken::new(
            "test-capsule".to_string(),
            verifying_key.to_bytes(),
            ResourceId::new("localhost://Users/self/Documents/test/file.txt"),
            Action::Read,
            TokenConstraints::default(),
            SecureTimestamp::now(),
            None,
        );

        token.sign(&signing_key);
        token
    }

    #[test]
    fn test_token_creation() {
        let token = create_test_token();
        assert_eq!(token.version, 1);
        assert_eq!(token.principal_did, None);
        assert_eq!(token.capsule, "test-capsule");
        assert_eq!(token.action, Action::Read);
    }

    #[test]
    fn an_unbound_token_uses_the_version_one_wire_and_a_bound_token_uses_version_two() {
        let signing_key = SigningKey::generate(&mut rand10::rng());
        let verifying_key = signing_key.verifying_key();
        let capsule = "test-capsule".to_string();
        let mut unbound = CapabilityToken::new(
            capsule.clone(),
            verifying_key.to_bytes(),
            ResourceId::new("localhost://Users/self/Documents/test/file.txt"),
            Action::Read,
            TokenConstraints::default(),
            SecureTimestamp::now(),
            None,
        );
        unbound.id = TokenId::from_bytes([9u8; 16]);
        unbound.sign(&signing_key);
        let unbound_bytes = unbound.to_bytes().unwrap();
        let issuer_at = 1 + 16 + 8 + capsule.len();
        assert_eq!(unbound_bytes[0], 1);
        assert_eq!(
            &unbound_bytes[issuer_at..issuer_at + 32],
            unbound.issuer.as_slice(),
            "version 1 has no principal field before the issuer"
        );
        let stored = StoredVersionOneToken {
            version: unbound.version,
            id: unbound.id,
            capsule: unbound.capsule.clone(),
            issuer: unbound.issuer,
            resource: unbound.resource.clone(),
            action: unbound.action,
            constraints: unbound.constraints.clone(),
            issued_at: unbound.issued_at,
            expiry: unbound.expiry,
            signature: unbound.signature,
        };
        let stored_bytes = bincode::serialize(&stored).unwrap();
        assert_eq!(unbound_bytes, stored_bytes);
        assert_eq!(
            unbound.signable_bytes(),
            version_one_signature_input(&unbound)
        );
        let decoded = CapabilityToken::from_base64(&unbound.to_base64().unwrap()).unwrap();
        assert_eq!(decoded.version, 1);
        assert_eq!(decoded.principal_did, None);
        assert!(decoded.verify_signature(&verifying_key));
        let from_stored = CapabilityToken::from_bytes(&stored_bytes).unwrap();
        assert!(from_stored.verify_signature(&verifying_key));
        assert!(CapabilityToken::from_bytes(&[]).is_err());
        assert!(CapabilityToken::from_bytes(&[9]).is_err());

        let person = "did:key:z6MkBoundWire";
        let mut bound = CapabilityToken::new_for_principal(CapabilityTokenParts {
            capsule,
            principal_did: Some(person.to_string()),
            issuer: verifying_key.to_bytes(),
            resource: ResourceId::new("localhost://Users/self/Documents/test/file.txt"),
            action: Action::Read,
            constraints: TokenConstraints::default(),
            issued_at: unbound.issued_at,
            expiry: None,
        });
        bound.id = TokenId::from_bytes([8u8; 16]);
        bound.sign(&signing_key);
        let bound_bytes = bound.to_bytes().unwrap();
        assert_eq!(bound_bytes[0], 2);
        assert_eq!(bound_bytes[issuer_at], 1, "version 2 writes the principal");
        let principal_len = (person.len() as u64).to_le_bytes();
        assert_eq!(
            &bound_bytes[issuer_at + 1..issuer_at + 1 + principal_len.len()],
            &principal_len
        );
        assert_eq!(
            &bound_bytes[issuer_at + 1 + principal_len.len()
                ..issuer_at + 1 + principal_len.len() + person.len()],
            person.as_bytes()
        );
        let restored = CapabilityToken::from_base64(&bound.to_base64().unwrap()).unwrap();
        assert_eq!(restored.principal_did.as_deref(), Some(person));
        assert_eq!(restored.version, 2);
        assert!(restored.verify_signature(&verifying_key));
        assert_ne!(
            bound.signable_bytes(),
            version_one_signature_input(&bound),
            "a bound token's signature covers principal_did"
        );

        let mut version_two_none = unbound.clone();
        version_two_none.version = CapabilityToken::CURRENT_VERSION;
        let mut empty = version_two_none.clone();
        empty.principal_did = Some(String::new());
        let mut letter_a = version_two_none.clone();
        letter_a.principal_did = Some("a".to_string());
        let mut letter_b = version_two_none.clone();
        letter_b.principal_did = Some("b".to_string());
        assert_ne!(
            version_one_signature_input(&unbound),
            version_two_none.signable_bytes()
        );
        assert_ne!(version_two_none.signable_bytes(), empty.signable_bytes());
        assert_ne!(empty.signable_bytes(), letter_a.signable_bytes());
        assert_ne!(letter_a.signable_bytes(), letter_b.signable_bytes());
    }

    #[test]
    fn test_token_signature() {
        let signing_key = SigningKey::generate(&mut rand10::rng());
        let verifying_key = signing_key.verifying_key();

        let mut token = CapabilityToken::new(
            "test-capsule".to_string(),
            verifying_key.to_bytes(),
            ResourceId::new("localhost://Users/self/Documents/test/file.txt"),
            Action::Read,
            TokenConstraints::default(),
            SecureTimestamp::now(),
            None,
        );

        token.sign(&signing_key);
        assert!(token.verify_signature(&verifying_key));

        // Tamper with token
        token.capsule = "evil-capsule".to_string();
        assert!(!token.verify_signature(&verifying_key));
    }

    #[test]
    fn test_token_serialization() {
        let token = create_test_token();

        let bytes = token.to_bytes().unwrap();
        let restored = CapabilityToken::from_bytes(&bytes).unwrap();

        assert_eq!(token.id.0, restored.id.0);
        assert_eq!(token.capsule, restored.capsule);
        assert_eq!(token.action, restored.action);
    }

    #[test]
    fn test_token_base64() {
        let token = create_test_token();

        let b64 = token.to_base64().unwrap();
        let restored = CapabilityToken::from_base64(&b64).unwrap();

        assert_eq!(token.id.0, restored.id.0);
    }

    #[test]
    fn test_resource_matching() {
        let pattern = ResourceId::new("localhost://Users/self/Documents/photos/*");
        let resource1 = ResourceId::new("localhost://Users/self/Documents/photos/vacation.jpg");
        let resource2 = ResourceId::new("localhost://Users/self/Documents/documents/report.pdf");

        assert!(resource1.matches(&pattern));
        assert!(!resource2.matches(&pattern));

        let exact = ResourceId::new("localhost://Users/self/Documents/exact/file.txt");
        let exact_match = ResourceId::new("localhost://Users/self/Documents/exact/file.txt");
        let exact_no_match = ResourceId::new("localhost://Users/self/Documents/exact/other.txt");

        assert!(exact_match.matches(&exact));
        assert!(!exact_no_match.matches(&exact));
    }

    #[test]
    fn test_resource_wildcard_rejects_path_traversal() {
        let pattern = ResourceId::new("localhost://Users/self/Documents/photos/*");

        // Direct traversal
        let traversal = ResourceId::new("localhost://Users/self/Documents/photos/../../etc/passwd");
        assert!(!traversal.matches(&pattern));

        // Traversal in deeper path
        let deep_traversal =
            ResourceId::new("localhost://Users/self/Documents/photos/sub/../../../etc/shadow");
        assert!(!deep_traversal.matches(&pattern));

        // Single dot is fine (current directory)
        let single_dot = ResourceId::new("localhost://Users/self/Documents/photos/./file.jpg");
        assert!(single_dot.matches(&pattern));

        // Legitimate nested paths still work
        let nested =
            ResourceId::new("localhost://Users/self/Documents/photos/2024/vacation/img.jpg");
        assert!(nested.matches(&pattern));
    }

    #[test]
    fn test_resource_wildcard_normalizes_double_slashes() {
        let pattern = ResourceId::new("localhost://Users/self/Documents/photos/*");

        // Double slash in resource should be collapsed before matching
        let double_slash = ResourceId::new("localhost://Users/self/Documents/photos//evil.jpg");
        assert!(double_slash.matches(&pattern));

        // Extra slashes in prefix path are normalized — both sides resolve to same path
        let extra_slash = ResourceId::new("localhost://Users/self/Documents//photos/file.jpg");
        assert!(extra_slash.matches(&pattern)); // normalizes to storage/photos/file.jpg

        // Multiple slashes all collapse
        let multi = ResourceId::new("localhost://Users/self/Documents/photos///deep///file.jpg");
        assert!(multi.matches(&pattern));

        // Traversal with double slashes still rejected
        let traversal =
            ResourceId::new("localhost://Users/self/Documents/photos//../../etc/passwd");
        assert!(!traversal.matches(&pattern));
    }

    #[test]
    fn test_resource_exact_match_normalizes() {
        let exact = ResourceId::new("localhost://Users/self/Documents/file.txt");

        // Same path with extra slashes normalizes to match
        let with_slashes = ResourceId::new("localhost://Users/self/Documents//file.txt");
        assert!(with_slashes.matches(&exact));

        // Dot segments normalize away
        let with_dot = ResourceId::new("localhost://Users/self/Documents/./file.txt");
        assert!(with_dot.matches(&exact));
    }

    // --- elastos:// capability tests ---

    #[test]
    fn test_elastos_sub_wildcard_matches_sub_paths() {
        let elastos_peer_wildcard = ResourceId::new("elastos://peer/*");
        let elastos_req = ResourceId::new("elastos://peer/alice/shared");

        assert!(elastos_req.matches(&elastos_peer_wildcard));
    }

    #[test]
    fn test_elastos_wildcard_covers_all_sub_providers() {
        // elastos://* covers all sub-provider paths
        let elastos_wildcard = ResourceId::new("elastos://*");
        let peer_req = ResourceId::new("elastos://peer/alice");
        let did_req = ResourceId::new("elastos://did/my-id");
        let cid_req = ResourceId::new("elastos://QmHash123");

        assert!(peer_req.matches(&elastos_wildcard));
        assert!(did_req.matches(&elastos_wildcard));
        assert!(cid_req.matches(&elastos_wildcard));
    }

    #[test]
    fn test_token_id() {
        let id1 = TokenId::new();
        let id2 = TokenId::new();
        assert_ne!(id1, id2);

        let display = format!("{}", id1);
        assert_eq!(display.len(), 32); // hex encoding of 16 bytes
    }

    // === H4a: Hash collision specification tests ===

    #[test]
    fn test_no_hash_collision_on_variable_length_fields() {
        // capsule="abc", resource="def" vs capsule="ab", resource="cdef"
        // These must produce different hashes (length-prefix prevents collision).
        let signing_key = SigningKey::generate(&mut rand10::rng());
        let vk = signing_key.verifying_key();

        let t1 = CapabilityToken::new(
            "abc".to_string(),
            vk.to_bytes(),
            ResourceId::new("def"),
            Action::Read,
            TokenConstraints::default(),
            SecureTimestamp::now(),
            None,
        );

        let t2 = CapabilityToken::new(
            "ab".to_string(),
            vk.to_bytes(),
            ResourceId::new("cdef"),
            Action::Read,
            TokenConstraints::default(),
            SecureTimestamp::now(),
            None,
        );

        assert_ne!(
            t1.signable_bytes(),
            t2.signable_bytes(),
            "Variable-length field boundary shift must produce different hashes"
        );
    }

    #[test]
    fn test_no_hash_collision_on_option_none_vs_some_zero() {
        // max_classification: None vs Some(0) — semantically different
        let signing_key = SigningKey::generate(&mut rand10::rng());
        let vk = signing_key.verifying_key();
        let now = SecureTimestamp::now();

        let t1 = CapabilityToken::new(
            "capsule".to_string(),
            vk.to_bytes(),
            ResourceId::new("resource"),
            Action::Read,
            TokenConstraints::new(0, false, None, None),
            now,
            None,
        );

        let t2 = CapabilityToken::new(
            "capsule".to_string(),
            vk.to_bytes(),
            ResourceId::new("resource"),
            Action::Read,
            TokenConstraints::new(0, false, Some(0), None),
            now,
            None,
        );

        assert_ne!(
            t1.signable_bytes(),
            t2.signable_bytes(),
            "None and Some(0) must produce different hashes"
        );
    }

    #[test]
    fn test_no_hash_collision_on_max_uses_none_vs_some_zero() {
        let signing_key = SigningKey::generate(&mut rand10::rng());
        let vk = signing_key.verifying_key();
        let now = SecureTimestamp::now();

        let t1 = CapabilityToken::new(
            "capsule".to_string(),
            vk.to_bytes(),
            ResourceId::new("resource"),
            Action::Read,
            TokenConstraints::new(0, false, None, None),
            now,
            None,
        );

        let t2 = CapabilityToken::new(
            "capsule".to_string(),
            vk.to_bytes(),
            ResourceId::new("resource"),
            Action::Read,
            TokenConstraints::new(0, false, None, Some(0)),
            now,
            None,
        );

        assert_ne!(
            t1.signable_bytes(),
            t2.signable_bytes(),
            "max_uses None and Some(0) must produce different hashes"
        );
    }

    #[test]
    fn test_tampered_token_fails_signature() {
        let signing_key = SigningKey::generate(&mut rand10::rng());
        let verifying_key = signing_key.verifying_key();

        let mut token = CapabilityToken::new(
            "legit-capsule".to_string(),
            verifying_key.to_bytes(),
            ResourceId::new("localhost://Users/self/Documents/secret/*"),
            Action::Read,
            TokenConstraints::default(),
            SecureTimestamp::now(),
            None,
        );

        token.sign(&signing_key);
        assert!(token.verify_signature(&verifying_key));

        // Tamper: change action
        token.action = Action::Admin;
        assert!(
            !token.verify_signature(&verifying_key),
            "Tampered action must fail signature"
        );

        // Tamper: change resource
        token.action = Action::Read; // restore
        token.resource = ResourceId::new("localhost://Users/self/Documents/*");
        assert!(
            !token.verify_signature(&verifying_key),
            "Tampered resource must fail signature"
        );
    }

    /// A manifest's `asks` use the Runtime's action words. The manifest crate
    /// cannot name `Action` (this crate depends on it, not the other way), so
    /// it spells the seven words itself; this test fails if the lists differ.
    /// The `match` has no wildcard arm: a new `Action` stops it compiling.
    #[test]
    fn manifest_ask_actions_are_exactly_the_runtime_actions() {
        use elastos_common::AskAction;
        let ask_word = |action: Action| match action {
            Action::Read => AskAction::Read,
            Action::Write => AskAction::Write,
            Action::Execute => AskAction::Execute,
            Action::Message => AskAction::Message,
            Action::Delete => AskAction::Delete,
            Action::Admin => AskAction::Admin,
            Action::Buy => AskAction::Buy,
        };
        let runtime_actions = [
            Action::Read,
            Action::Write,
            Action::Execute,
            Action::Message,
            Action::Delete,
            Action::Admin,
            Action::Buy,
        ];
        assert_eq!(runtime_actions.len(), AskAction::ALL.len());
        for (action, expected) in runtime_actions.into_iter().zip(AskAction::ALL) {
            assert_eq!(ask_word(action), expected);
            let on_the_wire = serde_json::to_string(&action).unwrap();
            assert_eq!(on_the_wire, format!("\"{}\"", expected.as_str()));
            assert_eq!(on_the_wire, serde_json::to_string(&expected).unwrap());
            let parsed: AskAction = serde_json::from_str(&on_the_wire).unwrap();
            assert_eq!(parsed, expected);
        }
    }
}
