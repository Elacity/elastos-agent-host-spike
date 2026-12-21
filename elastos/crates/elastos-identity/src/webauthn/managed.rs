//! Credential operations for a Runtime that has already admitted an installation.
use super::RegistrationResponse;
use super::{IdentityManager, IdentityStore, RegistrationCandidate, StoredCredential};
use crate::store::GuestCredentialHistory;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::Instant;

pub struct ManagedCredentials(IdentityManager);

pub struct CredentialStatus {
    pub registered: bool,
    pub has_history: bool,
}

/// The server test owns a fresh worker for the duration of this check.
/// The challenge stays local to that worker, outside the credential protocol.
#[cfg(feature = "test-hooks")]
pub fn check_revocation_challenge(
    root: &Path,
    did: &str,
    rp_id: &str,
    serve: impl FnOnce(ManagedCredentials) -> Result<ManagedCredentials>,
) -> Result<()> {
    let mut store = ManagedCredentials::open(root, did)?;
    store.0.begin_authentication("before-revoke", rp_id)?;
    assert!(store.0.challenges.contains_key("before-revoke"));
    let mut store = serve(store)?;
    assert!(
        !store.0.cancel_challenge("before-revoke"),
        "the challenge issued before revocation was still pending"
    );
    Ok(())
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistrationScope {
    pub ceremony: String,
    pub rp_id: String,
    pub origin: String,
}

/// A public comparison result. Only Runtime holds the candidate for persistence.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistrationFacts {
    pub credential_id: String,
    pub rp_id: String,
    pub origin: String,
    pub user_verified: bool,
    pub sign_count: u32,
    pub key_digest: [u8; 32],
}

impl From<RegistrationCandidate> for RegistrationFacts {
    fn from(candidate: RegistrationCandidate) -> Self {
        let key = candidate.credential;
        Self {
            credential_id: key.credential_id,
            rp_id: key.rp_id,
            origin: candidate.origin,
            user_verified: candidate.user_verified,
            sign_count: key.sign_count,
            key_digest: Sha256::digest(key.public_key.as_bytes()).into(),
        }
    }
}

impl ManagedCredentials {
    // from_store loads the persisted removal generation before any challenge can start.
    pub fn open(root: &Path, did: &str) -> Result<Self> {
        IdentityManager::from_store(IdentityStore::existing(root, did)?).map(Self)
    }

    // Every read and write can observe another writer's removal. Invalidate
    // challenges when we first see it, even if a status poll gets there first.
    fn with_store<T>(
        &mut self,
        operation: impl FnOnce(&mut IdentityManager) -> Result<T>,
    ) -> Result<T> {
        let generation = self.0.store.removal_generation();
        let result = operation(&mut self.0);
        if generation != self.0.store.removal_generation() {
            self.0.challenges.clear();
        }
        result
    }

    pub fn status(&mut self) -> Result<CredentialStatus> {
        self.with_store(IdentityManager::reload_credentials)?;
        Ok(CredentialStatus {
            registered: self.0.status().registered,
            has_history: self.0.has_credential_history(),
        })
    }

    pub fn credentials(&mut self) -> Result<Vec<StoredCredential>> {
        self.with_store(IdentityManager::reload_credentials)?;
        Ok(self.0.credentials())
    }

    pub fn registration_challenge(&mut self, scope: &RegistrationScope) -> Result<String> {
        self.status()?;
        let options =
            self.0
                .begin_principal_registration(&scope.ceremony, &scope.rp_id, &scope.origin)?;
        Ok(options.public_key.challenge)
    }

    pub fn verify_registration(
        &mut self,
        scope: &RegistrationScope,
        response: &RegistrationResponse,
    ) -> Result<RegistrationFacts> {
        if let Err(error) = self.status() {
            self.0.cancel_challenge(&scope.ceremony);
            return Err(error);
        }
        self.0
            .take_registration_candidate(&scope.ceremony, response, &scope.rp_id, &scope.origin)
            .map(Into::into)
    }

    pub fn begin_enrollment(
        &mut self,
        scope: &RegistrationScope,
        binding: [u8; 32],
    ) -> Result<String> {
        self.status()?;
        let options = self.0.begin_bound_principal_registration(
            &scope.ceremony,
            &scope.rp_id,
            &scope.origin,
            binding,
        )?;
        Ok(options.public_key.challenge)
    }

    pub fn cancel_enrollment(
        &mut self,
        scope: &RegistrationScope,
        binding: [u8; 32],
    ) -> Result<()> {
        let pending = self
            .0
            .challenges
            .get(&scope.ceremony)
            .context("missing enrollment")?;
        ensure!(
            pending.registration_binding == Some(binding),
            "wrong enrollment"
        );
        self.0.cancel_challenge(&scope.ceremony);
        Ok(())
    }

    pub fn take_enrollment(
        &mut self,
        scope: &RegistrationScope,
        binding: [u8; 32],
        reply: &RegistrationResponse,
        require_new: bool,
    ) -> Result<(
        Instant,
        RegistrationCandidate,
        Option<GuestCredentialHistory>,
    )> {
        let id = &scope.ceremony;
        let created = self
            .0
            .challenges
            .get(id)
            .context("missing enrollment")?
            .created;
        // Exclusive access covers verification and retirement, including errors.
        let result = self.status().and_then(|_| {
            self.0
                .verify_bound_registration(id, reply, &scope.rp_id, &scope.origin, binding)
        });
        self.0.cancel_challenge(id);
        let candidate = result?;
        if require_new {
            ensure!(
                !self
                    .0
                    .credentials()
                    .iter()
                    .any(|key| key.credential_id == candidate.credential.credential_id),
                "credential already registered"
            );
        }
        let history = self
            .0
            .has_credential_history()
            .then(|| self.0.guest_credential_history())
            .transpose()?;
        Ok((created, candidate, history))
    }

