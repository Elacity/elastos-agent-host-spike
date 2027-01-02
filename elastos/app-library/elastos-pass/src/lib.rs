//! The pass of a paid app, checked by the app itself.
//!
//! Home lets a paid app start only for a person who holds its pass. The app
//! does not have to believe that: it sends Home a challenge of its own, and
//! Home signs what it found over exactly that challenge. A copy of the app in a
//! program that is no Home of this person gets no such answer.

use elastos_capsule_os::{Bus, HostError};
use elastos_common::access_proof::{verify, AccessProof, AccessProofChallenge};

/// The longest life the app accepts for a proof. A proof that lasts longer
/// could be kept and shown again.
const MAX_SECONDS: u64 = 60;

/// The item that opens this app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pass {
    item: String,
}

impl Pass {
    /// Read it from the app's own `capsule.json`, which is part of the built app:
    /// `Pass::of(include_str!("../capsule.json"))`. So the app and Home look for
    /// the same item, and nobody can change it without the publisher's key.
    pub fn of(manifest: &str) -> Result<Self, HostError> {
        let unnamed =
            || HostError::Invalid("capsule.json names no item that opens this app".into());
        let manifest: serde_json::Value = serde_json::from_str(manifest).map_err(|_| unnamed())?;
        let part = |name: &str| {
            let text = manifest["access"][name].as_str();
            text.filter(|text| !text.is_empty() && !text.contains(':'))
        };
        let (chain, contract, item) = part("chain")
            .zip(part("contract"))
            .zip(part("item_id"))
            .map(|((chain, contract), item)| (chain, contract, item))
            .ok_or_else(unnamed)?;
        // Match the spelling that Home reads from the same manifest.
        let contract = match contract.strip_prefix("0x") {
            Some(hex) => format!("0x{}", hex.to_ascii_lowercase()),
            None => contract.to_owned(),
        };
        let item = format!("{chain}:{contract}:{item}");
        Ok(Self { item })
    }

    /// Whether the person of this start holds the pass now. `Ok` only when Home
    /// signed so a moment ago, for this app, this start and this question. An
    /// error says why, in words for the person.
    pub async fn check<B: Bus>(&self, home: &mut B) -> Result<(), HostError> {
        let who = home.identity_context();
        let (Some(signer), Some(_)) = (who.device, who.principal) else {
            return Err(HostError::Denied("nobody is signed in".into()));
        };
        let holder = home.pass_holder();
        let nonce = home.random_fill(32);
        let answer = home.pass_proof(&nonce).await?;
        // Home's own second of the check. The app's clock counts only its sleeps.
        let now = answer.checked_at;
        if answer.expires_at > now.saturating_add(MAX_SECONDS) {
            return Err(HostError::Invalid("the proof lasts too long".into()));
        }
        let proof = AccessProof {
            item_id: answer.item_id,
            holder_did: answer.holder,
            block: answer.block,
            session: answer.session,
            expires_at: answer.expires_at,
            signer_did: answer.signer_did,
            nonce: answer.nonce,
        };
        let challenge = AccessProofChallenge {
            trusted_signer_dids: &[&signer],
            expected_item_id: &self.item,
            expected_holder_did: &holder,
            expected_session: &who.session,
            expected_nonce: &nonce,
            now_unix_secs: now,
        };
        verify(&proof, &answer.signature, &challenge)
            .map_err(|error| HostError::Denied(error.to_string()))
    }
}
