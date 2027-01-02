//! Capability manager - grant, validate, and revoke tokens
//!
//! This is the core of the capability system. Every resource access
//! must go through token validation here.

use ed25519_dalek::{SigningKey, VerifyingKey};
use std::path::Path;
use std::sync::Arc;
use std::{fs, io};

use super::store::{directory, next_epoch, stage, CapabilityStore, TryUseFailure};
use super::token::{
    Action, CapabilityToken, CapabilityTokenParts, ResourceId, TokenConstraints, TokenId,
};
use crate::primitives::audit::AuditLog;
use crate::primitives::metrics::MetricsManager;
use crate::primitives::time::SecureTimestamp;

/// Validation error types
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidationError {
    InvalidSignature,
    UntrustedIssuer,
    WrongCapsule {
        expected: String,
        got: String,
    },
    WrongPrincipalDid {
        expected: Option<String>,
        got: Option<String>,
    },
    WrongAction {
        expected: Action,
        got: Action,
    },
    WrongResource {
        expected: String,
        got: String,
    },
    TokenRevoked,
    TokenExpired,
    FutureDatedToken,
    UseLimitExceeded {
        current: u32,
        max: u32,
    },
    ClassificationUnavailable {
        token: u8,
    },
    ClassificationExceeded {
        token: u8,
        resource: u8,
    },
    InvalidVersion {
        expected: u8,
        got: u8,
    },
    DelegationNotAllowed,
    DelegationScopeWidened,
    PersistenceFailed(String),
    NotSigned(String),
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidSignature => write!(f, "invalid token signature"),
            Self::UntrustedIssuer => write!(f, "token issuer not trusted"),
            Self::WrongCapsule { expected, got } => {
                write!(f, "wrong capsule: expected {}, got {}", expected, got)
            }
            Self::WrongPrincipalDid { expected, got } => {
                write!(
                    f,
                    "wrong principal: expected {}, got {}",
                    expected.as_deref().unwrap_or("none"),
                    got.as_deref().unwrap_or("none"),
                )
            }
            Self::WrongAction { expected, got } => {
                write!(f, "wrong action: expected {}, got {}", expected, got)
            }
            Self::WrongResource { expected, got } => {
                write!(f, "wrong resource: expected {}, got {}", expected, got)
            }
            Self::TokenRevoked => write!(f, "token has been revoked"),
            Self::TokenExpired => write!(f, "token has expired"),
            Self::FutureDatedToken => write!(f, "token issued_at is in the future"),
            Self::UseLimitExceeded { current, max } => {
                write!(f, "use limit exceeded: {} >= {}", current, max)
            }
            Self::ClassificationUnavailable { token } => {
                write!(
                    f,
                    "resource classification required for token capped at {}",
                    token
                )
            }
            Self::ClassificationExceeded { token, resource } => {
                write!(
                    f,
                    "classification exceeded: token allows {}, resource requires {}",
                    token, resource
                )
            }
            Self::InvalidVersion { expected, got } => {
                write!(
                    f,
                    "invalid token version: expected {}, got {}",
                    expected, got
                )
            }
            Self::DelegationNotAllowed => write!(f, "token is not delegatable"),
            Self::DelegationScopeWidened => {
                write!(f, "delegated token cannot widen scope of parent")
            }
            Self::PersistenceFailed(msg) => write!(f, "capability state persistence failed: {msg}"),
            Self::NotSigned(msg) => write!(f, "nobody could sign the capability: {msg}"),
        }
    }
}

impl std::error::Error for ValidationError {}

/// Principal a recurring check expects, and whether a success is audited.
///
/// One value, so the check stays within the argument limit.
pub struct RecurringPrincipal<'a> {
    pub expected_principal_did: Option<&'a str>,
    pub audit_success: bool,
}

/// Signs the permissions of a Home whose key another process keeps.
pub trait TokenSigner: Send + Sync {
    /// The signature of exactly this token. An error: nobody can sign now.
    fn sign_token(&self, token: &CapabilityToken) -> io::Result<[u8; 64]>;
    /// The public half of the key that it signs with now.
    fn public_key(&self) -> io::Result<[u8; 32]>;
}

/// The key that signs the tokens, or who has it.
enum Key {
    Here(Box<SigningKey>),
    Kept(Arc<dyn TokenSigner>),
}

/// Capability manager - the authority for all capability operations
pub struct CapabilityManager {
    /// Runtime's signing key
    signing_key: Key,

    /// Runtime's verifying key (derived from signing key)
    verifying_key: VerifyingKey,

    /// Token storage (epoch, use counts, revocations)
    store: Arc<CapabilityStore>,

    /// Audit log
    audit_log: Arc<AuditLog>,

    /// Metrics manager
    metrics: Arc<MetricsManager>,
}

impl CapabilityManager {
    /// Create a new capability manager with a fresh signing key
    pub fn new(
        store: Arc<CapabilityStore>,
        audit_log: Arc<AuditLog>,
        metrics: Arc<MetricsManager>,
    ) -> Self {
        let signing_key = SigningKey::generate(&mut rand10::rng());
        Self::with_key(signing_key, store, audit_log, metrics)
    }

    /// Load the signing key from disk, or generate and save a new one.
    ///
    /// Capability tokens must survive a restart, so there is no key that is
    /// only in memory: a key that cannot be read or saved is an error.
    /// The key is stored as 32 raw bytes at `{data_dir}/signing_key`.
    pub fn load_or_generate(
        data_dir: &Path,
        store: Arc<CapabilityStore>,
        audit_log: Arc<AuditLog>,
        metrics: Arc<MetricsManager>,
    ) -> io::Result<Self> {
        let (signing_key, made) = Self::load_or_make_key(data_dir)?;
        if made {
            Self::note_new_key(&audit_log);
        }
        Ok(Self::with_key(signing_key, store, audit_log, metrics))
    }

    /// The saved key of this Home, or a new one that is saved now. True: it is new.
    pub fn load_or_make_key(data_dir: &Path) -> io::Result<(SigningKey, bool)> {
        elastos_identity::may_open_keys(data_dir).map_err(io::Error::other)?;
        let key_path = data_dir.join("signing_key");
        match key_path.symlink_metadata() {
            Ok(meta) if meta.is_file() => Self::read_signing_key_file(&key_path)
                .map(|key| (key, false))
                .map_err(|e| key_refusal(&key_path, "could not be read", e)),
            Ok(_) => {
                let e = io::Error::new(io::ErrorKind::InvalidInput, "not a regular file");
                Err(key_refusal(&key_path, "could not be read", e))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                Self::generate_and_persist_key(&key_path)
                    .map_err(|e| key_refusal(&key_path, "could not be saved", e))
            }
            Err(e) => Err(key_refusal(&key_path, "could not be read", e)),
        }
    }

    /// The record of a Home whose key was just made.
    pub fn note_new_key(audit_log: &AuditLog) {
        audit_log.security_warning(
            "signing_key_generated",
            "New capability signing key generated. All previously issued tokens are invalid.",
        );
    }

    /// For a Home whose key another process keeps. This one never has it.
    pub fn with_signer(
        verifying_key: VerifyingKey,
        signer: Arc<dyn TokenSigner>,
        store: Arc<CapabilityStore>,
        audit_log: Arc<AuditLog>,
        metrics: Arc<MetricsManager>,
    ) -> Self {
        Self {
            signing_key: Key::Kept(signer),
            verifying_key,
            store,
            audit_log,
            metrics,
        }
    }

