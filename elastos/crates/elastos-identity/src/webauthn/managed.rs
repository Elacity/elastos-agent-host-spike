//! Credential operations for a Runtime that has already admitted an installation.
use super::{IdentityManager, IdentityStore, RegistrationCandidate, StoredCredential};
use crate::store::GuestCredentialHistory;
use anyhow::Result;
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
