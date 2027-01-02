use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, Weak};

use axum::http::StatusCode;
use elastos_wallet_contract::{
    PublicNetwork, ValidatedChainOutcomeBindingV1, ValidatedChainOutcomeV1,
    VALIDATED_CHAIN_OUTCOME_SCHEMA,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;

use super::super::*;
pub(super) use super::store_validation::*;
use super::{
    reconcile::site_payment_in_any_window, site_payment_id, RuntimeTransactionRequest,
    BROWSER_TRANSACTION_SOURCE, NATIVE_TRANSACTION_SOURCE, TRANSACTION_EFFECT_CANNOT_LAND,
};

pub(super) const TRANSACTION_EFFECT_STORE_SCHEMA: &str =
    "elastos.runtime.transaction-effect-store/v2";
pub(super) const LEGACY_TRANSACTION_EFFECT_STORE_SCHEMA: &str =
    "elastos.runtime.transaction-effect-store/v1";
pub(super) const TRANSACTION_EFFECT_SCHEMA: &str = "elastos.runtime.transaction-effect/v1";
pub(super) const TRANSACTION_EFFECT_STORE_RELATIVE_PATH: &str =
    ".AppData/ElastOS/Runtime/transaction-effects-v2.json";
pub(super) const LEGACY_TRANSACTION_EFFECT_STORE_RELATIVE_PATH: &str =
    ".AppData/ElastOS/Runtime/transaction-effects.json";
/// Payments that left the list although another wallet may have sent them: a
/// site's by what it asked for, with and without its window, others by id. Nothing
/// leaves this file. It is a file of its own because an earlier Home, which the
/// owner can go back to, refuses a list with a field it does not know.
pub(super) const MAYBE_SENT_RELATIVE_PATH: &str =
    ".AppData/ElastOS/Runtime/transaction-effects-maybe-sent.json";
/// Which payments of sites were sent and then left the list. Files of their
/// own, for the same reason. The second one is written while the first cannot
/// be read.
pub(super) const SENT_SITE_PAYMENTS_RELATIVE_PATHS: [&str; 2] = [
    ".AppData/ElastOS/Runtime/sent-site-payments.json",
    ".AppData/ElastOS/Runtime/sent-site-payments-2.json",
];
pub(super) const EXTERNAL_TRANSACTION_OBSERVATION_SCHEMA: &str =
    "elastos.chain.protected-content-transaction-observation/v1";
pub(super) const EXTERNAL_FEE_REPLACEMENT_SCHEMA: &str =
    "elastos.chain.protected-content-fee-replacement/v1";
pub(super) const NONCE_SPENT_RESPONSE_SCHEMA: &str =
    "elastos.chain.protected-content-nonce-spent/v1";

pub(super) const MAX_TRANSACTION_EFFECTS: usize = 128;
const MAX_WAITING_SITE_PAYMENTS: usize = 10;
const MAX_WAITING_WINDOW_PAYMENTS: usize = 20;
pub(super) const MAX_TRANSACTION_EFFECT_STORE_BYTES: usize = 8 * 1024 * 1024;
/// More than one payment takes with all its records.
const TRANSACTION_EFFECT_ROOM_BYTES: usize = 1024 * 1024;
pub(super) const MAX_TRANSACTION_INTENT_BYTES: usize = 32 * 1024;
pub(super) const MAX_SIGNED_TRANSACTION_BYTES: usize = 256 * 1024;
pub(super) const MAX_TRANSACTION_RECEIPT_BYTES: usize = 128 * 1024;

type TransactionEffectLockKey = (PathBuf, String);
type TransactionEffectLockMap = HashMap<TransactionEffectLockKey, Weak<Mutex<()>>>;

static TRANSACTION_EFFECT_LOCKS: OnceLock<Mutex<TransactionEffectLockMap>> = OnceLock::new();

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(in crate::api::gateway) struct TransactionAuthorityBinding {
    pub(super) principal_id: String,
    pub(super) session_id: String,
    #[serde(default)]
    pub(super) proof_binding_id: Option<String>,
    pub(super) grant_id: String,
    pub(super) actor: String,
    pub(super) launch_id: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(in crate::api::gateway) enum TransactionEffectState {
    Prepared,
    ApprovalPending,
    Signed,
    BroadcastInFlight,
    ReceiptConfirmed,
    CompletionPending,
    Complete,
    Indeterminate,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(in crate::api::gateway) enum RuntimeTransactionWalletBinding {
    ManagedSigned {
        signed_transaction_sha256: String,
    },
    ExternalConnector {
        connector_id: String,
        originating_address: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(in crate::api::gateway) struct ExternalFeeRecovery {
    /// Original corroborated transaction observation when RPCs observed it
    /// before replacement; `None` when the original was replaced/dropped first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) original: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) replacement: Option<Value>,
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in crate::api::gateway) struct RuntimeTransactionEffect {
    pub(super) schema: String,
    pub(super) effect_id: String,
    pub(super) source: String,
    pub(super) authority: TransactionAuthorityBinding,
    pub(super) request_sha256: String,
    pub(super) request_binding: Value,
    pub(super) approval_request_id: String,
    pub(super) wallet_request_sha256: String,
    pub(super) approval_expires_at: u64,
    pub(super) approval_reason: String,
    pub(super) account_id: String,
    pub(super) address: String,
    pub(super) chain_namespace: String,
    pub(super) network: String,
    pub(super) intent: Value,
    pub(super) state: TransactionEffectState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) approval_snapshot: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) signed_transaction: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) wallet_binding: Option<RuntimeTransactionWalletBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) wallet_transaction_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) signed_result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) receipt: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) external_fee_recovery: Option<ExternalFeeRecovery>,
    #[serde(default)]
    pub(super) requested_audit_completed: bool,
    #[serde(default)]
    pub(super) projection_completed: bool,
    #[serde(default)]
    pub(super) completion_audit_completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) completion_error: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub(super) finalized_creator_revert: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub(super) stale_nonce_retired: bool,
    pub(super) created_at: u64,
    pub(super) updated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in crate::api::gateway) struct RuntimeTransactionEffectStore {
    pub(super) schema: String,
    pub(super) principal_id: String,
    #[serde(default)]
    pub(super) effects: Vec<RuntimeTransactionEffect>,
    /// What left `effects` although it may have been sent. Each save notes it.
    #[serde(skip)]
    pub(super) maybe_sent: BTreeSet<String>,
    /// Payments of sites that were sent and left `effects` while the lists of
    /// two versions were joined. Each save notes them too.
    #[serde(skip)]
    pub(super) sent_sites: Vec<String>,
}

