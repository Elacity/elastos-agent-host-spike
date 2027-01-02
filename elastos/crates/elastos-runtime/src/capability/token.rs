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

    /// Token matching and request policy skip the same empty and current-directory
    /// segments. Keep parent segments visible so callers can refuse them.
    pub fn path_segments(path: &str) -> impl Iterator<Item = &str> {
        path.split('/').filter(|seg| !seg.is_empty() && *seg != ".")
    }

    fn normalize(s: &str) -> String {
        // Find the path portion (after "://host" or "://")
        let normalized = if let Some(scheme_end) = s.find("://") {
            let (scheme, rest) = s.split_at(scheme_end + 3);
            let normalized: Vec<&str> = Self::path_segments(rest).collect();
            format!("{}{}", scheme, normalized.join("/"))
        } else {
            s.to_string()
        };
        elastos_common::localhost::canonicalize_resource_uri(&normalized).into_owned()
    }

    /// Check if this resource ID matches a pattern
    /// Supports wildcards: localhost://Users/self/Documents/photos/* matches localhost://Users/self/Documents/photos/vacation.jpg
    /// Wildcards reject parent segments in the matched suffix.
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
            // The file grant covers Home roots, the root listing, and its own
            // literal pattern during delegation. Services need explicit grants.
            (pattern_norm != "localhost://*"
                || matches!(self.as_str(), "localhost://" | "localhost://*")
                || elastos_common::localhost::parse_localhost_uri(&resource_norm).is_some())
                && !suffix.split('/').any(|seg| seg == "..")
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
/// Version 2 appends the principal after the original bincode fields. On Undo,
/// an older Runtime can still read the ID for revocation and refuses version 2.
///
/// Fields are `pub(crate)` — only the runtime can construct and mutate tokens.
/// External consumers use the read-only accessor methods.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilityToken {
    // === VERSIONING (future-proofing) ===
    /// Only version 2 grants access. Version 1 is readable for cleanup.
    pub(crate) version: u8,

    // === CORE IDENTITY ===
    /// Unique token identifier
    pub(crate) id: TokenId,

    /// Who can use this token (capsule ID)
    pub(crate) capsule: String,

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
    /// Ed25519 signature over the signed fields, including the principal.
    #[serde(with = "signature_serde")]
    pub(crate) signature: [u8; 64],

    /// Bincode needs the Option tag even for an unbound version 2 grant.
    #[serde(default)]
    pub(crate) principal_did: Option<String>,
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

