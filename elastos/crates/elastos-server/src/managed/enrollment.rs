//! One Runtime credential stream owns all pending enrollment handles.
//! Only the Auth writer can admit or resume a record, under its existing locks.
use anyhow::{ensure, Context, Result};
use elastos_identity::store::GuestCredentialHistory;
use elastos_identity::webauthn::{
    managed::{ManagedCredentials, RegistrationScope},
    RegistrationCandidate, CHALLENGE_EXPIRY, MAX_GUIDED_REGISTRATION_CHALLENGES,
};
use elastos_identity::{RegistrationResponse, StoredCredential};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::Path, time::Instant};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Purpose {
    FirstOwner,
    Guest,
    Ordinary,
    AddKey {
        principal: String,
        session: String,
        proof: String,
    },
    Recovery,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Enrollment {
    pub scope: RegistrationScope,
    pub purpose: Purpose,
    /// Auth recomputes this digest from the verified claimant and exact intent.
    pub binding: [u8; 32],
}

impl Enrollment {
    fn digest(&self) -> Result<[u8; 32]> {
        Ok(Sha256::digest(serde_json::to_vec(self)?).into())
    }
}

#[derive(Clone, Copy, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handle([u8; 32]);

/// Runtime's part of the verified Auth record. Never a credential channel message.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Verified {
    did: String,
    request: Enrollment,
    response: [u8; 32],
    candidate: RegistrationCandidate,
    history: Option<GuestCredentialHistory>,
}

impl Verified {
    pub fn candidate(&self) -> &RegistrationCandidate {
        &self.candidate
    }
}

pub struct Enrollments {
    pub(super) store: ManagedCredentials,
    did: String,
    pending: HashMap<Handle, (Instant, Verified)>,
}

impl Enrollments {
    pub fn open(root: &Path, did: &str) -> Result<Self> {
        Ok(Self::from_store(ManagedCredentials::open(root, did)?, did))
    }

    pub(super) fn from_store(store: ManagedCredentials, did: &str) -> Self {
        Self {
            store,
            did: did.into(),
            pending: HashMap::new(),
        }
    }

    pub fn begin(&mut self, request: &Enrollment) -> Result<String> {
        self.pending
            .retain(|_, (time, _)| time.elapsed() < CHALLENGE_EXPIRY);
        ensure!(
            !self
                .pending
                .values()
                .any(|(_, v)| v.request.scope.ceremony == request.scope.ceremony),
            "candidate pending"
        );
        self.store
            .begin_enrollment(&request.scope, request.digest()?)
    }

    pub fn cancel(&mut self, request: &Enrollment) -> Result<()> {
        let count = self.pending.len();
        self.pending.retain(|_, (_, v)| &v.request != request);
        if self.pending.len() < count {
            return Ok(());
        }
        self.store
            .cancel_enrollment(&request.scope, request.digest()?)
    }

    pub fn verify(&mut self, request: Enrollment, reply: &RegistrationResponse) -> Result<Handle> {
        let (created, candidate, history) = self.store.take_enrollment(
            &request.scope,
            request.digest()?,
            reply,
            matches!(request.purpose, Purpose::Guest | Purpose::Ordinary),
        )?;
        ensure!(
            history.is_none() == (request.purpose == Purpose::FirstOwner),
            "unexpected credential history"
        );
        self.pending
            .retain(|_, (time, _)| time.elapsed() < CHALLENGE_EXPIRY);
        ensure!(
            self.pending.len() < MAX_GUIDED_REGISTRATION_CHALLENGES,
            "too many pending candidates"
        );
        let handle = Handle(rand::random());
        let verified = Verified {
            did: self.did.clone(),
            request,
            response: Sha256::digest(serde_json::to_vec(reply)?).into(),
            candidate,
            history,
        };
        self.pending.insert(handle, (created, verified));
        Ok(handle)
    }

    /// Called locally by Auth. A failed admission consumes the handle without a credential effect.
    pub fn admit(
        &mut self,
        handle: Handle,
        expected: &Enrollment,
        response: [u8; 32],
        save: impl FnOnce(&Verified) -> Result<()>,
    ) -> Result<StoredCredential> {
        let (time, record) = self.pending.remove(&handle).context("unknown enrollment")?;
        ensure!(
            time.elapsed() < CHALLENGE_EXPIRY
                && &record.request == expected
                && record.response == response,
            "enrollment changed or expired"
        );
        save(&record)?;
        self.resume(&record, expected, Some(response))
    }

    /// Auth supplies only a verified, durably saved record. Auth handles consumed grants.
    pub fn resume(
        &mut self,
        saved: &Verified,
        expected: &Enrollment,
        response: Option<[u8; 32]>,
    ) -> Result<StoredCredential> {
        ensure!(
            saved.did == self.did
                && &saved.request == expected
                && (response == Some(saved.response)
                    || (response.is_none() && expected.purpose == Purpose::FirstOwner)),
            "enrollment record mismatch"
        );
        let candidate = &saved.candidate;
        match (&expected.purpose, &saved.history) {
            (Purpose::FirstOwner, None) => self.store.commit_owner(candidate),
            (Purpose::FirstOwner, _) | (_, None) => anyhow::bail!("invalid enrollment history"),
            (_, Some(history)) => self.store.persist_guest_candidate(candidate, history),
        }
    }
}