/// Read-only legacy V1 decoder used strictly to upgrade pre-2.1.0-rc.3 stores
/// into `transaction-effects-v2.json` without mutating the v1 file on disk.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyRuntimeTransactionEffect {
    schema: String,
    effect_id: String,
    source: String,
    authority: TransactionAuthorityBinding,
    request_sha256: String,
    request_binding: Value,
    approval_request_id: String,
    wallet_request_sha256: String,
    approval_expires_at: u64,
    approval_reason: String,
    account_id: String,
    address: String,
    chain_namespace: String,
    network: String,
    intent: Value,
    state: TransactionEffectState,
    #[serde(default)]
    approval_snapshot: Option<Value>,
    #[serde(default)]
    signed_transaction: Option<String>,
    #[serde(default)]
    wallet_binding: Option<RuntimeTransactionWalletBinding>,
    #[serde(default)]
    wallet_transaction_hash: Option<String>,
    #[serde(default)]
    signed_result: Option<Value>,
    #[serde(default)]
    receipt: Option<Value>,
    #[serde(default)]
    requested_audit_completed: bool,
    #[serde(default)]
    projection_completed: bool,
    #[serde(default)]
    completion_audit_completed: bool,
    #[serde(default)]
    completion_error: Option<String>,
    created_at: u64,
    updated_at: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyRuntimeTransactionEffectStore {
    schema: String,
    principal_id: String,
    effects: Vec<LegacyRuntimeTransactionEffect>,
}

impl From<LegacyRuntimeTransactionEffect> for RuntimeTransactionEffect {
    fn from(legacy: LegacyRuntimeTransactionEffect) -> Self {
        // An earlier 3.0 kept this verdict in words.
        let stale_nonce_retired = legacy.state == TransactionEffectState::Indeterminate
            && legacy.completion_error.as_deref() == Some(TRANSACTION_EFFECT_CANNOT_LAND);
        Self {
            schema: legacy.schema,
            effect_id: legacy.effect_id,
            source: legacy.source,
            authority: legacy.authority,
            request_sha256: legacy.request_sha256,
            request_binding: legacy.request_binding,
            approval_request_id: legacy.approval_request_id,
            wallet_request_sha256: legacy.wallet_request_sha256,
            approval_expires_at: legacy.approval_expires_at,
            approval_reason: legacy.approval_reason,
            account_id: legacy.account_id,
            address: legacy.address,
            chain_namespace: legacy.chain_namespace,
            network: legacy.network,
            intent: legacy.intent,
            state: legacy.state,
            approval_snapshot: legacy.approval_snapshot,
            signed_transaction: legacy.signed_transaction,
            wallet_binding: legacy.wallet_binding,
            wallet_transaction_hash: legacy.wallet_transaction_hash,
            signed_result: legacy.signed_result,
            receipt: legacy.receipt,
            external_fee_recovery: None,
            requested_audit_completed: legacy.requested_audit_completed,
            projection_completed: legacy.projection_completed,
            completion_audit_completed: legacy.completion_audit_completed,
            completion_error: legacy.completion_error,
            finalized_creator_revert: false,
            stale_nonce_retired,
            created_at: legacy.created_at,
            updated_at: legacy.updated_at,
        }
    }
}

impl RuntimeTransactionEffectStore {
    pub(super) fn empty(principal_id: &str) -> Self {
        Self {
            schema: TRANSACTION_EFFECT_STORE_SCHEMA.to_string(),
            principal_id: principal_id.to_string(),
            effects: Vec::new(),
            maybe_sent: BTreeSet::new(),
            sent_sites: Vec::new(),
        }
    }

    pub(super) fn validate(&self, principal_id: &str) -> anyhow::Result<()> {
        if !matches!(
            self.schema.as_str(),
            TRANSACTION_EFFECT_STORE_SCHEMA | LEGACY_TRANSACTION_EFFECT_STORE_SCHEMA
        ) || self.principal_id != principal_id
        {
            anyhow::bail!("transaction effect store binding mismatch");
        }
        if self.effects.len() > MAX_TRANSACTION_EFFECTS {
            anyhow::bail!("transaction effect store exceeds its bounded capacity");
        }
        let mut effect_ids = HashSet::new();
        let mut approval_ids = HashSet::new();
        let mut seen_replacement_hashes = HashSet::new();
        let mut seen_transaction_hashes = HashSet::new();
        for effect in &self.effects {
            effect.validate(principal_id)?;
            if !effect_ids.insert(effect.effect_id.as_str())
                || !approval_ids.insert(effect.approval_request_id.as_str())
            {
                anyhow::bail!("transaction effect store contains duplicate identities");
            }
            if let Some(hash) = effect.replacement_transaction_hash() {
                if !seen_replacement_hashes.insert(hash.to_ascii_lowercase()) {
                    anyhow::bail!("transaction effect store contains duplicate replacement hashes");
                }
            }
            for hash in effect
                .wallet_transaction_hash
                .as_deref()
                .into_iter()
                .chain(effect.replacement_transaction_hash())
            {
                if !seen_transaction_hashes.insert(hash.to_ascii_lowercase()) {
                    anyhow::bail!("transaction effect store contains duplicate transaction hashes");
                }
            }
        }
        Ok(())
    }

    /// Makes room for one more payment: attempts that ended and were not sent
    /// go first, then finished payments, each the oldest first. `held` is what
    /// Wallet holds, once it was asked, and `now` is not later than that. A
    /// payment of a site that was sent is added to `sent` when it goes. Any
    /// other one that may have been sent is noted, so it is never offered again
    /// as new.
    pub(super) fn prepare_capacity(
        &mut self,
        now: u64,
        held: Option<&[Value]>,
        sent: &mut Vec<String>,
    ) -> anyhow::Result<()> {
        while self.effects.len() >= MAX_TRANSACTION_EFFECTS
            || serde_json::to_vec_pretty(self)?.len()
                > MAX_TRANSACTION_EFFECT_STORE_BYTES - TRANSACTION_EFFECT_ROOM_BYTES
        {
            let oldest = |goes: &dyn Fn(&RuntimeTransactionEffect) -> bool| {
                let effects = self.effects.iter().enumerate();
                effects
                    .filter(|(_, effect)| goes(effect))
                    .min_by_key(|(_, effect)| effect.updated_at)
                    .map(|(index, _)| index)
            };
            let ended = |effect: &RuntimeTransactionEffect| {
                effect.ended_unsent(now, held) && !effect.signed_unnoted(held)
            };
            let Some(index) = oldest(&ended)
                .or_else(|| oldest(&|effect| effect.finished()))
                .or_else(|| oldest(&|effect| effect.is_reclaimable()))
            else {
                anyhow::bail!(say!("server.too_many_payments_are_unfinished_answer_the"));
            };
            let gone = self.effects.remove(index);
            self.note_gone(gone, now, sent)?;
        }
        Ok(())
    }