    fn read_signing_key_file(key_path: &Path) -> std::io::Result<SigningKey> {
        use std::io::Read as _;

        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = options.open(key_path)?;
        let regular = file.metadata()?.is_file();
        let mut bytes = Vec::new();
        file.take(33).read_to_end(&mut bytes)?;
        if !regular || bytes.len() != 32 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "the file does not hold a 32-byte key",
            ));
        }
        let mut key_bytes = [0u8; 32];
        key_bytes.copy_from_slice(&bytes);
        Ok(SigningKey::from_bytes(&key_bytes))
    }

    /// Generate a new signing key and save it. The file appears complete or
    /// not at all, and a key that another process saved first is kept.
    fn generate_and_persist_key(key_path: &Path) -> io::Result<(SigningKey, bool)> {
        let data_dir = key_path.parent().expect("joined file path");
        fs::create_dir_all(data_dir)?;
        let signing_key = SigningKey::generate(&mut rand10::rng());
        if let Err(e) = stage(data_dir, signing_key.as_bytes())?.persist_noclobber(key_path) {
            if e.error.kind() == io::ErrorKind::AlreadyExists {
                return Self::read_signing_key_file(key_path).map(|key| (key, false));
            }
            return Err(e.error);
        }
        #[cfg(unix)]
        fs::File::open(data_dir)?.sync_all()?;
        Ok((signing_key, true))
    }

    /// Create a capability manager with an existing signing key
    pub fn with_key(
        signing_key: SigningKey,
        store: Arc<CapabilityStore>,
        audit_log: Arc<AuditLog>,
        metrics: Arc<MetricsManager>,
    ) -> Self {
        let verifying_key = signing_key.verifying_key();

        Self {
            signing_key: Key::Here(Box::new(signing_key)),
            verifying_key,
            store,
            audit_log,
            metrics,
        }
    }

    #[cfg(test)]
    fn key_for_test(&self) -> &SigningKey {
        match &self.signing_key {
            Key::Here(key) => key,
            Key::Kept(_) => panic!("another process has the key"),
        }
    }

    /// Get the runtime's public key
    pub fn public_key(&self) -> &VerifyingKey {
        &self.verifying_key
    }

    /// Get the runtime's public key bytes
    pub fn public_key_bytes(&self) -> [u8; 32] {
        self.verifying_key.to_bytes()
    }

    /// [`Self::issue`] where a test has the key itself.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn grant(
        &self,
        capsule_id: &str,
        resource: ResourceId,
        action: Action,
        constraints: TokenConstraints,
        expiry: Option<SecureTimestamp>,
    ) -> CapabilityToken {
        self.issue(capsule_id, resource, action, constraints, expiry)
            .expect("the key of a test signs")
    }

    /// [`Self::issue_for_principal_did`] where a test has the key itself.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn grant_for_principal_did(
        &self,
        capsule_id: &str,
        principal_did: Option<String>,
        resource: ResourceId,
        action: Action,
        constraints: TokenConstraints,
        expiry: Option<SecureTimestamp>,
    ) -> CapabilityToken {
        self.issue_for_principal_did(
            capsule_id,
            principal_did,
            resource,
            action,
            constraints,
            expiry,
        )
        .expect("the key of a test signs")
    }

    /// Whether a permission can be signed now. To be asked before something that works
    /// once, like a yes with the passkey, is used up for one.
    pub fn can_issue(&self) -> io::Result<()> {
        match &self.signing_key {
            Key::Here(_) => Ok(()),
            Key::Kept(signer) if signer.public_key()? == self.public_key_bytes() => Ok(()),
            Key::Kept(_) => Err(key_changed()),
        }
    }

    /// Grant a new capability token. An error: nobody could sign it, so there is none.
    pub fn issue(
        &self,
        capsule_id: &str,
        resource: ResourceId,
        action: Action,
        constraints: TokenConstraints,
        expiry: Option<SecureTimestamp>,
    ) -> io::Result<CapabilityToken> {
        self.issue_for_principal_did(capsule_id, None, resource, action, constraints, expiry)
    }

    /// Grant a token bound to `principal_did`. `None` is unbound.
    pub fn issue_for_principal_did(
        &self,
        capsule_id: &str,
        principal_did: Option<String>,
        resource: ResourceId,
        action: Action,
        constraints: TokenConstraints,
        expiry: Option<SecureTimestamp>,
    ) -> io::Result<CapabilityToken> {
        let issued_at = SecureTimestamp::now();

        // Ensure token epoch is at least current epoch
        let mut constraints = constraints;
        if constraints.epoch < self.store.current_epoch() {
            constraints.epoch = self.store.current_epoch();
        }

        let mut token = CapabilityToken::new_for_principal(CapabilityTokenParts {
            capsule: capsule_id.to_string(),
            principal_did,
            issuer: self.public_key_bytes(),
            resource: resource.clone(),
            action,
            constraints,
            issued_at,
            expiry,
        });

        // Sign the token
        match &self.signing_key {
            Key::Here(key) => token.sign(key),
            Key::Kept(signer) => {
                token.signature = signer.sign_token(&token).inspect_err(|error| {
                    tracing::warn!(%error, "nobody could sign a permission");
                })?;
                if !token.verify_signature(&self.verifying_key) {
                    return Err(key_changed());
                }
            }
        }

        // Record metrics
        self.metrics.record_capability_request(capsule_id);

        // Audit log
        self.audit_log
            .capability_grant(&token.id, capsule_id, &resource, action, expiry);

        Ok(token)
    }

    /// Validate a token for use
    ///
    /// This performs every validation check, including the principal binding.
    /// ALWAYS emits an audit event.
    pub async fn validate(
        &self,
        token: &CapabilityToken,
        caller_capsule_id: &str,
        requested_action: Action,
        requested_resource: &ResourceId,
        resource_classification: Option<u8>,
    ) -> Result<(), ValidationError> {
        self.validate_for_principal(
            token,
            caller_capsule_id,
            None,
            requested_action,
            requested_resource,
            resource_classification,
        )
        .await
    }

    /// Validate for `expected_principal_did`. `None` accepts only an unbound token.
    pub async fn validate_for_principal(
        &self,
        token: &CapabilityToken,
        caller_capsule_id: &str,
        expected_principal_did: Option<&str>,
        requested_action: Action,
        requested_resource: &ResourceId,
        resource_classification: Option<u8>,
    ) -> Result<(), ValidationError> {
        self.validate_recurring_for_principal(
            token,
            caller_capsule_id,
            RecurringPrincipal {
                expected_principal_did,
                audit_success: true,
            },
            requested_action,
            requested_resource,
            resource_classification,
        )
        .await
    }

    /// Validate a token that a Runtime-owned worker presents on a fixed cadence.
    ///
    /// Runs the same checks as [`Self::validate`] against the live store on
    /// every call; nothing is remembered between calls. Failures are always
    /// audited. A success emits `CapabilityUse` only when `audit_success` is
    /// true, so the caller can coalesce repeated successes (for example one
    /// per token per hour) without hiding any refusal.
    pub async fn validate_recurring(
        &self,
        token: &CapabilityToken,
        caller_capsule_id: &str,
        requested_action: Action,
        requested_resource: &ResourceId,
        resource_classification: Option<u8>,
        audit_success: bool,
    ) -> Result<(), ValidationError> {
        self.validate_recurring_for_principal(
            token,
            caller_capsule_id,
            RecurringPrincipal {
                expected_principal_did: None,
                audit_success,
            },
            requested_action,
            requested_resource,
            resource_classification,
        )
        .await
    }

    /// Recurring validation for one principal, before any use is counted.
    pub async fn validate_recurring_for_principal(
        &self,
        token: &CapabilityToken,
        caller_capsule_id: &str,
        principal: RecurringPrincipal<'_>,
        requested_action: Action,
        requested_resource: &ResourceId,
        resource_classification: Option<u8>,
    ) -> Result<(), ValidationError> {
        // 1. Stored version 1 grants can be revoked but cannot authorize use.
        if token.version != CapabilityToken::CURRENT_VERSION {
            self.audit_validation_failure(token, caller_capsule_id, "invalid_version");
            return Err(ValidationError::InvalidVersion {
                expected: CapabilityToken::CURRENT_VERSION,
                got: token.version,
            });
        }

        // 2. Signature verification
        if !token.verify_signature(&self.verifying_key) {
            self.audit_validation_failure(token, caller_capsule_id, "invalid_signature");
            return Err(ValidationError::InvalidSignature);
        }

        // 3. Issuer verification (must be runtime's key)
        if token.issuer != self.public_key_bytes() {
            self.audit_validation_failure(token, caller_capsule_id, "untrusted_issuer");
            return Err(ValidationError::UntrustedIssuer);
        }

        // 4. Caller verification
        if token.capsule != caller_capsule_id {
            self.audit_validation_failure(token, caller_capsule_id, "wrong_capsule");
            return Err(ValidationError::WrongCapsule {
                expected: token.capsule.clone(),
                got: caller_capsule_id.to_string(),
            });
        }

        // Before any use is counted, so a wrong principal cannot spend a one-use grant.
        if token.principal_did.as_deref() != principal.expected_principal_did {
            self.audit_validation_failure(token, caller_capsule_id, "wrong_principal_did");
            return Err(ValidationError::WrongPrincipalDid {
                expected: principal.expected_principal_did.map(str::to_string),
                got: token.principal_did.clone(),
            });
        }

        // 5. Action verification
        if token.action != requested_action {
            self.audit_validation_failure(token, caller_capsule_id, "wrong_action");
            return Err(ValidationError::WrongAction {
                expected: token.action,
                got: requested_action,
            });
        }

        // 6. Resource verification (with pattern matching)
        if !requested_resource.matches(&token.resource) {
            self.audit_validation_failure(token, caller_capsule_id, "wrong_resource");
            return Err(ValidationError::WrongResource {
                expected: token.resource.to_string(),
                got: requested_resource.to_string(),
            });
        }

        // 7. Epoch verification (revocation check)
        if !self.store.is_epoch_valid(token.constraints.epoch) {
            self.audit_validation_failure(token, caller_capsule_id, "epoch_revoked");
            return Err(ValidationError::TokenRevoked);
        }

        // 8. Individual revocation check
        if self.store.is_token_revoked(&token.id).await {
            self.audit_validation_failure(token, caller_capsule_id, "individually_revoked");
            return Err(ValidationError::TokenRevoked);
        }

        // 9. Temporal verification - future dated
        if token.issued_at.is_future() {
            self.audit_validation_failure(token, caller_capsule_id, "future_dated");
            return Err(ValidationError::FutureDatedToken);
        }

        // 10. Temporal verification - expired
        if let Some(expiry) = &token.expiry {
            if expiry.is_expired() {
                self.audit_validation_failure(token, caller_capsule_id, "expired");
                return Err(ValidationError::TokenExpired);
            }
        }

        // 11. Classification verification. A token that carries a classification
        // ceiling must only be evaluated against an explicitly classified resource.
        match (
            token.constraints.max_classification,
            resource_classification,
        ) {
            (Some(token_max), Some(resource_class)) if token_max < resource_class => {
                self.audit_validation_failure(token, caller_capsule_id, "classification_exceeded");
                return Err(ValidationError::ClassificationExceeded {
                    token: token_max,
                    resource: resource_class,
                });
            }
            (Some(token_max), None) => {
                self.audit_validation_failure(
                    token,
                    caller_capsule_id,
                    "classification_unavailable",
                );
                return Err(ValidationError::ClassificationUnavailable { token: token_max });
            }
            _ => {}
        }

        // 12. Use count verification (if limited) — atomic check-and-increment
        if let Some(max) = token.constraints.max_uses {
            if let Err(failure) = self.store.try_use_token_durable(&token.id, max).await {
                let (reason, error) = match failure {
                    TryUseFailure::Revoked => {
                        ("individually_revoked", ValidationError::TokenRevoked)
                    }
                    TryUseFailure::LimitExceeded(current) => (
                        "use_limit_exceeded",
                        ValidationError::UseLimitExceeded { current, max },
                    ),
                    TryUseFailure::PersistenceFailed(msg) => (
                        "use_count_persistence_failed",
                        ValidationError::PersistenceFailed(msg),
                    ),
                };
                self.audit_validation_failure(token, caller_capsule_id, reason);
                return Err(error);
            }
        }

        // 13. The epoch once more: after its new one, a revoke-all begins the lists
        // of 8 and 12 anew, and they do not name an ended token any more.
        if !self.store.is_epoch_valid(token.constraints.epoch) {
            self.audit_validation_failure(token, caller_capsule_id, "epoch_revoked");
            return Err(ValidationError::TokenRevoked);
        }

        // SUCCESS - emit audit event (recurring callers coalesce successes)
        if principal.audit_success {
            self.audit_log.capability_use(
                &token.id,
                caller_capsule_id,
                requested_resource,
                requested_action,
                true,
            );
        }

        // Record metrics
        self.metrics.record_capability_use(caller_capsule_id);

        Ok(())
    }

    /// Delegate a token: issue a narrower token on behalf of the parent.
    ///
    /// Rules (depth=1 only, no chaining):
    /// - Parent must pass full validation (signature, expiry, revocation, etc.)
    /// - Parent must be `delegatable`
    /// - Delegated token's resource must be a sub-scope of the parent
    /// - Delegated token inherits the same action
    /// - Expiry is the earlier of `parent.expiry` and `expiry` param
    /// - Delegated token is itself NOT delegatable (depth=1)
    pub async fn delegate(
        &self,
        parent: &CapabilityToken,
        caller_capsule_id: &str,
        to_capsule: &str,
        resource: ResourceId,
        expiry: Option<SecureTimestamp>,
    ) -> Result<CapabilityToken, ValidationError> {
        // Validate parent is legit (signature, expiry, revocation, etc.)
        self.validate(
            parent,
            caller_capsule_id,
            parent.action,
            &parent.resource,
            None,
        )
        .await?;

        if !parent.constraints.delegatable {
            return Err(ValidationError::DelegationNotAllowed);
        }

        // The requested resource must be a sub-scope of the parent
        if !resource.matches(&parent.resource) {
            return Err(ValidationError::DelegationScopeWidened);
        }

        // Effective expiry: min of parent's expiry and requested expiry
        let effective_expiry = match (&parent.expiry, &expiry) {
            (Some(p), Some(r)) => Some(if p.unix_secs < r.unix_secs { *p } else { *r }),
            (Some(p), None) => Some(*p),
            (None, Some(r)) => Some(*r),
            (None, None) => None,
        };

        // Non-delegatable, inherits parent action
        let constraints = TokenConstraints {
            delegatable: false,
            epoch: parent.constraints.epoch,
            max_classification: parent.constraints.max_classification,
            max_uses: parent.constraints.max_uses,
        };

        let token = self
            .issue(
                to_capsule,
                resource.clone(),
                parent.action,
                constraints,
                effective_expiry,
            )
            .map_err(|error| ValidationError::NotSigned(error.to_string()))?;

        self.audit_log.security_warning(
            "capability_delegated",
            &format!(
                "Token {} delegated from {} to {} for {}",
                token.id, parent.capsule, to_capsule, resource
            ),
        );

        Ok(token)
    }

    /// Whether a token this Runtime issued could still validate: its version and epoch are
    /// current, it is not revoked by id, it has uses left and it has not
    /// expired. Read-only: no use is counted and nothing is audited. The
    /// caller-, action- and resource-bound checks of `validate` are not here.
    pub async fn can_still_validate(&self, token: &CapabilityToken) -> bool {
        // An unlimited token is never counted, so it never reaches u32::MAX uses.
        let max_uses = token.constraints.max_uses.unwrap_or(u32::MAX);
        let spent = self.store.has_exceeded_uses(&token.id, max_uses).await;
        let expired = token.expiry.is_some_and(|expiry| expiry.is_expired());
        // The epoch comes last: a revoke-all begins both lists anew.
        token.version == CapabilityToken::CURRENT_VERSION
            && !spent
            && !expired
            && !self.store.is_token_revoked(&token.id).await
            && self.store.is_epoch_valid(token.constraints.epoch)
    }

    /// Whether a token this Runtime issued is still neither revoked nor
    /// expired, without waiting. Its uses do not count. While the list of
    /// revoked tokens is being written, no token stands.
    pub fn stands_now(&self, token: &CapabilityToken) -> bool {
        let listed = self.store.revoked_tokens.try_read();
        let kept = listed.is_ok_and(|revoked| !revoked.contains(&token.id));
        let expired = token.expiry.is_some_and(|expiry| expiry.is_expired());
        // The epoch comes last: a revoke-all begins both lists anew.
        kept && token.version == CapabilityToken::CURRENT_VERSION
            && !expired
            && self.store.is_epoch_valid(token.constraints.epoch)
    }

    /// Whether `token` could still validate, read-only, for `caller_capsule_id`:
    /// every check `validate` makes that a read can make for the token's own
    /// action and resource, plus the caller. The principal check also verifies
    /// the signature, issuer, caller, issue time and classification ceiling.
    /// `can_still_validate` checks the version, epoch, revocation, expiry and
    /// remaining uses. Steps 5 and 6 (action and resource) are made
    /// against the token's own values and so always pass: a path may mint a
    /// token that names a narrower action or resource than its record. The
    /// Browser operator does exactly that, filing its record for
    /// `elastos://browser/pages/{page}/input` and minting the token for
    /// `elastos://browser/pages/{page}/operator/{id}` with the same session.
    /// The all-sessions live view asks this of each granted record, so a
    /// grant it lists is one the record's session can still use the token
    /// for; it is not one that covers the record's own action or resource. No
    /// use is counted and nothing is audited.
    ///
    /// Read-only form of `validate_for_principal`. `None` matches only an unbound token.
    pub async fn can_still_validate_for_principal(
        &self,
        token: &CapabilityToken,
        caller_capsule_id: &str,
        expected_principal_did: Option<&str>,
    ) -> bool {
        token.principal_did.as_deref() == expected_principal_did
            && token.verify_signature(&self.verifying_key)
            && token.issuer == self.public_key_bytes()
            && token.capsule == caller_capsule_id
            && !token.issued_at.is_future()
            && token.constraints.max_classification.is_none()
            && self.can_still_validate(token).await
    }

    /// Revoke a specific token
    pub async fn revoke(&self, token_id: TokenId, reason: &str) -> std::io::Result<()> {
        let result = self.store.revoke_token(token_id).await;
        self.audit_log.capability_revoke(&token_id, reason);
        result
    }

    /// Revoke all tokens by advancing the epoch
    ///
    /// All tokens with epoch < new_epoch will be rejected.
    /// Returns the new epoch.
    pub fn revoke_all(&self, reason: &str) -> io::Result<u64> {
        let old_epoch = self.store.current_epoch();
        let new_epoch = self.store.advance_epoch()?;
        self.audit_log.epoch_advance(old_epoch, new_epoch, reason);
        Ok(new_epoch)
    }

    /// Whether the saved key and the saved store of `data_dir` allow a rotation.
    /// It reads only: a missing key or folder is not made.
    pub fn check_rotation(data_dir: &Path) -> io::Result<()> {
        directory(data_dir)?;
        let key_path = data_dir.join("signing_key");
        Self::read_signing_key_file(&key_path)
            .map_err(|e| key_refusal(&key_path, "could not be read", e))?;
        next_epoch(CapabilityStore::check_saved(
            &data_dir.join("capability_store"),
        )?)
        .map(|_| ())
    }

    /// The two locked or opened folders, and the epochs before and after.
    fn rotation_start(&self, data_dir: &Path) -> io::Result<(fs::File, fs::File, u64, u64)> {
        let root = directory(data_dir)?;
        let key_path = data_dir.join("signing_key");
        if !key_path.symlink_metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Expected a regular signing key file",
            ));
        }
        let path = self.store.rotation_dir(data_dir);
        fs::create_dir_all(&path)?;
        let (dir, old_epoch) = self.store.lock_epoch(&path)?;
        if Self::read_signing_key_file(&key_path)?.verifying_key() != self.verifying_key {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Signing key changed. Reload before rotating.",
            ));
        }
        Ok((root, dir, old_epoch, next_epoch(old_epoch)?))
    }

    /// Replace both files before publishing either value in memory.
    pub fn rotate_signing_key(&mut self, data_dir: &Path, reason: &str) -> io::Result<[u8; 32]> {
        let (root, dir, old_epoch, new_epoch) = self.rotation_start(data_dir)?;
        let key_path = data_dir.join("signing_key");
        let path = self.store.rotation_dir(data_dir);
        let new_key = SigningKey::generate(&mut rand10::rng());
        let new_pub = new_key.verifying_key();
        let key = stage(data_dir, new_key.as_bytes())?;
        let epoch = stage(&path, new_epoch.to_string().as_bytes())?;

        // Sync the key rename first. Even if power fails before the epoch
        // rename, the new verifier rejects every signature from the old key.
        // The root sync also commits a newly created capability_store.
        Self::install(key, &key_path, &root, || {
            Self::install(epoch, &path.join("epoch"), &dir, || Ok(()))
        })?;
        self.signing_key = Key::Here(Box::new(new_key));
        self.verifying_key = new_pub;
        self.store.set_epoch(new_epoch);
        drop(dir);
        self.audit_log.security_warning(
            "signing_key_rotated",
            &format!(
                "Signing key rotated (reason: {}). Epoch advanced {} → {}. All prior tokens invalidated.",
                reason, old_epoch, new_epoch
            ),
        );

        Ok(new_pub.to_bytes())
    }

    // Keep the original inode until both directory syncs succeed. On an I/O
    // error unwind in reverse order, including a failure after either rename.
    fn install(
        staged: tempfile::NamedTempFile,
        path: &Path,
        dir: &fs::File,
        finish: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let parent = path.parent().expect("joined file path");
        let saved = match tempfile::Builder::new().make_in(parent, |p| fs::hard_link(path, p)) {
            Ok(link) => Some(link),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        staged.persist(path)?;
        if let Err(e) = dir.sync_all().and_then(|_| finish()) {
            match saved {
                Some(link) => link.persist(path).map_err(|err| err.error)?,
                None => fs::remove_file(path)?,
            }
            dir.sync_all()?;
            return Err(e);
        }
        Ok(())
    }

    /// Get the current revocation epoch
    pub fn current_epoch(&self) -> u64 {
        self.store.current_epoch()
    }

    /// Get reference to the audit log
    pub fn audit_log(&self) -> &Arc<AuditLog> {
        &self.audit_log
    }

    /// Helper to audit validation failures
    fn audit_validation_failure(&self, token: &CapabilityToken, capsule_id: &str, reason: &str) {
        self.audit_log
            .capability_use(&token.id, capsule_id, &token.resource, token.action, false);
        self.audit_log.security_warning(
            "capability_validation_failed",
            &format!(
                "capsule {} presented token {} failed validation: {}",
                capsule_id, token.id, reason
            ),
        );
    }
}

