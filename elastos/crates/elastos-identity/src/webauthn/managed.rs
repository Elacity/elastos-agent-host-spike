//! Credential operations for a Runtime that has already admitted an installation.
use super::{IdentityManager, IdentityStore, RegistrationCandidate, StoredCredential};
use crate::store::GuestCredentialHistory;
use anyhow::{Context, Result};
use std::path::Path;

pub struct ManagedCredentials(IdentityManager);

pub struct CredentialStatus {
    pub registered: bool,
    pub has_history: bool,
}

impl ManagedCredentials {
    pub fn open(root: &Path, did: &str) -> Result<Self> {
        IdentityManager::from_store(IdentityStore::existing(root, did)?).map(Self)
    }

    pub fn status(&mut self) -> Result<CredentialStatus> {
        self.0.reload_credentials()?;
        Ok(CredentialStatus {
            registered: self.0.status().registered,
            has_history: self.0.has_credential_history(),
        })
    }

    pub fn credentials(&mut self) -> Result<Vec<StoredCredential>> {
        self.0.reload_credentials()?;
        Ok(self.0.credentials())
    }

    /// Runtime supplies the exact key from a committed Auth revocation.
    /// The counter can advance independently of the key binding.
    pub fn remove_revoked(&mut self, id: &str, rp_id: &str, public_key: &str) -> Result<()> {
        let matches_id = |c: &StoredCredential| c.credential_id == id;
        let was_present = self
            .0
            .store
            .data()
            .is_some_and(|d| d.credentials.iter().any(matches_id));
        self.0.reload_credentials()?;
        let data = self.0.store.data().context("credential history missing")?;
        let Some(current) = data.credentials.iter().find(|c| matches_id(c)) else {
            // Invalidate pending work if another writer removed the key.
            // A repeated acknowledgement leaves newer challenges alone.
            if was_present {
                self.0.challenges.clear();
            }
            return Ok(());
        };
        anyhow::ensure!(
            current.rp_id == rp_id && current.public_key == public_key,
            "revoked credential binding changed"
        );
        // The existing removal clears challenges and checks the reloaded
        // digest under the identity lock before replacing the file.
        self.0.revoke_credential(id)?;
        Ok(())
    }

    // Local to Runtime. Auth owns admission and the saved candidate. The
    // existing commit methods reload under the lock and reconcile retries.
    pub fn persist_enrollment_candidate(
        &mut self,
        candidate: &RegistrationCandidate,
    ) -> Result<String> {
        self.0.persist_enrollment_candidate(candidate)
    }

    pub fn guest_credential_history(&mut self) -> Result<GuestCredentialHistory> {
        self.0.reload_credentials()?;
        self.0.guest_credential_history()
    }

    pub fn persist_guest_candidate(
        &mut self,
        candidate: &RegistrationCandidate,
        history: &GuestCredentialHistory,
    ) -> Result<StoredCredential> {
        self.0.persist_guest_candidate(candidate, history)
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