    /// What leaves the list and may have been sent is noted.
    fn note_gone(
        &mut self,
        gone: RuntimeTransactionEffect,
        now: u64,
        sent: &mut Vec<String>,
    ) -> anyhow::Result<()> {
        if gone.source != BROWSER_TRANSACTION_SOURCE {
            // One whose number is used can never land, so it may be asked anew.
            if !gone.stale_nonce_retired && !gone.ended_unsent(now, None) {
                self.maybe_sent.insert(gone.effect_id);
            }
        } else if gone.sent() {
            sent.push(gone.request_sha256);
        } else if !gone.ended_unsent(now, None) && !gone.stale_nonce_retired {
            let noted = site_payment_id(&gone.authority, &gone.request_sha256)?;
            let anywhere = site_payment_in_any_window(&gone.request_sha256);
            self.maybe_sent.extend([noted, anywhere]);
        }
        Ok(())
    }

    /// One site may have only a few open payments at a time, and so may one
    /// Browser window, however many sites it names. So neither can fill this
    /// list or the requests that Wallet shows.
    pub(super) fn admit_site(
        &self,
        request: &RuntimeTransactionRequest,
        launch_id: &str,
    ) -> Result<(), (StatusCode, String)> {
        if request.source != BROWSER_TRANSACTION_SOURCE {
            return Ok(());
        }
        let now = now_ts();
        let (mut of_site, mut of_window) = (0, 0);
        for effect in self.effects.iter().filter(|effect| {
            effect.source == BROWSER_TRANSACTION_SOURCE
                && effect.produced_nothing()
                && !effect.answer_ended(now)
        }) {
            of_site += usize::from(effect.intent["origin"] == request.metadata["origin"]);
            of_window += usize::from(effect.authority.launch_id == launch_id);
        }
        let asker = if of_site >= MAX_WAITING_SITE_PAYMENTS {
            "site"
        } else if of_window >= MAX_WAITING_WINDOW_PAYMENTS {
            "Browser window"
        } else {
            return Ok(());
        };
        Err((
            StatusCode::TOO_MANY_REQUESTS,
            format!(
                say!("server.this_asker_asked_for_too_many_payments_try"),
                asker = asker
            ),
        ))
    }

    pub(super) fn hash_used_by_other_effect(
        &self,
        candidate_hash: &str,
        current_effect_id: &str,
    ) -> bool {
        self.effects.iter().any(|effect| {
            effect.effect_id != current_effect_id
                && (effect
                    .wallet_transaction_hash
                    .as_deref()
                    .is_some_and(|h| h.eq_ignore_ascii_case(candidate_hash))
                    || effect
                        .replacement_transaction_hash()
                        .is_some_and(|h| h.eq_ignore_ascii_case(candidate_hash)))
        })
    }
}

/// The wall-clock reading for one transaction-effect mutation. A test may
/// script it so the mutation can be shown to consume a single value.
fn transaction_effect_now() -> u64 {
    #[cfg(test)]
    {
        if let Some(value) = crate::test_clock::next() {
            return value;
        }
    }
    now_ts()
}

/// Stamp a mutation's `updated_at` from this mutation's single clock reading
/// without ever moving it behind the record's creation time. `validate`
/// requires `updated_at >= created_at`, and equality is legal, so a wall-clock
/// step backwards between the creation read and this mutation cannot make the
/// record structurally invalid.
pub(super) fn stamp_effect_updated_at(effect: &mut RuntimeTransactionEffect) {
    let created_at = effect.created_at;
    effect.updated_at = transaction_effect_now().max(created_at);
}

impl RuntimeTransactionEffect {
    pub(super) fn is_reclaimable(&self) -> bool {
        self.state == TransactionEffectState::Complete
            || self.finalized_creator_revert
            || self.stale_nonce_retired
    }

    /// Nothing durable came of this effect yet: nothing was signed, sent or
    /// mined. Past this, asking again could put a second transaction on chain
    /// for one intent, and forgetting the attempt could lose track of one.
    pub(super) fn produced_nothing(&self) -> bool {
        self.signed_transaction.is_none()
            && self.wallet_transaction_hash.is_none()
            && self.signed_result.is_none()
            && self.receipt.is_none()
            && !self.finalized_creator_revert
            && !self.stale_nonce_retired
            && matches!(
                self.state,
                TransactionEffectState::Prepared | TransactionEffectState::ApprovalPending
            )
    }

    /// Whether the request ran out of time or was rejected.
    pub(super) fn answer_ended(&self, now: u64) -> bool {
        let shown = self.approval_snapshot.as_ref();
        self.approval_expires_at <= now
            || shown.is_some_and(|approval| approval["status"] == "rejected")
    }

    /// A payment of a site or of Send. A purchase or publication is asked again
    /// under its own id, so it stays in the list until it is sent.
    pub(super) fn asked_by_site_or_send(&self) -> bool {
        matches!(
            self.authority.actor.as_str(),
            BROWSER_CAPSULE_ID | WALLET_CAPSULE_ID
        )
    }

    pub(super) fn sent(&self) -> bool {
        self.state == TransactionEffectState::Complete
    }

    /// Nothing is left to do: it was sent, or it can never be made.
    pub(super) fn finished(&self) -> bool {
        self.sent() || (self.stale_nonce_retired && self.asked_by_site_or_send())
    }

    /// Home noted the signature of this payment and stopped before it noted that it
    /// begins to send. That note is on the disk before anything goes out.
    fn signed_and_not_begun(&self) -> bool {
        self.state == TransactionEffectState::Signed && self.receipt.is_none()
    }

    /// A site or Send attempt that nobody can answer any more and that Home
    /// did not send. A signature that a site never came back for stays in
    /// Wallet's own record. One of Send that Home noted as signed stays here until
    /// Activity's look has told Wallet that it was not sent. A request that another
    /// wallet may have sent stays as long as Wallet holds it. Wallet takes no answer
    /// to one that has left its history, so that one goes too, and Home notes that
    /// it may be sent.
    pub(super) fn ended_unsent(&self, now: u64, held: Option<&[Value]>) -> bool {
        let id = self.approval_request_id.as_str();
        let left_by_site = self.source == BROWSER_TRANSACTION_SOURCE && self.signed_and_not_begun();
        (self.produced_nothing() || left_by_site)
            && self.answer_ended(now)
            && self.asked_by_site_or_send()
            && (held.is_some_and(|held| held.iter().all(|record| record["request_id"] != id))
                || !self.copy_may_be_sent())
    }

    /// A payment of Send that Home did not begin to send. Wallet's record says
    /// whether it was signed. Send signs and sends in one go, and a site's payment
    /// that is signed waits for its page, so that is none of these.
    pub(super) fn may_be_left_signed(&self) -> bool {
        self.source == NATIVE_TRANSACTION_SOURCE
            && self.authority.actor == WALLET_CAPSULE_ID
            && (self.produced_nothing() || self.signed_and_not_begun())
    }