fn key_changed() -> io::Error {
    let why = "the permission key of this Home has changed; restart Home";
    io::Error::new(io::ErrorKind::InvalidData, why)
}

fn key_refusal(path: &Path, what: &str, error: io::Error) -> io::Error {
    let text = format!(
        "This Home's permission key {what}: {error} ({}). Home does not run without a saved key. Check that the folder is writable and has free space. If the file is damaged, move it away while Home is stopped: Home then makes a new key, and every earlier permission ends.",
        path.display()
    );
    io::Error::new(error.kind(), text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// When nobody signs, or somebody with another key, there is no permission, and no
    /// record says that there is one.
    #[tokio::test]
    async fn a_permission_that_nobody_signed_does_not_exist() {
        struct Signer(Option<SigningKey>);
        impl TokenSigner for Signer {
            fn sign_token(&self, token: &CapabilityToken) -> io::Result<[u8; 64]> {
                let key = self.0.as_ref().ok_or(io::ErrorKind::BrokenPipe)?;
                let mut token = token.clone();
                token.sign(key);
                Ok(token.signature)
            }
            fn public_key(&self) -> io::Result<[u8; 32]> {
                let key = self.0.as_ref().ok_or(io::ErrorKind::BrokenPipe)?;
                Ok(key.verifying_key().to_bytes())
            }
        }
        let key = SigningKey::generate(&mut rand10::rng());
        let other = SigningKey::generate(&mut rand10::rng());
        for (signs, works) in [
            (None, false),
            (Some(other), false),
            (Some(key.clone()), true),
        ] {
            let audit = Arc::new(AuditLog::new());
            let manager = CapabilityManager::with_signer(
                key.verifying_key(),
                Arc::new(Signer(signs)),
                Arc::new(CapabilityStore::new()),
                Arc::clone(&audit),
                Arc::new(MetricsManager::new()),
            );
            let issued = manager.issue(
                "an-app",
                ResourceId::new("localhost://file"),
                Action::Read,
                TokenConstraints::default(),
                None,
            );
            assert_eq!(issued.is_ok(), works);
            assert_eq!(manager.can_issue().is_ok(), works);
            let recorded = audit.recent_events(10).iter().any(|event| {
                matches!(
                    event,
                    crate::primitives::audit::AuditEvent::CapabilityGrant { .. }
                )
            });
            assert_eq!(recorded, works);
            let Ok(token) = issued else { continue };
            assert!(token.verify_signature(&key.verifying_key()));
        }
    }

    fn create_test_manager() -> CapabilityManager {
        let store = Arc::new(CapabilityStore::new());
        let audit_log = Arc::new(AuditLog::new());
        let metrics = Arc::new(MetricsManager::new());

        CapabilityManager::new(store, audit_log, metrics)
    }

    #[tokio::test]
    async fn test_grant_and_validate() {
        let manager = create_test_manager();

        let token = manager.grant(
            "test-capsule",
            ResourceId::new("localhost://Users/self/Documents/test/file.txt"),
            Action::Read,
            TokenConstraints::default(),
            None,
        );

        // Valid use
        let result = manager
            .validate(
                &token,
                "test-capsule",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/test/file.txt"),
                None,
            )
            .await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_wrong_capsule() {
        let manager = create_test_manager();

        let token = manager.grant(
            "capsule-a",
            ResourceId::new("localhost://Users/self/Documents/test.txt"),
            Action::Read,
            TokenConstraints::default(),
            None,
        );

        // Wrong capsule trying to use it
        let result = manager
            .validate(
                &token,
                "capsule-b",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/test.txt"),
                None,
            )
            .await;

        assert!(matches!(result, Err(ValidationError::WrongCapsule { .. })));
    }

    #[tokio::test]
    async fn test_wrong_action() {
        let manager = create_test_manager();

        let token = manager.grant(
            "test-capsule",
            ResourceId::new("localhost://Users/self/Documents/test.txt"),
            Action::Read,
            TokenConstraints::default(),
            None,
        );

        // Trying to write with read token
        let result = manager
            .validate(
                &token,
                "test-capsule",
                Action::Write,
                &ResourceId::new("localhost://Users/self/Documents/test.txt"),
                None,
            )
            .await;

        assert!(matches!(result, Err(ValidationError::WrongAction { .. })));
    }

    #[tokio::test]
    async fn test_epoch_revocation() {
        let manager = create_test_manager();

        let token = manager.grant(
            "test-capsule",
            ResourceId::new("localhost://Users/self/Documents/test.txt"),
            Action::Read,
            TokenConstraints::default(),
            None,
        );

        // Advance epoch (mass revocation)
        manager.revoke_all("test revocation").unwrap();

        // Token should now be invalid
        let result = manager
            .validate(
                &token,
                "test-capsule",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/test.txt"),
                None,
            )
            .await;

        assert!(matches!(result, Err(ValidationError::TokenRevoked)));
    }

    #[tokio::test]
    async fn test_individual_revocation() {
        let manager = create_test_manager();

        let token = manager.grant(
            "test-capsule",
            ResourceId::new("localhost://Users/self/Documents/test.txt"),
            Action::Read,
            TokenConstraints::default(),
            None,
        );

        // Revoke this specific token
        manager.revoke(token.id, "test revocation").await.unwrap();

        // Token should now be invalid
        let result = manager
            .validate(
                &token,
                "test-capsule",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/test.txt"),
                None,
            )
            .await;

        assert!(matches!(result, Err(ValidationError::TokenRevoked)));
    }

    fn capability_use_count(manager: &CapabilityManager, success: bool) -> usize {
        manager
            .audit_log()
            .recent_events(10_000)
            .into_iter()
            .filter(|event| {
                matches!(event, crate::primitives::audit::AuditEvent::CapabilityUse { success: s, .. } if *s == success)
            })
            .count()
    }

    #[tokio::test]
    async fn test_validate_recurring_fails_on_the_next_call_after_revoke_and_epoch() {
        let manager = create_test_manager();
        let resource = ResourceId::new("elastos://chat/presence/n/c/always");
        let token = manager.grant(
            "principal",
            resource.clone(),
            Action::Message,
            TokenConstraints::default(),
            None,
        );
        let tick = |audit| {
            manager.validate_recurring(&token, "principal", Action::Message, &resource, None, audit)
        };
        assert!(tick(true).await.is_ok());
        assert!(tick(false).await.is_ok());
        // Silent success: only the audited tick emitted CapabilityUse.
        assert_eq!(capability_use_count(&manager, true), 1);

        // Wrong resource is refused and audited even when success is coalesced.
        let open = ResourceId::new("elastos://chat/presence/n/c/while-open");
        assert!(matches!(
            manager
                .validate_recurring(&token, "principal", Action::Message, &open, None, false)
                .await,
            Err(ValidationError::WrongResource { .. })
        ));
        assert_eq!(capability_use_count(&manager, false), 1);

        manager.revoke(token.id, "hidden").await.unwrap();
        assert!(matches!(
            tick(false).await,
            Err(ValidationError::TokenRevoked)
        ));
        assert_eq!(capability_use_count(&manager, false), 2);

        let fresh = manager.grant(
            "principal",
            resource.clone(),
            Action::Message,
            TokenConstraints::default(),
            None,
        );
        assert!(manager
            .validate_recurring(&fresh, "principal", Action::Message, &resource, None, false)
            .await
            .is_ok());
        manager.revoke_all("epoch").unwrap();
        assert!(matches!(
            manager
                .validate_recurring(&fresh, "principal", Action::Message, &resource, None, false)
                .await,
            Err(ValidationError::TokenRevoked)
        ));
    }

    #[tokio::test]
    async fn test_use_limited_token() {
        let manager = create_test_manager();

        let token = manager.grant(
            "test-capsule",
            ResourceId::new("localhost://Users/self/Documents/test.txt"),
            Action::Read,
            TokenConstraints {
                max_uses: Some(2),
                ..Default::default()
            },
            None,
        );

        // First use - OK
        assert!(manager
            .validate(
                &token,
                "test-capsule",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/test.txt"),
                None,
            )
            .await
            .is_ok());

        // Second use - OK
        assert!(manager
            .validate(
                &token,
                "test-capsule",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/test.txt"),
                None,
            )
            .await
            .is_ok());

        // Third use - should fail
        let result = manager
            .validate(
                &token,
                "test-capsule",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/test.txt"),
                None,
            )
            .await;
        assert!(matches!(
            result,
            Err(ValidationError::UseLimitExceeded { .. })
        ));
    }

    #[tokio::test]
    async fn can_still_validate_refuses_each_dead_token_and_counts_no_use() {
        let manager = create_test_manager();
        let resource = ResourceId::new("localhost://Users/self/Documents/test.txt");
        let grant = |max_uses: Option<u32>, expiry: Option<SecureTimestamp>| {
            let constraints = TokenConstraints::new(0, false, None, max_uses);
            manager.grant(
                "test-capsule",
                resource.clone(),
                Action::Read,
                constraints,
                expiry,
            )
        };
        let old_epoch = grant(None, None);
        manager.revoke_all("rotate").unwrap();
        let live = grant(None, None);
        let once = grant(Some(1), None);
        assert!(
            manager.can_still_validate(&once).await,
            "an unused once token"
        );
        assert!(
            manager.can_still_validate(&once).await,
            "asking counts no use"
        );
        let used = manager.validate(&once, "test-capsule", Action::Read, &resource, None);
        used.await.unwrap();
        let revoked = grant(None, None);
        manager.revoke(revoked.id, "test").await.unwrap();
        let expired = grant(None, Some(SecureTimestamp::at(1)));

        assert!(manager.can_still_validate(&live).await, "a live token");
        assert!(
            !manager.can_still_validate(&once).await,
            "a spent once token"
        );
        assert!(
            !manager.can_still_validate(&revoked).await,
            "a token revoked by id"
        );
        assert!(
            !manager.can_still_validate(&old_epoch).await,
            "a token from an old epoch"
        );
        assert!(
            !manager.can_still_validate(&expired).await,
            "an expired token"
        );

        assert!(manager.stands_now(&live));
        assert!(manager.stands_now(&once));
        for dead in [&revoked, &old_epoch, &expired] {
            assert!(!manager.stands_now(dead));
        }
        let writing = manager.store.revoked_tokens.write().await;
        assert!(!manager.stands_now(&live), "while the list is written");
        drop(writing);
        assert!(manager.stands_now(&live), "once the list is free again");
    }

    #[tokio::test]
    async fn can_still_validate_for_refuses_a_token_validate_would_refuse_first() {
        let manager = create_test_manager();
        let resource = ResourceId::new("localhost://Users/self/Documents/test.txt");
        let mint = || {
            manager.grant(
                "test-capsule",
                resource.clone(),
                Action::Read,
                TokenConstraints::default(),
                None,
            )
        };
        let live = mint();
        assert!(
            manager
                .can_still_validate_for_principal(&live, "test-capsule", None)
                .await,
            "a token this runtime minted for this caller is live"
        );

        // Each token differs from `live` in one step and is signed again
        // afterwards, so only the step its message names can refuse it.
        let mut future_version = mint();
        future_version.version = CapabilityToken::CURRENT_VERSION + 1;
        future_version.sign(manager.key_for_test());

        let mut wrong_issuer = mint();
        wrong_issuer.issuer = [9u8; 32];
        wrong_issuer.sign(manager.key_for_test());

        let mut future_dated = mint();
        future_dated.issued_at = SecureTimestamp::after_secs(3600);
        future_dated.sign(manager.key_for_test());

        // Signed first, then changed: the signature no longer covers it.
        let mut stale_signature = mint();
        stale_signature.constraints.delegatable = true;

        let other_caller = manager.grant(
            "other-capsule",
            resource.clone(),
            Action::Read,
            TokenConstraints::default(),
            None,
        );

        let cases = [
            (future_version, "a token from another version is not live"),
            (wrong_issuer, "a token from an untrusted issuer is not live"),
            (future_dated, "a future-dated token is not live"),
            (
                stale_signature,
                "a token whose signature does not verify is not live",
            ),
            (
                other_caller,
                "a token minted for another caller is not live",
            ),
        ];
        for (token, message) in cases {
            assert!(
                !manager
                    .can_still_validate_for_principal(&token, "test-capsule", None)
                    .await,
                "{message}"
            );
        }
    }

    #[tokio::test]
    async fn test_expired_token() {
        let manager = create_test_manager();

        // Create a token that's already expired
        let token = manager.grant(
            "test-capsule",
            ResourceId::new("localhost://Users/self/Documents/test.txt"),
            Action::Read,
            TokenConstraints::default(),
            Some(SecureTimestamp::at(1)), // Expired in 1970
        );

        let result = manager
            .validate(
                &token,
                "test-capsule",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/test.txt"),
                None,
            )
            .await;

        assert!(matches!(result, Err(ValidationError::TokenExpired)));
    }

    #[tokio::test]
    async fn test_wildcard_resource() {
        let manager = create_test_manager();

        let token = manager.grant(
            "test-capsule",
            ResourceId::new("localhost://Users/self/Documents/photos/*"),
            Action::Read,
            TokenConstraints::default(),
            None,
        );

        // Should match files in photos/
        assert!(manager
            .validate(
                &token,
                "test-capsule",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/photos/vacation.jpg"),
                None,
            )
            .await
            .is_ok());

        // Should NOT match files outside photos/
        let result = manager
            .validate(
                &token,
                "test-capsule",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/documents/secret.txt"),
                None,
            )
            .await;
        assert!(matches!(result, Err(ValidationError::WrongResource { .. })));
    }

    #[tokio::test]
    async fn test_classification() {
        let manager = create_test_manager();

        let token = manager.grant(
            "test-capsule",
            ResourceId::new("localhost://Users/self/Documents/test.txt"),
            Action::Read,
            TokenConstraints {
                max_classification: Some(2), // Can access up to level 2
                ..Default::default()
            },
            None,
        );

        // Access level 1 resource - OK
        assert!(manager
            .validate(
                &token,
                "test-capsule",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/test.txt"),
                Some(1),
            )
            .await
            .is_ok());

        // Access level 3 resource - should fail
        let result = manager
            .validate(
                &token,
                "test-capsule",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/test.txt"),
                Some(3),
            )
            .await;
        assert!(matches!(
            result,
            Err(ValidationError::ClassificationExceeded { .. })
        ));
    }

    #[tokio::test]
    async fn test_classification_ceiling_requires_resource_classification() {
        let manager = create_test_manager();

        let token = manager.grant(
            "test-capsule",
            ResourceId::new("localhost://Users/self/Documents/test.txt"),
            Action::Read,
            TokenConstraints {
                max_classification: Some(2),
                ..Default::default()
            },
            None,
        );

        let result = manager
            .validate(
                &token,
                "test-capsule",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/test.txt"),
                None,
            )
            .await;
        assert!(matches!(
            result,
            Err(ValidationError::ClassificationUnavailable { token: 2 })
        ));
    }

    #[tokio::test]
    async fn test_classification_failure_does_not_consume_limited_token() {
        let manager = create_test_manager();

        let token = manager.grant(
            "test-capsule",
            ResourceId::new("localhost://Users/self/Documents/test.txt"),
            Action::Read,
            TokenConstraints {
                max_classification: Some(2),
                max_uses: Some(1),
                ..Default::default()
            },
            None,
        );

        let missing_classification = manager
            .validate(
                &token,
                "test-capsule",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/test.txt"),
                None,
            )
            .await;
        assert!(matches!(
            missing_classification,
            Err(ValidationError::ClassificationUnavailable { .. })
        ));

        assert!(manager
            .validate(
                &token,
                "test-capsule",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/test.txt"),
                Some(1),
            )
            .await
            .is_ok());

        let exhausted = manager
            .validate(
                &token,
                "test-capsule",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/test.txt"),
                Some(1),
            )
            .await;
        assert!(matches!(
            exhausted,
            Err(ValidationError::UseLimitExceeded { .. })
        ));
    }

    #[tokio::test]
    async fn test_delegate_success() {
        let manager = create_test_manager();

        let parent = manager.grant(
            "capsule-a",
            ResourceId::new("localhost://Users/self/Documents/photos/*"),
            Action::Read,
            TokenConstraints {
                delegatable: true,
                ..Default::default()
            },
            None,
        );

        let child = manager
            .delegate(
                &parent,
                "capsule-a",
                "capsule-b",
                ResourceId::new("localhost://Users/self/Documents/photos/vacation/*"),
                None,
            )
            .await
            .unwrap();

        assert_eq!(child.capsule, "capsule-b");
        assert!(
            !child.constraints.delegatable,
            "delegated tokens must not be re-delegatable"
        );

        // Child should be usable
        let result = manager
            .validate(
                &child,
                "capsule-b",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/photos/vacation/1.jpg"),
                None,
            )
            .await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_delegate_non_delegatable() {
        let manager = create_test_manager();

        let parent = manager.grant(
            "capsule-a",
            ResourceId::new("localhost://Users/self/Documents/photos/*"),
            Action::Read,
            TokenConstraints::default(), // delegatable = false
            None,
        );

        let result = manager
            .delegate(
                &parent,
                "capsule-a",
                "capsule-b",
                ResourceId::new("localhost://Users/self/Documents/photos/vacation/*"),
                None,
            )
            .await;
        assert!(matches!(result, Err(ValidationError::DelegationNotAllowed)));
    }

    #[tokio::test]
    async fn test_delegate_from_revoked_parent_fails() {
        let manager = create_test_manager();

        let parent = manager.grant(
            "capsule-a",
            ResourceId::new("localhost://Users/self/Documents/photos/*"),
            Action::Read,
            TokenConstraints {
                delegatable: true,
                ..Default::default()
            },
            None,
        );

        // Revoke the parent
        manager.revoke(parent.id, "compromised").await.unwrap();

        // Delegation should fail because parent is revoked
        let result = manager
            .delegate(
                &parent,
                "capsule-a",
                "capsule-b",
                ResourceId::new("localhost://Users/self/Documents/photos/vacation/*"),
                None,
            )
            .await;
        assert!(
            matches!(result, Err(ValidationError::TokenRevoked)),
            "Delegation from revoked parent must fail, got {:?}",
            result
        );
    }

    #[tokio::test]
    async fn test_valid_token_passes_all_checks() {
        // A properly issued token with correct capsule, action, resource,
        // valid epoch, not expired, not revoked — passes validation.
        let manager = create_test_manager();

        let token = manager.grant(
            "my-capsule",
            ResourceId::new("localhost://Users/self/Documents/docs/*"),
            Action::Read,
            TokenConstraints::default(),
            None,
        );

        let result = manager
            .validate(
                &token,
                "my-capsule",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/docs/readme.md"),
                None,
            )
            .await;
        assert!(
            result.is_ok(),
            "Valid token must pass all checks: {:?}",
            result
        );
    }

    #[tokio::test]
    async fn test_concurrent_use_count_respects_limit() {
        // Spawn many concurrent validations on a use-limited token.
        // Only `max_uses` should succeed.
        let store = Arc::new(CapabilityStore::new());
        let audit_log = Arc::new(AuditLog::new());
        let metrics = Arc::new(MetricsManager::new());
        let manager = Arc::new(CapabilityManager::new(store, audit_log, metrics));

        let max_uses = 5u32;
        let token = manager.grant(
            "test-capsule",
            ResourceId::new("localhost://Users/self/Documents/file.txt"),
            Action::Read,
            TokenConstraints {
                max_uses: Some(max_uses),
                ..Default::default()
            },
            None,
        );

        let concurrency = 20usize;
        let mut set = tokio::task::JoinSet::new();

        for _ in 0..concurrency {
            let mgr = Arc::clone(&manager);
            let tok = token.clone();
            set.spawn(async move {
                mgr.validate(
                    &tok,
                    "test-capsule",
                    Action::Read,
                    &ResourceId::new("localhost://Users/self/Documents/file.txt"),
                    None,
                )
                .await
            });
        }

        let mut results = Vec::new();
        while let Some(result) = set.join_next().await {
            results.push(result.unwrap());
        }

        let successes = results.iter().filter(|r| r.is_ok()).count();
        let failures = results.iter().filter(|r| r.is_err()).count();

        assert_eq!(
            successes, max_uses as usize,
            "Exactly max_uses validations should succeed"
        );
        assert_eq!(
            failures,
            concurrency - max_uses as usize,
            "Remaining validations should fail"
        );
    }

    // === Concurrent capability operation tests ===

    #[tokio::test]
    async fn test_concurrent_validate_and_revoke() {
        let store = Arc::new(CapabilityStore::new());
        let audit_log = Arc::new(AuditLog::new());
        let metrics = Arc::new(MetricsManager::new());
        let manager = Arc::new(CapabilityManager::new(store, audit_log, metrics));

        let token = manager.grant(
            "test-capsule",
            ResourceId::new("localhost://Users/self/Documents/file.txt"),
            Action::Read,
            TokenConstraints::default(),
            None,
        );

        let token_id = token.id;
        let mut set = tokio::task::JoinSet::new();

        // Spawn concurrent validates
        for _ in 0..20 {
            let mgr = Arc::clone(&manager);
            let tok = token.clone();
            set.spawn(async move {
                mgr.validate(
                    &tok,
                    "test-capsule",
                    Action::Read,
                    &ResourceId::new("localhost://Users/self/Documents/file.txt"),
                    None,
                )
                .await
            });
        }

        // Revoke the token mid-flight
        let mgr = Arc::clone(&manager);
        set.spawn(async move {
            mgr.revoke(token_id, "concurrent test").await.unwrap();
            Ok(()) // Return Ok so we can join uniformly
        });

        let mut results = Vec::new();
        while let Some(result) = set.join_next().await {
            results.push(result.unwrap());
        }

        // After revocation, no new validates should succeed. Some pre-revoke
        // validates may have succeeded. The key invariant: no panic, no
        // data corruption, and revoked tokens eventually fail.
        let successes = results.iter().filter(|r| r.is_ok()).count();
        // At least the revoke task itself returns Ok
        assert!(successes >= 1, "At least the revoke task should succeed");
    }

    #[tokio::test]
    async fn test_concurrent_validate_and_epoch_advance() {
        let store = Arc::new(CapabilityStore::new());
        let audit_log = Arc::new(AuditLog::new());
        let metrics = Arc::new(MetricsManager::new());
        let manager = Arc::new(CapabilityManager::new(store, audit_log, metrics));

        let token = manager.grant(
            "test-capsule",
            ResourceId::new("localhost://Users/self/Documents/file.txt"),
            Action::Read,
            TokenConstraints::default(),
            None,
        );

        let mut set = tokio::task::JoinSet::new();

        // Spawn concurrent validates
        for _ in 0..30 {
            let mgr = Arc::clone(&manager);
            let tok = token.clone();
            set.spawn(async move {
                mgr.validate(
                    &tok,
                    "test-capsule",
                    Action::Read,
                    &ResourceId::new("localhost://Users/self/Documents/file.txt"),
                    None,
                )
                .await
            });
        }

        // Advance epoch to invalidate all tokens
        manager.revoke_all("epoch advance test").unwrap();

        let mut successes = 0;
        let mut revoked = 0;
        while let Some(result) = set.join_next().await {
            match result.unwrap() {
                Ok(()) => successes += 1,
                Err(ValidationError::TokenRevoked) => revoked += 1,
                Err(e) => panic!("Unexpected error: {:?}", e),
            }
        }

        // Some validates ran before epoch advance, some after
        assert!(
            successes + revoked == 30,
            "All validates should either succeed or be revoked"
        );
    }

    #[tokio::test]
    async fn test_concurrent_revoke_same_token_idempotent() {
        let store = Arc::new(CapabilityStore::new());
        let audit_log = Arc::new(AuditLog::new());
        let metrics = Arc::new(MetricsManager::new());
        let manager = Arc::new(CapabilityManager::new(store, audit_log, metrics));

        let token = manager.grant(
            "test-capsule",
            ResourceId::new("localhost://Users/self/Documents/file.txt"),
            Action::Read,
            TokenConstraints::default(),
            None,
        );

        let token_id = token.id;
        let mut set = tokio::task::JoinSet::new();

        // 50 concurrent revokes on the same token
        for _ in 0..50 {
            let mgr = Arc::clone(&manager);
            set.spawn(async move {
                mgr.revoke(token_id, "concurrent revoke").await.unwrap();
            });
        }

        while let Some(result) = set.join_next().await {
            result.unwrap(); // No panics
        }

        // Token must be revoked after all concurrent revokes
        let result = manager
            .validate(
                &token,
                "test-capsule",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/file.txt"),
                None,
            )
            .await;
        assert!(
            matches!(result, Err(ValidationError::TokenRevoked)),
            "Token must be revoked after concurrent revokes"
        );
    }

    #[tokio::test]
    async fn test_concurrent_use_count_multiple_tokens_isolated() {
        let store = Arc::new(CapabilityStore::new());
        let audit_log = Arc::new(AuditLog::new());
        let metrics = Arc::new(MetricsManager::new());
        let manager = Arc::new(CapabilityManager::new(store, audit_log, metrics));

        let max_uses = 10u32;
        let mut tokens = Vec::new();
        for i in 0..3 {
            let token = manager.grant(
                "test-capsule",
                ResourceId::new(format!("localhost://Users/self/Documents/file{}.txt", i)),
                Action::Read,
                TokenConstraints {
                    max_uses: Some(max_uses),
                    ..Default::default()
                },
                None,
            );
            tokens.push(token);
        }

        let mut set = tokio::task::JoinSet::new();

        // 20 concurrent validates per token
        for token in &tokens {
            for _ in 0..20 {
                let mgr = Arc::clone(&manager);
                let tok = token.clone();
                let res = token.resource.clone();
                set.spawn(async move {
                    mgr.validate(&tok, "test-capsule", Action::Read, &res, None)
                        .await
                });
            }
        }

        let mut total_success = 0usize;
        let mut total_fail = 0usize;
        while let Some(result) = set.join_next().await {
            match result.unwrap() {
                Ok(()) => total_success += 1,
                Err(_) => total_fail += 1,
            }
        }

        assert_eq!(
            total_success,
            (3 * max_uses) as usize,
            "Each of 3 tokens should allow exactly max_uses validations"
        );
        assert_eq!(
            total_fail,
            3 * (20 - max_uses as usize),
            "Remaining validates should fail"
        );
    }

    #[tokio::test]
    async fn test_delegate_scope_widened() {
        let manager = create_test_manager();

        let parent = manager.grant(
            "capsule-a",
            ResourceId::new("localhost://Users/self/Documents/photos/*"),
            Action::Read,
            TokenConstraints {
                delegatable: true,
                ..Default::default()
            },
            None,
        );

        // Try to delegate wider scope
        let result = manager
            .delegate(
                &parent,
                "capsule-a",
                "capsule-b",
                ResourceId::new("localhost://Users/self/Documents/*"),
                None,
            )
            .await;
        assert!(matches!(
            result,
            Err(ValidationError::DelegationScopeWidened)
        ));
    }

    fn rotation_manager(dir: &Path, store: CapabilityStore) -> CapabilityManager {
        CapabilityManager::load_or_generate(
            dir,
            Arc::new(store),
            Arc::new(AuditLog::new()),
            Arc::new(MetricsManager::new()),
        )
        .unwrap()
    }

    /// The save needs a folder that can be synced, which a Windows folder cannot.
    #[cfg(all(unix, elastos_unsupported_os_check))]
    #[tokio::test]
    async fn unsupported_unix_system_keeps_one_ended_permission() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("capability_store");
        let store = CapabilityStore::with_persistence(&path).await.unwrap();
        let ended = TokenId::new();
        store.revoke_token(ended).await.unwrap();
        let reopened = CapabilityStore::with_persistence(&path).await.unwrap();
        assert!(reopened.is_token_revoked(&ended).await);
    }

    #[cfg(any(not(unix), elastos_unsupported_os_check))]
    #[tokio::test]
    async fn unsupported_platform_refuses_capability_writes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("capability_store");
        let store = CapabilityStore::with_persistence(&path).await.unwrap();
        let mut mgr = rotation_manager(root, store);
        let before = mgr.public_key_bytes();
        let error = mgr.rotate_signing_key(root, "test").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert_eq!(
            error.to_string(),
            "This platform cannot safely replace the capability key or epoch."
        );
        for error in [
            mgr.revoke_all("test").unwrap_err(),
            mgr.store.persist().await.unwrap_err(),
        ] {
            assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        }
        assert_eq!(mgr.public_key_bytes(), before);
        assert_eq!(mgr.current_epoch(), 0);
        assert!(!path.join("epoch").exists());
    }

    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn rotation_write_failure_preserves_authority() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("capability_store");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("epoch"), b"7").unwrap();
        let open = || CapabilityStore::with_persistence(&path);
        let mut mgr = rotation_manager(root, open().await.unwrap());
        let before = mgr.public_key_bytes();
        super::super::store::READ_ONLY_STAGE.set(true);
        let error = mgr.rotate_signing_key(root, "test").unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::EBADF));
        assert_eq!(mgr.public_key_bytes(), before);
        assert_eq!(mgr.current_epoch(), 7);
        let restarted = rotation_manager(root, open().await.unwrap());
        assert_eq!(restarted.public_key_bytes(), before);
        assert_eq!(restarted.current_epoch(), 7);
        assert_eq!(root.read_dir().unwrap().count(), 2);
        assert_eq!(path.read_dir().unwrap().count(), 1);
        assert!(directory(&path).unwrap().try_lock().is_ok());
    }

    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn rotation_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("capability_store");
        let store = CapabilityStore::with_persistence(&path).await.unwrap();
        assert_eq!(store.advance_epoch().unwrap(), 1);
        let mut mgr = rotation_manager(root, CapabilityStore::new());
        let file = ResourceId::new("localhost://Users/self/Documents/test.txt");
        let grant = |m: &CapabilityManager| {
            m.grant(
                "test",
                file.clone(),
                Action::Read,
                TokenConstraints::default(),
                None,
            )
        };
        let old = grant(&mgr);
        mgr.rotate_signing_key(root, "test").unwrap();
        let fresh = grant(&mgr);
        assert_eq!(std::fs::read(path.join("epoch")).unwrap(), b"2");
        // The old Runtime cannot save its older state over this at its shutdown.
        assert!(store.persist().await.is_err());
        assert_eq!(std::fs::read(path.join("epoch")).unwrap(), b"2");
        let restarted = rotation_manager(
            root,
            CapabilityStore::with_persistence(&path).await.unwrap(),
        );
        assert_eq!(restarted.current_epoch(), 2);
        assert_eq!(restarted.public_key_bytes(), mgr.public_key_bytes());
        assert_eq!(
            restarted
                .validate(&old, "test", Action::Read, &file, None)
                .await,
            Err(ValidationError::InvalidSignature)
        );
        restarted
            .validate(&fresh, "test", Action::Read, &file, None)
            .await
            .unwrap();
    }

    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[test]
    fn rotation_refuses_key_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut mgr = rotation_manager(root, CapabilityStore::new());
        let key = root.join("signing_key");
        let target = root.join("target");
        std::fs::rename(&key, &target).unwrap();
        std::os::unix::fs::symlink(&target, &key).unwrap();
        let before = mgr.public_key_bytes();
        let error = mgr.rotate_signing_key(root, "test").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(error.to_string(), "Expected a regular signing key file");
        assert_eq!(mgr.public_key_bytes(), before);
        assert!(key.is_symlink());
        assert_eq!(
            CapabilityManager::read_signing_key_file(&target)
                .unwrap()
                .verifying_key()
                .to_bytes(),
            before
        );
        assert!(!root.join("capability_store").exists());
    }

    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[test]
    fn rotation_replaces_inode_with_private_file() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut mgr = rotation_manager(root, CapabilityStore::new());
        let key = root.join("signing_key");
        let original = std::fs::File::open(&key).unwrap();
        mgr.rotate_signing_key(root, "test").unwrap();
        let new = key.metadata().unwrap();
        assert_ne!(original.metadata().unwrap().ino(), new.ino());
        assert_eq!(new.mode() & 0o777, 0o600);
    }

    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn rotation_refuses_bad_epoch_and_busy_store() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("custom store: 🔑");
        let store = CapabilityStore::with_persistence(&path).await.unwrap();
        let mut mgr = rotation_manager(root, store);
        let before = mgr.public_key_bytes();
        let lock = directory(&path).unwrap();
        lock.try_lock().unwrap();
        let error = mgr.rotate_signing_key(root, "test").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        let error = mgr.revoke_all("test").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(mgr.current_epoch(), 0);
        assert!(mgr
            .audit_log()
            .recent_events_filtered(1, Some("epoch_advance"))
            .is_empty());
        drop(lock);
        fs::create_dir(path.join("epoch")).unwrap();
        let error = mgr.rotate_signing_key(root, "test").unwrap_err();
        assert_eq!(error.to_string(), "Expected a regular epoch file");
        fs::remove_dir(path.join("epoch")).unwrap();
        for (value, message) in [
            ("broken", "Invalid capability epoch"),
            ("00000000000000000000001", "Invalid capability epoch"),
            ("18446744073709551615", "Capability epoch exhausted"),
        ] {
            fs::write(path.join("epoch"), value).unwrap();
            let error = mgr.rotate_signing_key(root, "test").unwrap_err();
            assert_eq!(error.to_string(), message);
            assert_eq!(mgr.public_key_bytes(), before);
            assert_eq!(mgr.current_epoch(), 0);
            assert_eq!(fs::read_to_string(path.join("epoch")).unwrap(), value);
        }
        fs::write(path.join("epoch"), "00000000000000000001\r\n").unwrap();
        let second = CapabilityStore::with_persistence(&path).await.unwrap();
        let mut other = rotation_manager(root, second);
        let rotated = other.rotate_signing_key(root, "test").unwrap();
        assert_eq!(other.current_epoch(), 2);
        let error = mgr.rotate_signing_key(root, "test").unwrap_err();
        assert_eq!(
            error.to_string(),
            "Signing key changed. Reload before rotating."
        );
        assert_ne!(rotated, before);
        #[cfg(unix)]
        {
            let key = root.join("signing_key");
            fs::rename(&key, root.join("old")).unwrap();
            std::os::unix::fs::symlink("old", key).unwrap();
            let error = other.rotate_signing_key(root, "test").unwrap_err();
            assert_eq!(error.to_string(), "Expected a regular signing key file");
        }
    }

    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[test]
    fn rotation_rolls_back_after_rename() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let handle = directory(root).unwrap();
        let key = root.join("signing_key");
        let epoch = root.join("epoch");
        fs::write(&key, b"previous").unwrap();
        let staged = stage(root, b"replacement").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(staged.as_file().metadata().unwrap().mode() & 0o777, 0o600);
        }
        let error = CapabilityManager::install(staged, &key, &handle, || {
            assert_eq!(fs::read(&key)?, b"replacement");
            CapabilityManager::install(stage(root, b"1")?, &epoch, &handle, || {
                Err(io::ErrorKind::WriteZero.into())
            })
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WriteZero);
        assert_eq!(fs::read(&key).unwrap(), b"previous");
        assert!(!epoch.exists());
        assert_eq!(root.read_dir().unwrap().count(), 1);
    }

    fn try_open(dir: &Path) -> io::Result<CapabilityManager> {
        CapabilityManager::load_or_generate(
            dir,
            Arc::new(CapabilityStore::new()),
            Arc::new(AuditLog::new()),
            Arc::new(MetricsManager::new()),
        )
    }

    #[test]
    fn a_key_that_cannot_be_read_or_saved_is_refused_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("signing_key");
        for damaged in [&b""[..], &[7; 31], &[7; 33]] {
            fs::write(&key, damaged).unwrap();
            let text = try_open(dir.path()).err().expect("refuse").to_string();
            assert!(text.contains("could not be read"), "{text}");
            assert!(text.contains("32-byte key"), "{text}");
            assert_eq!(fs::read(&key).unwrap(), damaged);
        }
        fs::remove_file(&key).unwrap();
        fs::create_dir(&key).unwrap();
        let text = try_open(dir.path()).err().expect("refuse").to_string();
        assert!(text.contains("not a regular file"), "{text}");
        fs::remove_dir(&key).unwrap();
        #[cfg(all(unix, not(elastos_unsupported_os_check)))]
        {
            super::super::store::READ_ONLY_STAGE.set(true);
            let text = try_open(dir.path()).err().expect("refuse").to_string();
            assert!(text.contains("could not be saved"), "{text}");
            assert_eq!(dir.path().read_dir().unwrap().count(), 0);
        }
        let saved = try_open(dir.path()).unwrap().public_key_bytes();
        assert_eq!(try_open(dir.path()).unwrap().public_key_bytes(), saved);
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn a_key_saved_first_by_another_process_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let first = try_open(dir.path()).unwrap().public_key_bytes();
        let key = dir.path().join("signing_key");
        let (kept, made) = CapabilityManager::generate_and_persist_key(&key).unwrap();
        assert!(!made);
        assert_eq!(kept.verifying_key().to_bytes(), first);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn load_or_generate_refuses_signing_key_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let target = data_dir.join("leaked-key");
        let key_path = data_dir.join("signing_key");
        std::os::unix::fs::symlink(&target, &key_path).unwrap();

        let opened = CapabilityManager::load_or_generate(
            data_dir,
            Arc::new(CapabilityStore::new()),
            Arc::new(AuditLog::new()),
            Arc::new(MetricsManager::new()),
        );
        assert!(opened.is_err(), "a linked key must be refused");

        assert!(
            !target.exists(),
            "writer must leave the symlink target unwritten"
        );
        assert!(
            std::fs::symlink_metadata(&key_path)
                .unwrap()
                .file_type()
                .is_symlink(),
            "signing_key symlink must remain a symlink"
        );
    }

    #[tokio::test]
    async fn load_or_generate_creates_owner_only_signing_key() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let manager = CapabilityManager::load_or_generate(
            data_dir,
            Arc::new(CapabilityStore::new()),
            Arc::new(AuditLog::new()),
            Arc::new(MetricsManager::new()),
        )
        .unwrap();
        let key_path = data_dir.join("signing_key");
        let bytes = std::fs::read(&key_path).unwrap();
        assert_eq!(bytes.len(), 32);
        let metadata = std::fs::symlink_metadata(&key_path).unwrap();
        assert!(metadata.file_type().is_file());
        assert!(!metadata.file_type().is_symlink());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        }

        let token = manager.grant(
            "test-capsule",
            ResourceId::new("localhost://Users/self/Documents/test.txt"),
            Action::Read,
            TokenConstraints::default(),
            None,
        );
        manager
            .validate(
                &token,
                "test-capsule",
                Action::Read,
                &ResourceId::new("localhost://Users/self/Documents/test.txt"),
                None,
            )
            .await
            .expect("fresh signing key must issue a valid token");
    }

    #[tokio::test]
    async fn forged_principal_did_in_a_signed_token_fails_signature() {
        let manager = create_test_manager();
        let resource = ResourceId::new("localhost://Users/self/Documents/test.txt");
        let token = manager.grant(
            "test-capsule",
            resource.clone(),
            Action::Read,
            TokenConstraints::default(),
            None,
        );
        let mut value = serde_json::to_value(&token).unwrap();
        value["principal_did"] = "did:key:z6MkForged".into();
        let tampered = serde_json::from_value(value).unwrap();
        let result = manager
            .validate(&tampered, "test-capsule", Action::Read, &resource, None)
            .await;
        assert_eq!(result, Err(ValidationError::InvalidSignature));
        assert_eq!(CapabilityToken::CURRENT_VERSION, 2);
    }

    #[tokio::test]
    async fn changing_a_bound_principal_on_the_wire_invalidates_the_signature() {
        use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};

        let manager = create_test_manager();
        let person = "did:key:z6MkPersonBound";
        let resource = ResourceId::new(format!("localhost://Users/self/{person}"));
        let token = manager.grant_for_principal_did(
            person,
            Some(person.into()),
            resource.clone(),
            Action::Read,
            TokenConstraints::default(),
            None,
        );
        let encoded = token.to_base64().unwrap();
        let stored = CapabilityToken::from_base64(&encoded).unwrap();
        assert_eq!(stored.version(), 2);
        assert_eq!(stored.principal_did(), Some(person));
        manager
            .validate_for_principal(&stored, person, Some(person), Action::Read, &resource, None)
            .await
            .unwrap();

        // The last field is the principal, even when other fields contain the same text.
        let mut bytes = BASE64.decode(encoded).unwrap();
        assert!(bytes.ends_with(person.as_bytes()));
        *bytes.last_mut().unwrap() = b'X';
        let tampered = CapabilityToken::from_base64(&BASE64.encode(bytes)).unwrap();
        assert_eq!(tampered.principal_did(), Some("did:key:z6MkPersonBounX"));
        assert_eq!(
            manager
                .validate(&tampered, person, Action::Read, &resource, None)
                .await,
            Err(ValidationError::InvalidSignature)
        );
    }

    fn one_use() -> TokenConstraints {
        TokenConstraints {
            max_uses: Some(1),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn an_unbound_grant_requires_version_two_and_no_principal() {
        let manager = create_test_manager();
        let resource = ResourceId::new("localhost://Users/self/Shared folder: 📁");
        let token = manager.grant(
            "test-capsule",
            resource.clone(),
            Action::Read,
            one_use(),
            None,
        );
        let encoded = token.to_base64().unwrap();
        let stored = CapabilityToken::from_base64(&encoded).unwrap();
        assert_eq!(stored.version(), 2);
        assert_eq!(stored.principal_did(), None);
        let person = "did:key:z6MkPerson";
        assert_eq!(
            manager
                .validate_for_principal(
                    &stored,
                    "test-capsule",
                    Some(person),
                    Action::Read,
                    &resource,
                    None
                )
                .await,
            Err(ValidationError::WrongPrincipalDid {
                expected: Some(person.into()),
                got: None
            })
        );
        assert!(
            !manager
                .can_still_validate_for_principal(&stored, "test-capsule", Some(person))
                .await
        );
        assert_eq!(manager.store.get_use_count(stored.id()).await, 0);
        manager
            .validate(&stored, "test-capsule", Action::Read, &resource, None)
            .await
            .unwrap();
        assert_eq!(manager.store.get_use_count(stored.id()).await, 1);
    }

    #[tokio::test]
    async fn principal_binding_refuses_a_different_principal_without_spending_a_use() {
        let manager = create_test_manager();
        let resource = ResourceId::new("localhost://Users/self/Documents/test.txt");
        let person = "did:key:z6MkPerson";
        let other = "did:key:z6MkOther";
        let token = manager.grant_for_principal_did(
            "test-capsule",
            Some(person.to_string()),
            resource.clone(),
            Action::Read,
            one_use(),
            None,
        );
        assert_eq!(token.principal_did(), Some(person));
        let wrong = manager
            .validate_recurring_for_principal(
                &token,
                "test-capsule",
                RecurringPrincipal {
                    expected_principal_did: Some(other),
                    audit_success: false,
                },
                Action::Read,
                &resource,
                None,
            )
            .await;
        assert_eq!(
            wrong,
            Err(ValidationError::WrongPrincipalDid {
                expected: Some(other.to_string()),
                got: Some(person.to_string()),
            })
        );
        let unbound = manager
            .validate(&token, "test-capsule", Action::Read, &resource, None)
            .await;
        assert_eq!(
            unbound,
            Err(ValidationError::WrongPrincipalDid {
                expected: None,
                got: Some(person.to_string()),
            })
        );
        assert_eq!(manager.store.get_use_count(token.id()).await, 0);
        assert!(
            manager
                .can_still_validate_for_principal(&token, "test-capsule", Some(person))
                .await
        );
        assert!(
            !manager
                .can_still_validate_for_principal(&token, "test-capsule", None)
                .await
        );
        let audited = manager.audit_log().recent_events(100).iter().any(|event| {
            matches!(
                event,
                crate::primitives::audit::AuditEvent::SecurityWarning { details, .. }
                    if details.contains("wrong_principal_did")
            )
        });
        assert!(
            audited,
            "a wrong principal emits a validation-failure audit"
        );
        assert!(wrong.unwrap_err().to_string().contains("wrong principal"));

        manager
            .validate_for_principal(
                &token,
                "test-capsule",
                Some(person),
                Action::Read,
                &resource,
                None,
            )
            .await
            .expect("the matching principal may spend the one use");
        assert_eq!(manager.store.get_use_count(token.id()).await, 1);
    }

    #[tokio::test]
    async fn a_version_one_token_is_refused() {
        use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};

        let manager = create_test_manager();
        let caller = "test-capsule";
        let resource = ResourceId::new("localhost://Users/self/Documents/test.txt");
        let mut token = manager.grant(caller, resource.clone(), Action::Read, one_use(), None);
        token.version = 1;
        token.sign(manager.key_for_test());
        // The original bincode layout has no principal field.
        let encoded = BASE64.encode(
            bincode::serialize(&(
                token.version,
                token.id,
                &token.capsule,
                token.issuer,
                &token.resource,
                token.action,
                &token.constraints,
                token.issued_at,
                token.expiry,
                BASE64.encode(token.signature),
            ))
            .unwrap(),
        );
        let stored = CapabilityToken::from_base64(&encoded).unwrap();
        assert_eq!(stored.version(), 1);
        assert_eq!(stored.id(), token.id());
        assert!(stored.verify_signature(&manager.verifying_key));
        assert_eq!(stored.principal_did(), None);
        let other = Some("did:key:z6MkOther");
        let expected = ValidationError::InvalidVersion {
            expected: 2,
            got: 1,
        };
        assert_eq!(
            manager
                .validate(&stored, caller, Action::Read, &resource, None)
                .await,
            Err(expected.clone())
        );
        assert!(manager
            .audit_log()
            .recent_events(1)
            .iter()
            .any(|event| matches!(
                event, crate::primitives::audit::AuditEvent::SecurityWarning { details, .. }
                    if details.contains("invalid_version")
            )));
        assert_eq!(
            manager
                .validate_recurring(&stored, caller, Action::Read, &resource, None, false)
                .await,
            Err(expected.clone())
        );
        assert_eq!(
            manager
                .validate_for_principal(&stored, caller, other, Action::Read, &resource, None)
                .await,
            Err(expected.clone())
        );
        assert_eq!(
            manager
                .delegate(&stored, caller, "child", resource.clone(), None)
                .await
                .unwrap_err(),
            expected
        );
        assert!(!manager.can_still_validate(&stored).await);
        assert!(
            !manager
                .can_still_validate_for_principal(&stored, caller, None)
                .await
        );
        assert_eq!(manager.store.get_use_count(stored.id()).await, 0);

        assert_eq!(
            stored.to_bytes().unwrap_err(),
            "token serialization failed: expected version 2, got 1"
        );
        token.principal_did = Some("did:key:z6MkForged".into());
        assert!(!token.verify_signature(&manager.verifying_key));
        token.principal_did = None;
        token.version = 0;
        token.sign(manager.key_for_test());
        assert_eq!(
            manager
                .validate(&token, caller, Action::Read, &resource, None)
                .await,
            Err(ValidationError::InvalidVersion {
                expected: 2,
                got: 0
            })
        );
        assert_eq!(manager.store.get_use_count(token.id()).await, 0);
        manager
            .revoke(*stored.id(), "retire old grant")
            .await
            .unwrap();
        assert!(manager.store.is_token_revoked(token.id()).await);
    }

    /// A Home that starts again reads its key and its saved permission state. A
    /// permission for one use that was used before the stop is used up after it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_permission_for_one_use_stays_used_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let start = || async {
            let store = CapabilityStore::with_persistence(dir.path().join("capability_store"));
            CapabilityManager::load_or_generate(
                dir.path(),
                Arc::new(store.await.unwrap()),
                Arc::new(AuditLog::new()),
                Arc::new(MetricsManager::new()),
            )
            .unwrap()
        };
        let file = ResourceId::new("localhost://Local/a.md");
        let limited = |uses| TokenConstraints::new(0, false, None, Some(uses));
        let before = start().await;
        let once = before.grant("app", file.clone(), Action::Read, limited(1), None);
        let twice = before.grant("app", file.clone(), Action::Read, limited(2), None);
        for token in [&once, &twice] {
            before
                .validate(token, "app", Action::Read, &file, None)
                .await
                .unwrap();
        }
        let after = start().await;
        assert!(!after.can_still_validate(&once).await);
        let refused = after.validate(&once, "app", Action::Read, &file, None);
        assert_eq!(
            refused.await,
            Err(ValidationError::UseLimitExceeded { current: 1, max: 1 })
        );
        assert!(after.can_still_validate(&twice).await);
        after
            .validate(&twice, "app", Action::Read, &file, None)
            .await
            .unwrap();
        assert!(!after.can_still_validate(&twice).await);

        // Another process with the same store takes a right back. The next use
        // here is refused as that.
        let ended = after.grant("app", file.clone(), Action::Read, limited(2), None);
        let another = start().await;
        another.revoke(*ended.id(), "taken back").await.unwrap();
        let refused = after.validate(&ended, "app", Action::Read, &file, None);
        assert_eq!(refused.await, Err(ValidationError::TokenRevoked));
        assert!(!after.can_still_validate(&ended).await);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_use_count_persistence_failure_reports_persistence_failed_not_use_limit() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(CapabilityStore::with_persistence(dir.path()).await.unwrap());
        let audit = Arc::new(AuditLog::new());
        let manager =
            CapabilityManager::new(store, Arc::clone(&audit), Arc::new(MetricsManager::new()));
        let resource = ResourceId::new("elastos://did/1");
        let token = manager.grant(
            "cap-persist",
            resource.clone(),
            Action::Read,
            TokenConstraints::new(0, false, None, Some(1)),
            None,
        );
        fs::create_dir(dir.path().join("use_counts")).unwrap();
        let err = manager
            .validate(&token, "cap-persist", Action::Read, &resource, None)
            .await
            .unwrap_err();
        assert!(
            matches!(err, ValidationError::PersistenceFailed(_)),
            "expected PersistenceFailed, got {err:?}"
        );
        assert!(audit.recent_events(8).iter().any(|event| matches!(
            event,
            crate::primitives::audit::AuditEvent::SecurityWarning { details, .. }
                if details.contains("use_count_persistence_failed")
        )));
    }

    /// A revoke-all ends every token by its epoch and then begins the lists of ended
    /// tokens anew. A check that is under way meanwhile brings none of them back.
    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn a_revoke_all_during_a_check_brings_no_ended_token_back() {
        let file = ResourceId::new("localhost://Local/a.md");
        // How often it may be used, and whether it was used or taken back before.
        for (max_uses, used, taken_back) in [
            (Some(1), true, false),
            (Some(2), false, true),
            (None, false, true),
            (Some(2), false, false),
        ] {
            let mut stops = [0, 0];
            for (asks, free_locks) in [0, 1]
                .into_iter()
                .flat_map(|asks| (0..6).map(move |n| (asks, n)))
            {
                let case =
                    format!("{max_uses:?}, used {used}, taken back {taken_back}, {free_locks}");
                let dir = tempfile::tempdir().unwrap();
                let store = Arc::new(CapabilityStore::with_persistence(dir.path()).await.unwrap());
                let (audit, metrics) = (Arc::new(AuditLog::new()), Arc::new(MetricsManager::new()));
                let manager = CapabilityManager::new(Arc::clone(&store), audit, metrics);
                let limits = TokenConstraints::new(0, false, None, max_uses);
                let token = manager.grant("app", file.clone(), Action::Read, limits, None);
                let check = || manager.validate(&token, "app", Action::Read, &file, None);
                if used {
                    check().await.unwrap();
                }
                if taken_back {
                    manager.revoke(*token.id(), "taken back").await.unwrap();
                }
                let ended = used || taken_back;
                // Tokio stops a task after 128 locks, also at one that is free. So the
                // check stops at its own lock number `free_locks`, and no other holds it.
                tokio::task::yield_now().await;
                for _ in free_locks..128 {
                    store.get_use_count(&TokenId([0; 16])).await;
                }
                let mut passes = std::pin::pin!(async {
                    match asks {
                        0 => check().await.is_ok(),
                        _ => manager.can_still_validate(&token).await,
                    }
                });
                let first = std::future::poll_fn(|cx| {
                    std::task::Poll::Ready(std::future::Future::poll(passes.as_mut(), cx))
                });
                let first = first.await;
                assert_eq!(manager.revoke_all("test").unwrap(), 1);
                let passed = match first {
                    std::task::Poll::Ready(passed) => passed && ended,
                    std::task::Poll::Pending => {
                        stops[asks] += 1;
                        passes.await
                    }
                };
                assert!(!passed, "{case}, asks {asks}");
                assert_eq!(check().await, Err(ValidationError::TokenRevoked), "{case}");
            }
            assert!(stops.iter().all(|stops| *stops > 0), "{stops:?}");
        }
    }
}