/// Read stored grants for revocation without upgrading their authority.
#[derive(Deserialize)]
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
        Self {
            version: Self::CURRENT_VERSION,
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
    pub fn signature(&self) -> &[u8; 64] {
        &self.signature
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
        if self.version != 1 {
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
        if self.version == 1 && self.principal_did.is_some() {
            return false;
        }
        let message = self.signable_bytes();
        let signature = Signature::from_bytes(&self.signature);
        public_key.verify(&message, &signature).is_ok()
    }

    /// Write only current grants. A decoded legacy grant keeps its version.
    pub fn to_bytes(&self) -> Result<Vec<u8>, String> {
        if self.version != Self::CURRENT_VERSION {
            return Err(format!(
                "token serialization failed: expected version {}, got {}",
                Self::CURRENT_VERSION,
                self.version
            ));
        }
        bincode::serialize(self).map_err(|e| format!("token serialization failed: {e}"))
    }

    /// Decode the original layout so cleanup can revoke the stored ID and
    /// validation can report InvalidVersion before checking the signature.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        match bytes.first() {
            Some(1) => {
                bincode::deserialize::<VersionOneToken>(bytes).map(VersionOneToken::into_token)
            }
            Some(&Self::CURRENT_VERSION) => bincode::deserialize(bytes),
            Some(other) => {
                return Err(format!(
                    "failed to deserialize token: unsupported version {other}"
                ))
            }
            None => return Err("failed to deserialize token: empty".to_string()),
        }
        .map_err(|e| format!("failed to deserialize token: {e}"))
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
        assert_eq!(token.version, CapabilityToken::CURRENT_VERSION);
        assert_eq!(token.principal_did, None);
        assert_eq!(token.capsule, "test-capsule");
        assert_eq!(token.action, Action::Read);
    }

    #[test]
    fn version_two_preserves_the_legacy_cleanup_prefix() {
        let mut token = create_test_token();
        let key = SigningKey::generate(&mut rand10::rng());
        token.issuer = key.verifying_key().to_bytes();
        token.sign(&key);
        let bytes = token.to_bytes().unwrap();
        assert_eq!(bytes[0], 2);
        let prefix: StoredVersionOneToken = bincode::deserialize(&bytes).unwrap();
        assert_eq!(prefix.id, token.id);
        assert_eq!(prefix.version, 2);
        let old_len = bincode::serialize(&prefix).unwrap().len();
        assert_eq!(&bytes[old_len..], &[0]);
        assert!(CapabilityToken::from_bytes(&bytes[..old_len]).is_err());
        let restored = CapabilityToken::from_base64(&token.to_base64().unwrap()).unwrap();
        assert_eq!(restored.principal_did(), None);
        assert!(restored.verify_signature(&key.verifying_key()));
        assert_ne!(token.signable_bytes(), version_one_signature_input(&token));

        let person = "did:key:z6MkBoundWire";
        token.principal_did = Some(person.into());
        token.sign(&key);
        let bound = token.to_bytes().unwrap();
        let prefix: StoredVersionOneToken = bincode::deserialize(&bound).unwrap();
        assert_eq!((prefix.version, prefix.id), (2, token.id));
        assert_eq!(bound[old_len], 1);
        assert_eq!(
            &bound[old_len + 1..old_len + 9],
            &(person.len() as u64).to_le_bytes()
        );
        assert_eq!(&bound[old_len + 9..], person.as_bytes());
        assert_ne!(token.signable_bytes(), version_one_signature_input(&token));

        let mut empty = restored.clone();
        empty.principal_did = Some(String::new());
        assert_ne!(restored.signable_bytes(), empty.signable_bytes());
        assert_ne!(empty.signable_bytes(), token.signable_bytes());
        assert_eq!(
            CapabilityToken::from_bytes(&[]).unwrap_err(),
            "failed to deserialize token: empty"
        );
        assert_eq!(
            CapabilityToken::from_bytes(&[9]).unwrap_err(),
            "failed to deserialize token: unsupported version 9"
        );
        token.version = 1;
        token.principal_did = None;
        assert_eq!(token.signable_bytes(), version_one_signature_input(&token));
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
        // elastos://* covers network/content elastos:// paths, not localhost:// local services
        let elastos_wildcard = ResourceId::new("elastos://*");
        let peer_req = ResourceId::new("elastos://peer/alice");
        let chain_req = ResourceId::new("elastos://chain/esc-mainnet/balance");
        let did_req = ResourceId::new("elastos://did/my-id");
        let cid_req = ResourceId::new("elastos://QmHash123");

        assert!(peer_req.matches(&elastos_wildcard));
        assert!(chain_req.matches(&elastos_wildcard));
        assert!(cid_req.matches(&elastos_wildcard));
        assert!(!did_req.matches(&elastos_wildcard));
        assert!(did_req.matches(&ResourceId::new("localhost://did/*")));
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

    #[test]
    fn ns1_file_grant_matches_root_listing_and_itself() {
        let files = ResourceId::new("localhost://*");
        let root = ResourceId::new("localhost://");
        assert!(root.matches(&files));
        assert!(files.matches(&files));
        assert!(!root.matches(&ResourceId::new("localhost://Public/*")));
        for bad in [
            "localhost:///",
            "localhost://.",
            "localhost://./*",
            "localhost://*/file",
            "localhost://*?x",
            "localhost://*#x",
            "localhost://../*",
            "localhost://./wallet/status",
            "localhost:///did/get_did",
        ] {
            assert!(!ResourceId::new(bad).matches(&files), "{bad}");
        }
    }

    #[test]
    fn ns1_scheme_wildcards_do_not_authorize_services() {
        let files = ResourceId::new("localhost://*");
        let remote = ResourceId::new("elastos://*");
        for name in [
            "did",
            "wallet",
            "demo-service",
            "documents",
            "did?x",
            "did#x",
        ] {
            for scheme in ["localhost", "elastos"] {
                let service = ResourceId::new(format!("{scheme}://{name}/op"));
                assert!(!service.matches(&files), "{service}");
                assert!(!service.matches(&remote), "{service}");
            }
        }
        for root in elastos_common::localhost::ALL_ROOTS {
            let file = ResourceId::new(format!("localhost://{root}/A B:🦀/file"));
            assert!(file.matches(&files), "{file}");
            assert!(!file.matches(&remote), "{file}");
        }
        for bad in ["DID", "dId", "myApp", "chain", "[::1]", "..", "users"] {
            assert!(!ResourceId::new(format!("localhost://{bad}/op")).matches(&files));
        }
        assert!(!ResourceId::new("localhost://Public/../did/op").matches(&files));
        let peer = ResourceId::new("elastos://peer/alice");
        assert!(peer.matches(&remote));
        assert!(!peer.matches(&files));
    }

    #[test]
    fn ns1_local_services_canonicalize_in_resource_id_matching() {
        for svc in [
            "did",
            "wallet",
            "model",
            "object",
            "inspect",
            "launch",
            "block-graph",
            "tunnel",
            "demo-service",
        ] {
            let lw = ResourceId::new(format!("localhost://{svc}/*"));
            let ew = ResourceId::new(format!("elastos://{svc}/*"));
            let lr = ResourceId::new(format!("localhost://{svc}/op"));
            let er = ResourceId::new(format!("elastos://{svc}/op"));
            assert!(
                lr.matches(&lw) && er.matches(&lw) && lr.matches(&ew),
                "{svc}"
            );
            assert!(
                ResourceId::new(format!("elastos:///{svc}/./op")).matches(&lw),
                "{svc}"
            );
            assert!(lr.matches(&er) && er.matches(&lr), "{svc}");
            let trav = ResourceId::new(format!("elastos://{svc}/../other/op"));
            assert!(!trav.matches(&lw) && !trav.matches(&ew), "{svc}");
        }
        for net in ["chain", "peer", "content", "availability", "carrier"] {
            let ew = ResourceId::new(format!("elastos://{net}/*"));
            let lw = ResourceId::new(format!("localhost://{net}/*"));
            assert!(
                ResourceId::new(format!("elastos://{net}/op")).matches(&ew),
                "{net}"
            );
            assert!(
                !ResourceId::new(format!("elastos://{net}/op")).matches(&lw),
                "{net}"
            );
            assert!(
                !ResourceId::new(format!("localhost://{net}/op")).matches(&ew),
                "{net}"
            );
        }
        for bad in [
            "elastos://DID/get_did",
            "ELASTOS://did/get_did",
            "elastos://did?x",
            "elastos://did#x",
            "elastos://../did/get_did",
            "elastos://Users/self/note.md",
            "elastos://users/self/note.md",
            "elastos://bafkreiexeojjebb246sivqmgnpofipuzhepe3t5c656s34piqcdkr5doxa",
        ] {
            assert!(
                !ResourceId::new(bad).matches(&ResourceId::new("localhost://did/*")),
                "{bad}"
            );
        }
        assert!(!ResourceId::new("elastos://Users/self/note.md")
            .matches(&ResourceId::new("localhost://Users/*")));
        assert!(!ResourceId::new("elastos://did/get_did").matches(&ResourceId::new("elastos://*")));
    }
}