    /// Whether Wallet may have signed this payment of Send without a note of Home.
    /// `held` is Wallet's own list, once Home has it. Such a payment stays here until
    /// Activity's look has told Wallet that it was not sent, as one with the note does.
    fn signed_unnoted(&self, held: Option<&[Value]>) -> bool {
        let id = self.approval_request_id.as_str();
        let rejected = |shown: &Value| shown["status"] == "rejected";
        self.may_be_left_signed()
            && !self.approval_snapshot.as_ref().is_some_and(rejected)
            && held.is_none_or(|held| {
                let mut records = held.iter();
                records.any(|one| one["request_id"] == id && one["status"] == "completed")
            })
    }

    /// Home signed this payment and began to send it, and the chain has not
    /// said yet what became of it.
    pub(super) fn unconfirmed(&self) -> bool {
        self.receipt.is_none()
            && !self.stale_nonce_retired
            && !self.finalized_creator_revert
            && !self.has_fee_replacement()
            && !self.externally_completed()
            && matches!(
                self.state,
                TransactionEffectState::BroadcastInFlight | TransactionEffectState::Indeterminate
            )
    }

    pub(super) fn validate(&self, principal_id: &str) -> anyhow::Result<()> {
        if self.schema != TRANSACTION_EFFECT_SCHEMA
            || self.authority.principal_id != principal_id
            || !valid_effect_id(&self.effect_id)
            || !valid_sha256(&self.request_sha256)
            || !valid_bounded_text(&self.approval_request_id, 256)
            || !valid_tagged_sha256(&self.wallet_request_sha256, "request")
            || self.approval_expires_at == 0
            || !valid_bounded_text(&self.approval_reason, 2048)
            || !valid_bounded_text(&self.account_id, 256)
            || !valid_bounded_text(&self.address, 256)
            || !valid_bounded_text(&self.chain_namespace, 64)
            || !valid_bounded_text(&self.network, 128)
            || self.created_at == 0
            || self.updated_at < self.created_at
        {
            anyhow::bail!("transaction effect failed structural validation");
        }
        validate_authority_binding(&self.authority)?;
        validate_bounded_object(
            "transaction request binding",
            &self.request_binding,
            MAX_TRANSACTION_INTENT_BYTES,
        )?;
        validate_bounded_object(
            "transaction intent",
            &self.intent,
            MAX_TRANSACTION_INTENT_BYTES,
        )?;
        if wallet_chain_namespace_network(&self.chain_namespace) != Some(self.network.as_str()) {
            anyhow::bail!("transaction effect Chain namespace and network mismatch");
        }
        if let Some(approval) = self.approval_snapshot.as_ref() {
            validate_bounded_object(
                "transaction approval snapshot",
                approval,
                MAX_TRANSACTION_RECEIPT_BYTES,
            )?;
        }
        if let Some(signed_transaction) = self.signed_transaction.as_deref() {
            canonical_signed_transaction(signed_transaction)?;
        }
        if let Some(binding) = self.wallet_binding.as_ref() {
            binding.validate()?;
        }
        if let Some(hash) = self.wallet_transaction_hash.as_deref() {
            validate_transaction_hash(hash)?;
        }
        if let Some(signed_transaction) = self.signed_transaction.as_deref() {
            let exact = validate_signed_evm_transaction_authority(self, signed_transaction)?;
            match self.wallet_binding.as_ref() {
                Some(RuntimeTransactionWalletBinding::ManagedSigned {
                    signed_transaction_sha256,
                }) if signed_transaction_sha256 == &exact.sha256 => {}
                Some(RuntimeTransactionWalletBinding::ManagedSigned { .. }) => {
                    anyhow::bail!("signed transaction digest differs from durable Wallet binding");
                }
                _ => {
                    anyhow::bail!("signed transaction requires ManagedSigned Wallet binding");
                }
            }
            if self
                .wallet_transaction_hash
                .as_deref()
                .is_some_and(|hash| !hash.eq_ignore_ascii_case(&exact.transaction_hash))
            {
                anyhow::bail!("signed transaction hash differs from durable Wallet binding");
            }
        }
        if let Some(signed_result) = self.signed_result.as_ref() {
            validate_bounded_object(
                "transaction signed result",
                signed_result,
                MAX_TRANSACTION_RECEIPT_BYTES,
            )?;
        }
        if let Some(receipt) = self.receipt.as_ref() {
            validate_bounded_object(
                "transaction receipt",
                receipt,
                MAX_TRANSACTION_RECEIPT_BYTES,
            )?;
            validate_chain_result(
                receipt,
                &self.network,
                self.required_wallet_hash()?,
                false,
                self.external_originating_address(),
            )?;
        }
        if let Some(recovery) = self.external_fee_recovery.as_ref() {
            self.validate_external_fee_recovery(recovery)?;
        }
        match self.state {
            TransactionEffectState::Prepared | TransactionEffectState::ApprovalPending => {
                if self.signed_transaction.is_some()
                    || self.wallet_binding.is_some()
                    || self.wallet_transaction_hash.is_some()
                    || self.finalized_creator_revert
                    || self.stale_nonce_retired
                {
                    anyhow::bail!("unsigned transaction effect contains signed authority");
                }
            }
            TransactionEffectState::Signed => {
                if self.signed_transaction.is_none()
                    || !matches!(
                        self.wallet_binding.as_ref(),
                        Some(RuntimeTransactionWalletBinding::ManagedSigned { .. })
                    )
                    || self.wallet_transaction_hash.is_none()
                    || self.stale_nonce_retired
                {
                    anyhow::bail!(
                        "signed transaction effect is missing its managed Wallet binding"
                    );
                }
            }
            TransactionEffectState::BroadcastInFlight | TransactionEffectState::Indeterminate => {
                if self.wallet_binding.is_none() || self.wallet_transaction_hash.is_none() {
                    anyhow::bail!("post-dispatch transaction effect is missing Wallet authority");
                }
                if self.stale_nonce_retired && self.signed_transaction.is_some() {
                    anyhow::bail!("stale-nonce retired effect must not retain raw signed tx");
                }
            }
            TransactionEffectState::ReceiptConfirmed
            | TransactionEffectState::CompletionPending
            | TransactionEffectState::Complete => {
                if self.signed_transaction.is_some()
                    || self.wallet_binding.is_none()
                    || self.wallet_transaction_hash.is_none()
                    || !self.has_confirmed_chain_outcome()
                    || self.stale_nonce_retired
                {
                    anyhow::bail!(
                        "confirmed transaction effect retained raw or missing Wallet/Chain authority"
                    );
                }
            }
        }
        if self.finalized_creator_revert
            && (!self.is_creator_mint() || self.receipt.is_none() || self.stale_nonce_retired)
        {
            anyhow::bail!("finalized revert is missing its original creator mint observation");
        }
        if self.state == TransactionEffectState::Complete
            && (!self.requested_audit_completed
                || !self.projection_completed
                || !self.completion_audit_completed)
        {
            anyhow::bail!("complete transaction effect has unfinished completion work");
        }
        Ok(())
    }