    // Return the counter from the same locked snapshot, including a resumed owner.
    pub fn commit_owner(&mut self, candidate: &RegistrationCandidate) -> Result<StoredCredential> {
        self.persist_enrollment_candidate(candidate)?;
        self.0
            .credentials()
            .pop()
            .context("missing owner credential")
    }

    /// Runtime supplies the exact key from a committed Auth revocation.
    /// The counter can advance independently of the key binding.
    pub fn remove_revoked(&mut self, id: &str, rp_id: &str, public_key: &str) -> Result<()> {
        self.with_store(|manager| manager.store.remove_revoked(id, rp_id, public_key))
    }

    // Local to Runtime. Auth owns admission and the saved candidate. The
    // existing commit methods reload under the lock and reconcile retries.
    pub fn persist_enrollment_candidate(
        &mut self,
        candidate: &RegistrationCandidate,
    ) -> Result<String> {
        self.with_store(|manager| manager.persist_enrollment_candidate(candidate))
    }

    pub fn guest_credential_history(&mut self) -> Result<GuestCredentialHistory> {
        self.with_store(IdentityManager::reload_credentials)?;
        self.0.guest_credential_history()
    }

    pub fn persist_guest_candidate(
        &mut self,
        candidate: &RegistrationCandidate,
        history: &GuestCredentialHistory,
    ) -> Result<StoredCredential> {
        self.with_store(|manager| manager.persist_guest_candidate(candidate, history))
    }
}

#[cfg(all(test, unix))]
#[test]
fn managed_removal_invalidates_pending_challenges_once() {
    let root = tempfile::tempdir().unwrap();
    let (_, did) = crate::load_or_create_did(root.path()).unwrap();
    let mut writer = IdentityStore::new(root.path()).unwrap();
    let key = StoredCredential {
        credential_id: "target".into(),
        public_key: "target-key".into(),
        rp_id: "localhost".into(),
        sign_count: 1,
    };
    writer.add_credential(key.clone());
    writer.save().unwrap();
    let mut manager = ManagedCredentials::open(root.path(), &did).unwrap();
    manager
        .0
        .begin_authentication("before", &key.rp_id)
        .unwrap();
    assert!(manager.0.challenges.contains_key("before"));
    writer.add_credential(StoredCredential {
        credential_id: "added".into(),
        public_key: "added-key".into(),
        ..key.clone()
    });
    writer.save().unwrap();
    let remove = |manager: &mut ManagedCredentials| {
        manager.remove_revoked(&key.credential_id, &key.rp_id, &key.public_key)
    };
    remove(&mut manager).unwrap();
    assert!(!manager.0.cancel_challenge("before"));
    manager.0.begin_authentication("after", &key.rp_id).unwrap();
    remove(&mut manager).unwrap();
    assert!(manager.0.cancel_challenge("after"));
}

#[cfg(all(test, unix))]
#[test]
fn managed_removal_excludes_a_second_writer_between_reload_and_save() {
    let root = tempfile::tempdir().unwrap();
    let (_, did) = crate::load_or_create_did(root.path()).unwrap();
    let mut writer = IdentityStore::new(root.path()).unwrap();
    writer.add_credential(StoredCredential {
        credential_id: "target".into(),
        public_key: "key".into(),
        rp_id: "localhost".into(),
        sign_count: 1,
    });
    writer.save().unwrap();
    let mut manager = ManagedCredentials::open(root.path(), &did).unwrap();
    manager.0.store.before_remove = Some(|path| {
        let other = std::fs::File::options()
            .read(true)
            .write(true)
            .open(path.with_file_name("identity.lock"))
            .unwrap();
        assert!(
            matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)),
            "another writer acquired identity.lock after reload"
        );
    });
    manager
        .remove_revoked("target", "localhost", "key")
        .unwrap();
    assert!(manager.0.store.before_remove.is_none());
    writer.load().unwrap();
    assert!(!writer.is_registered());
}

#[cfg(all(test, unix))]
#[test]
fn managed_removal_observed_by_a_read_invalidates_older_challenges_only() {
    for status in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let (_, did) = crate::load_or_create_did(root.path()).unwrap();
        let mut writer = IdentityStore::new(root.path()).unwrap();
        for id in ["target", "other"] {
            writer.add_credential(StoredCredential {
                credential_id: id.into(),
                public_key: id.into(),
                rp_id: "localhost".into(),
                sign_count: 1,
            });
        }
        writer.save().unwrap();
        let mut manager = ManagedCredentials::open(root.path(), &did).unwrap();
        manager
            .0
            .begin_authentication("before", "localhost")
            .unwrap();
        assert!(writer.remove_credential("target"));
        writer.save().unwrap();
        if status {
            assert!(manager.status().unwrap().registered);
        } else {
            assert_eq!(manager.credentials().unwrap().len(), 1);
        }
        assert!(!manager.0.challenges.contains_key("before"));

        // A new stream can issue a challenge before its first status or list request.
        let mut fresh = ManagedCredentials::open(root.path(), &did).unwrap();
        assert_eq!(fresh.0.store.removal_generation(), Some(1));
        fresh.0.begin_authentication("fresh", "localhost").unwrap();
        if status {
            assert!(fresh.status().unwrap().registered);
        } else {
            assert_eq!(fresh.credentials().unwrap().len(), 1);
        }
        assert!(fresh.0.cancel_challenge("fresh"));

        manager
            .0
            .begin_authentication("after", "localhost")
            .unwrap();
        manager
            .remove_revoked("target", "localhost", "target")
            .unwrap();
        assert!(manager.0.cancel_challenge("after"));
    }
}