    pub(super) fn is_creator_mint(&self) -> bool {
        self.protected_content_operation() == Some("protected_content_creator_mint")
    }

    pub(super) fn protected_content_operation(&self) -> Option<&str> {
        (self.source == NATIVE_TRANSACTION_SOURCE)
            .then(|| {
                self.request_binding
                    .pointer("/metadata/product_operation")?
                    .as_str()
            })
            .flatten()
    }

    /// Home's own purchase, its allowance, or a publication.
    pub(super) fn pays_for_protected_content(&self) -> bool {
        matches!(
            self.protected_content_operation(),
            Some(
                "protected_content_creator_mint"
                    | "protected_content_purchase_approval"
                    | "protected_content_purchase_buy"
            )
        )
    }

    pub(super) fn allows_external_fee_recovery(&self) -> bool {
        self.externally_completed() && self.pays_for_protected_content()
    }

    pub(super) fn replacement_transaction_hash(&self) -> Option<&str> {
        self.external_fee_recovery
            .as_ref()
            .and_then(|recovery| recovery.replacement.as_ref())
            .and_then(|replacement| replacement.pointer("/replacement/hash"))
            .and_then(Value::as_str)
    }

    pub(super) fn validate_external_fee_recovery(
        &self,
        recovery: &ExternalFeeRecovery,
    ) -> anyhow::Result<()> {
        let original_hash = self.required_wallet_hash()?;
        if !self.allows_external_fee_recovery() {
            anyhow::bail!("external fee recovery requires a protected-content Wallet handoff");
        }
        if recovery.original.is_none() && recovery.replacement.is_none() {
            anyhow::bail!("external fee recovery cannot be empty");
        }
        if let Some(original) = recovery.original.as_ref() {
            self.validate_fee_observation(original, original_hash)?;
        }
        if let Some(replacement) = recovery.replacement.as_ref() {
            validate_bounded_object(
                "external fee replacement",
                replacement,
                MAX_TRANSACTION_RECEIPT_BYTES,
            )?;
            let observation = replacement.get("replacement").ok_or_else(|| {
                anyhow::anyhow!("external fee replacement is missing its Chain observation")
            })?;
            let replacement_hash =
                observation
                    .get("hash")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        anyhow::anyhow!("external fee replacement observation is missing hash")
                    })?;
            self.validate_fee_observation(observation, replacement_hash)?;
            if let Some(original) = recovery.original.as_ref() {
                if exact_payload_quantity(observation, "nonce")?
                    != exact_payload_quantity(original, "nonce")?
                {
                    anyhow::bail!("external fee replacement nonce does not match original");
                }
            }
            if replacement.get("schema").and_then(Value::as_str)
                != Some(EXTERNAL_FEE_REPLACEMENT_SCHEMA)
                || replacement.get("network").and_then(Value::as_str) != Some(self.network.as_str())
                || !replacement
                    .get("original_hash")
                    .and_then(Value::as_str)
                    .is_some_and(|hash| hash.eq_ignore_ascii_case(original_hash))
                || replacement_hash.eq_ignore_ascii_case(original_hash)
                || !replacement
                    .pointer("/receipt/transactionHash")
                    .and_then(Value::as_str)
                    .is_some_and(|hash| hash.eq_ignore_ascii_case(replacement_hash))
                || replacement
                    .pointer("/receipt/status")
                    .and_then(Value::as_str)
                    != Some("0x1")
                || replacement
                    .pointer("/receipt/blockNumber")
                    .and_then(Value::as_str)
                    .is_none()
                || replacement
                    .pointer("/receipt/blockHash")
                    .and_then(Value::as_str)
                    .is_none()
            {
                anyhow::bail!(
                    "external fee replacement evidence does not match the Wallet handoff"
                );
            }
        }
        Ok(())
    }

    fn validate_fee_observation(
        &self,
        observation: &Value,
        expected_hash: &str,
    ) -> anyhow::Result<()> {
        validate_bounded_object(
            "external Chain transaction observation",
            observation,
            MAX_TRANSACTION_RECEIPT_BYTES,
        )?;
        let expected_chain_id = self
            .chain_namespace
            .strip_prefix("eip155:")
            .and_then(|value| value.parse::<u64>().ok())
            .ok_or_else(|| anyhow::anyhow!("transaction effect has an invalid EVM namespace"))?;
        if observation.get("schema").and_then(Value::as_str)
            != Some(EXTERNAL_TRANSACTION_OBSERVATION_SCHEMA)
            || observation.get("network").and_then(Value::as_str) != Some(self.network.as_str())
            || observation.get("chain_id").and_then(Value::as_u64) != Some(expected_chain_id)
        {
            anyhow::bail!("external Chain observation does not match the approved network");
        }
        let value = exact_payload_quantity(observation, "value")?;
        self.validate_external_payment(observation, expected_hash, &value)?;
        exact_payload_quantity(observation, "nonce")?;
        Ok(())
    }

    pub(super) fn validate_external_transaction_intent(
        &self,
        transaction: &Value,
        expected_hash: &str,
    ) -> anyhow::Result<()> {
        let chain_id = rpc_transaction_chain_id(transaction)?;
        anyhow::ensure!(
            self.chain_namespace
                .strip_prefix("eip155:")
                .and_then(|value| value.parse::<u64>().ok())
                == Some(chain_id),
            "external transaction chain ID differs from the approved network"
        );
        let value = rpc_transaction_value(transaction)?;
        self.validate_external_payment(transaction, expected_hash, &value)
    }

    fn validate_external_payment(
        &self,
        transaction: &Value,
        expected_hash: &str,
        value: &[u8],
    ) -> anyhow::Result<()> {
        let matches_hex = |field: &str, expected: &str| {
            transaction[field]
                .as_str()
                .is_some_and(|value| value.eq_ignore_ascii_case(expected))
        };
        let destination = self.intent["to"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("approved transaction is missing its destination"))?;
        if !matches_hex("hash", expected_hash)
            || !matches_hex("from", &self.address)
            || !matches_hex("to", destination)
            || value != exact_payload_quantity(&self.intent, "value")?.as_slice()
            || exact_payload_bytes(transaction, "input")?
                != exact_payload_bytes(&self.intent, "data")?
        {
            anyhow::bail!("external Chain observation does not match the approved transaction");
        }
        Ok(())
    }

    pub(super) fn product_transaction(&self) -> anyhow::Result<(&str, &Value)> {
        if let Some(replacement) = self
            .external_fee_recovery
            .as_ref()
            .and_then(|recovery| recovery.replacement.as_ref())
        {
            let hash = replacement
                .pointer("/replacement/hash")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    anyhow::anyhow!("external fee replacement has no transaction hash")
                })?;
            return Ok((hash, replacement));
        }
        let hash = self.required_wallet_hash()?;
        let observation = self
            .receipt
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("transaction effect missing Chain observation"))?;
        if self.allows_external_fee_recovery() {
            self.validate_external_transaction_intent(&observation["transaction"], hash)?;
        }
        Ok((hash, observation))
    }

    pub(super) fn has_fee_replacement(&self) -> bool {
        self.external_fee_recovery
            .as_ref()
            .is_some_and(|recovery| recovery.replacement.is_some())
    }

    pub(super) fn has_confirmed_chain_outcome(&self) -> bool {
        self.receipt.is_some() || self.has_fee_replacement()
    }

    /// Exact persisted signed transaction available for idempotent resend on
    /// managed protected-content flows (either retained directly in
    /// `signed_transaction` or extracted from verified `signed_result`).
    pub(super) fn exact_protected_content_retry(&self) -> anyhow::Result<Option<String>> {
        if self.stale_nonce_retired {
            return Ok(None);
        }
        let Some(RuntimeTransactionWalletBinding::ManagedSigned {
            signed_transaction_sha256,
        }) = self.wallet_binding.as_ref()
        else {
            return Ok(None);
        };
        if !matches!(
            self.protected_content_operation(),
            Some(
                "protected_content_creator_mint"
                    | "protected_content_purchase_approval"
                    | "protected_content_purchase_buy"
            )
        ) {
            return Ok(None);
        }
        let raw = self.signed_transaction.as_deref().or_else(|| {
            self.signed_result
                .as_ref()
                .and_then(|value| value.get("signed_transaction"))
                .and_then(Value::as_str)
        });
        let Some(raw) = raw else {
            return Ok(None);
        };
        let exact = validate_signed_evm_transaction_authority(self, raw)?;
        if exact.sha256 != *signed_transaction_sha256
            || !exact
                .transaction_hash
                .eq_ignore_ascii_case(self.required_wallet_hash()?)
        {
            anyhow::bail!("retry transaction differs from the durable Wallet binding");
        }
        Ok(Some(exact.canonical))
    }

    pub(super) fn legacy_protected_content_acknowledgement(&self) -> bool {
        !self.finalized_creator_revert
            && !self.stale_nonce_retired
            && self
                .required_wallet_hash()
                .ok()
                .zip(self.receipt.as_ref())
                .is_some_and(|(hash, receipt)| {
                    !super::reconcile::managed_receipt_looks_mined(receipt, hash)
                })
            && self
                .exact_protected_content_retry()
                .is_ok_and(|retry| retry.is_some())
    }

    pub(super) fn required_wallet_hash(&self) -> anyhow::Result<&str> {
        self.wallet_transaction_hash
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("transaction effect is missing Wallet hash"))
    }

    pub(super) fn external_originating_address(&self) -> Option<&str> {
        match self.wallet_binding.as_ref() {
            Some(RuntimeTransactionWalletBinding::ExternalConnector {
                originating_address,
                ..
            }) => Some(originating_address),
            _ => None,
        }
    }

    pub(super) fn externally_completed(&self) -> bool {
        matches!(
            self.wallet_binding.as_ref(),
            Some(RuntimeTransactionWalletBinding::ExternalConnector { .. })
        )
    }
}

impl RuntimeTransactionWalletBinding {
    pub(super) fn validate(&self) -> anyhow::Result<()> {
        match self {
            Self::ManagedSigned {
                signed_transaction_sha256,
            } => {
                if !valid_prefixed_sha256(signed_transaction_sha256) {
                    anyhow::bail!("transaction effect signed transaction digest is invalid");
                }
            }
            Self::ExternalConnector {
                connector_id,
                originating_address,
            } => {
                if !valid_bounded_text(connector_id, 128) {
                    anyhow::bail!("transaction effect connector binding is invalid");
                }
                validate_wallet_evm_address(originating_address, "originating")
                    .map_err(|(_, message)| anyhow::anyhow!(message))?;
            }
        }
        Ok(())
    }
}

pub(super) fn validated_chain_outcome(
    effect: &RuntimeTransactionEffect,
) -> anyhow::Result<ValidatedChainOutcomeV1> {
    let (transaction_hash, observation) = effect.product_transaction()?;
    Ok(ValidatedChainOutcomeV1 {
        schema: VALIDATED_CHAIN_OUTCOME_SCHEMA.to_string(),
        approval_request_id: effect.approval_request_id.clone(),
        account_id: effect.account_id.clone(),
        chain_namespace: effect.chain_namespace.clone(),
        network: PublicNetwork::new(effect.network.clone())
            .map_err(|err| anyhow::anyhow!(err.to_string()))?,
        binding: match effect
            .wallet_binding
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("transaction effect missing Wallet binding"))?
        {
            RuntimeTransactionWalletBinding::ManagedSigned {
                signed_transaction_sha256,
            } => ValidatedChainOutcomeBindingV1::ManagedSigned {
                signed_transaction_sha256: signed_transaction_sha256.clone(),
            },
            RuntimeTransactionWalletBinding::ExternalConnector {
                connector_id,
                originating_address,
            } => ValidatedChainOutcomeBindingV1::ExternalConnector {
                connector_id: connector_id.clone(),
                originating_address: originating_address.clone(),
            },
        },
        transaction_hash: transaction_hash.to_string(),
        chain_observation: observation.clone(),
        confirmed_at: effect.updated_at,
    })
}

pub(super) fn product_chain_outcome(
    effect: &RuntimeTransactionEffect,
) -> anyhow::Result<ValidatedChainOutcomeV1> {
    if effect.finalized_creator_revert || effect.stale_nonce_retired {
        anyhow::bail!("{TRANSACTION_EFFECT_CANNOT_LAND}");
    }
    validated_chain_outcome(effect)
}

pub(super) async fn transaction_effect_lock(data_dir: &Path, principal_id: &str) -> Arc<Mutex<()>> {
    let key = (data_dir.to_path_buf(), principal_id.to_string());
    let locks = TRANSACTION_EFFECT_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut locks = locks.lock().await;
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(Mutex::new(()));
    locks.insert(key, Arc::downgrade(&lock));
    lock
}

#[cfg(test)]
pub(super) fn transaction_effect_location(
    state: &GatewayState,
    principal_id: &str,
) -> Result<(String, String, PathBuf), (StatusCode, String)> {
    runtime_record_location(state, principal_id, TRANSACTION_EFFECT_STORE_RELATIVE_PATH)
}

pub(super) fn runtime_record_location(
    state: &GatewayState,
    principal_id: &str,
    relative: &str,
) -> Result<(String, String, PathBuf), (StatusCode, String)> {
    let root = gateway_home_token::wallet_principal_root(&state.data_dir, principal_id)
        .map_err(internal_error)?;
    let localhost_root = root.localhost_root().to_string();
    let uri = format!("{localhost_root}/{relative}");
    let path = rooted_localhost_fs_path(&state.data_dir, &uri).ok_or_else(|| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "invalid Runtime transaction effect storage path".to_string(),
        )
    })?;
    Ok((localhost_root, uri, path))
}

pub(in crate::api::gateway) fn principal_root_protected_object_inventory(
    localhost_root: &str,
) -> Vec<crate::auth::PrincipalRootProtectedObjectDeclarationV1> {
    let [first, second] = SENT_SITE_PAYMENTS_RELATIVE_PATHS;
    [
        TRANSACTION_EFFECT_STORE_RELATIVE_PATH,
        LEGACY_TRANSACTION_EFFECT_STORE_RELATIVE_PATH,
        MAYBE_SENT_RELATIVE_PATH,
        first,
        second,
    ]
    .map(|relative| {
        crate::auth::PrincipalRootProtectedObjectDeclarationV1::exact(format!(
            "{localhost_root}/{relative}"
        ))
    })
    .to_vec()
}

pub(super) fn transaction_effect_read_error(err: anyhow::Error) -> (StatusCode, String) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        gateway_shown_text(
            "transaction",
            format!("failed to read Runtime transaction effects: {err}"),
            &err,
        ),
    )
}

/// One of the files about payments, or `None` when there is none yet. Anything
/// else in its place, or a place that cannot be looked at, is an error.
pub(super) fn read_runtime_record(
    state: &GatewayState,
    principal_id: &str,
    relative: &str,
) -> Result<Option<Vec<u8>>, (StatusCode, String)> {
    let (localhost_root, uri, path) = runtime_record_location(state, principal_id, relative)?;
    let place = std::fs::symlink_metadata(&path);
    if place.is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound) {
        return Ok(None);
    }
    crate::auth::read_principal_root_object(
        &state.data_dir,
        principal_id,
        &localhost_root,
        &uri,
        &path,
    )
    .map(Some)
    .map_err(transaction_effect_read_error)
}

/// Joins the list of this version with the one that an earlier version wrote,
/// also when that version ran again since. When both together are too many, the
/// oldest finished ones go, first those that only the earlier list has, and last
/// those that Wallet may have signed.
pub(super) fn merge_transaction_effect_stores(
    principal_id: &str,
    v2: RuntimeTransactionEffectStore,
    v1: RuntimeTransactionEffectStore,
) -> anyhow::Result<RuntimeTransactionEffectStore> {
    let mut merged = v2.effects;
    let ours: HashSet<String> = (merged.iter())
        .map(|effect| effect.effect_id.clone())
        .collect();
    let mut index_by_id: HashMap<String, usize> = merged
        .iter()
        .enumerate()
        .map(|(index, effect)| (effect.effect_id.clone(), index))
        .collect();
    for legacy in v1.effects {
        if let Some(&idx) = index_by_id.get(&legacy.effect_id) {
            let current = &merged[idx];
            let allow_override = !current.has_fee_replacement()
                && !current.finalized_creator_revert
                && !current.stale_nonce_retired;
            if legacy.updated_at > current.updated_at && allow_override {
                merged[idx] = legacy;
            }
        } else {
            index_by_id.insert(legacy.effect_id.clone(), merged.len());
            merged.push(legacy);
        }
    }
    let mut store = RuntimeTransactionEffectStore {
        effects: merged,
        ..RuntimeTransactionEffectStore::empty(principal_id)
    };
    let now = now_ts();
    let mut sent = Vec::new();
    while store.effects.len() > MAX_TRANSACTION_EFFECTS {
        let oldest = |goes: &dyn Fn(&RuntimeTransactionEffect) -> bool| {
            let effects = store.effects.iter().enumerate();
            effects
                .filter(|(_, effect)| goes(effect))
                .min_by_key(|(_, effect)| effect.updated_at)
                .map(|(index, _)| index)
        };
        let ends = |effect: &RuntimeTransactionEffect| {
            effect.is_reclaimable() || effect.ended_unsent(now, None)
        };
        // Nobody asks Wallet here, so what it may have signed goes last.
        let known = |effect: &RuntimeTransactionEffect| {
            ends(effect) && (effect.is_reclaimable() || !effect.signed_unnoted(None))
        };
        let Some(index) = oldest(&|effect| known(effect) && !ours.contains(&effect.effect_id))
            .or_else(|| oldest(&known))
            .or_else(|| oldest(&ends))
        else {
            anyhow::bail!("transaction effect store exceeds its bounded capacity");
        };
        let gone = store.effects.remove(index);
        store.note_gone(gone, now, &mut sent)?;
    }
    store.sent_sites = sent;
    store.validate(principal_id)?;
    Ok(store)
}

fn read_v2_transaction_effect_store(
    state: &GatewayState,
    principal_id: &str,
) -> Result<Option<RuntimeTransactionEffectStore>, (StatusCode, String)> {
    let Some(bytes) =
        read_runtime_record(state, principal_id, TRANSACTION_EFFECT_STORE_RELATIVE_PATH)?
    else {
        return Ok(None);
    };
    if bytes.len() > MAX_TRANSACTION_EFFECT_STORE_BYTES {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "Runtime transaction effect store exceeds its bounded size".to_string(),
        ));
    }
    let store: RuntimeTransactionEffectStore = serde_json::from_slice(&bytes).map_err(|err| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            gateway_shown_text(
                "transaction",
                format!("invalid Runtime transaction effect store: {err}"),
                &anyhow::Error::new(err),
            ),
        )
    })?;
    store.validate(principal_id).map_err(internal_error)?;
    Ok(Some(store))
}

fn read_legacy_transaction_effect_store(
    state: &GatewayState,
    principal_id: &str,
) -> Result<Option<RuntimeTransactionEffectStore>, (StatusCode, String)> {
    let legacy_file = LEGACY_TRANSACTION_EFFECT_STORE_RELATIVE_PATH;
    let Some(bytes) = read_runtime_record(state, principal_id, legacy_file)? else {
        return Ok(None);
    };
    if bytes.len() > MAX_TRANSACTION_EFFECT_STORE_BYTES {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "Runtime transaction effect store exceeds its bounded size".to_string(),
        ));
    }
    let legacy: LegacyRuntimeTransactionEffectStore =
        serde_json::from_slice(&bytes).map_err(|err| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                gateway_shown_text(
                    "transaction",
                    format!("invalid legacy Runtime transaction effect store: {err}"),
                    &anyhow::Error::new(err),
                ),
            )
        })?;
    if legacy.schema != LEGACY_TRANSACTION_EFFECT_STORE_SCHEMA
        || legacy.principal_id != principal_id
    {
        return Err(internal_error(anyhow::anyhow!(
            "legacy transaction effect store binding mismatch"
        )));
    }
    let upgraded = RuntimeTransactionEffectStore {
        effects: legacy.effects.into_iter().map(Into::into).collect(),
        ..RuntimeTransactionEffectStore::empty(principal_id)
    };
    upgraded.validate(principal_id).map_err(internal_error)?;
    Ok(Some(upgraded))
}

pub(super) fn load_transaction_effect_store(
    state: &GatewayState,
    principal_id: &str,
) -> Result<RuntimeTransactionEffectStore, (StatusCode, String)> {
    let v2 = read_v2_transaction_effect_store(state, principal_id)?;
    let v1 = read_legacy_transaction_effect_store(state, principal_id)?;
    match (v2, v1) {
        (Some(v2), Some(mut v1)) => {
            // The earlier list stays as it is, so it still has what left this one.
            let noted = load_maybe_sent(state, principal_id)?;
            let mut unreadable = None;
            v1.effects.retain(|effect| {
                match site_payment_id(&effect.authority, &effect.request_sha256) {
                    Ok(asked) => !noted.contains(&effect.effect_id) && !noted.contains(&asked),
                    Err(error) => {
                        unreadable = Some(error);
                        true
                    }
                }
            });
            if let Some(error) = unreadable {
                return Err(internal_error(error));
            }
            merge_transaction_effect_stores(principal_id, v2, v1).map_err(internal_error)
        }
        (Some(v2), None) => Ok(v2),
        (None, Some(v1)) => Ok(v1),
        (None, None) => Ok(RuntimeTransactionEffectStore::empty(principal_id)),
    }
}

pub(super) fn load_maybe_sent(
    state: &GatewayState,
    principal_id: &str,
) -> Result<BTreeSet<String>, (StatusCode, String)> {
    let Some(bytes) = read_runtime_record(state, principal_id, MAYBE_SENT_RELATIVE_PATH)? else {
        return Ok(BTreeSet::new());
    };
    if bytes.len() > MAX_TRANSACTION_EFFECT_STORE_BYTES {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "Runtime transaction effect store exceeds its bounded size".to_string(),
        ));
    }
    serde_json::from_slice(&bytes).map_err(|err| transaction_effect_read_error(err.into()))
}

/// Refuses a payment that left the list although it may have been sent.
/// `refusal` is what the person reads where the payment was asked.
pub(super) fn refuse_maybe_sent(
    state: &GatewayState,
    principal_id: &str,
    effect_id: &str,
    refusal: &str,
) -> Result<(), (StatusCode, String)> {
    if load_maybe_sent(state, principal_id)?.contains(effect_id) {
        return Err((StatusCode::CONFLICT, refusal.to_string()));
    }
    Ok(())
}

/// The payments of sites that were sent and then left the list, as one of the
/// two files has them, each by the hash of what the site asked for.
pub(super) fn sent_site_payments(
    state: &GatewayState,
    principal_id: &str,
    file: &str,
) -> Result<Vec<String>, (StatusCode, String)> {
    let bytes = read_runtime_record(state, principal_id, file)?;
    bytes.map_or(Ok(Vec::new()), |bytes| {
        serde_json::from_slice(&bytes)
            .map_err(anyhow::Error::from)
            .map_err(transaction_effect_read_error)
    })
}

/// Called before the list without these payments is saved, so each one is
/// always in the list or in a file. While the first file cannot be read, no
/// site gets a new request, and other payments go on. While neither can be
/// read, these payments stay in the list.
pub(super) fn remember_sent_site_payments(
    state: &GatewayState,
    principal_id: &str,
    sent: Vec<String>,
) -> Result<(), (StatusCode, String)> {
    if sent.is_empty() {
        return Ok(());
    }
    let [first, second] = SENT_SITE_PAYMENTS_RELATIVE_PATHS;
    let read = |file| sent_site_payments(state, principal_id, file).map(|all| (file, all));
    let (file, mut all) = read(first).or_else(|_| read(second))?;
    all.retain(|one| !sent.contains(one));
    all.extend(sent);
    let bytes = serde_json::to_vec(&all).map_err(|err| internal_error(err.into()))?;
    write_runtime_record(state, principal_id, file, &bytes)
}

/// Payments that may have been sent are noted before the list is saved without
/// them.
pub(super) fn save_transaction_effect_store(
    state: &GatewayState,
    store: &RuntimeTransactionEffectStore,
) -> Result<(), (StatusCode, String)> {
    let mut store = store.clone();
    store.schema = TRANSACTION_EFFECT_STORE_SCHEMA.to_string();
    store
        .validate(&store.principal_id)
        .map_err(internal_error)?;
    let bytes = serde_json::to_vec_pretty(&store).map_err(|err| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            gateway_shown_text(
                "transaction",
                format!("failed to encode Runtime transaction effects: {err}"),
                &anyhow::Error::new(err),
            ),
        )
    })?;
    let principal_id = store.principal_id.as_str();
    if !store.maybe_sent.is_empty() {
        let mut noted = load_maybe_sent(state, principal_id)?;
        if !store.maybe_sent.is_subset(&noted) {
            noted.extend(store.maybe_sent.iter().cloned());
            let noted = serde_json::to_vec(&noted).map_err(|err| internal_error(err.into()))?;
            write_transaction_file(state, principal_id, MAYBE_SENT_RELATIVE_PATH, &noted)?;
        }
    }
    let sent = std::mem::take(&mut store.sent_sites);
    super::remember_sent_site_payments(state, &store.principal_id, sent)?;
    let principal_id = store.principal_id.as_str();
    let path = TRANSACTION_EFFECT_STORE_RELATIVE_PATH;
    write_transaction_file(state, principal_id, path, &bytes)
}

fn write_transaction_file(
    state: &GatewayState,
    principal_id: &str,
    relative: &str,
    bytes: &[u8],
) -> Result<(), (StatusCode, String)> {
    if bytes.len() > MAX_TRANSACTION_EFFECT_STORE_BYTES {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "Runtime transaction effect store exceeds its bounded size".to_string(),
        ));
    }
    write_runtime_record(state, principal_id, relative, bytes)
}

pub(super) fn write_runtime_record(
    state: &GatewayState,
    principal_id: &str,
    relative: &str,
    bytes: &[u8],
) -> Result<(), (StatusCode, String)> {
    let (localhost_root, uri, path) = runtime_record_location(state, principal_id, relative)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                gateway_shown_text(
                    "transaction",
                    format!("failed to create Runtime transaction effect storage: {err}"),
                    &anyhow::Error::new(err),
                ),
            )
        })?;
    }
    crate::auth::write_principal_root_object(
        &state.data_dir,
        principal_id,
        &localhost_root,
        &uri,
        &path,
        bytes,
    )
    .map_err(|err| {
        if err.is::<crate::auth::ProtectedRecordKeptElsewhere>() {
            return (StatusCode::FORBIDDEN, err.to_string());
        }
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            gateway_shown_text(
                "transaction",
                format!("failed to persist Runtime transaction effects: {err}"),
                &err,
            ),
        )
    })
}
