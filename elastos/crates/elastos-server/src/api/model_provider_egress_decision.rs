//! Owner Inbox decisions for hosted HTTP destinations and connections.
//!
//! A notification displays a pending request. This private record is the
//! authority: only an active admin passkey decision can authorize dispatch.

use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use url::Url;

#[cfg(any(test, target_os = "macos", target_os = "linux"))]
use super::model_provider_config::archive_hosted_egress_decision;
use super::model_provider_config::{
    load_hosted_validate_fixtures, load_model_provider_operator_offers,
    read_hosted_egress_decisions, read_hosted_secret, recent_hosted_egress_history,
    write_hosted_egress_decisions, HostedValidateFixtures,
};

pub(super) const APPROVE_PREFIX: &str = "model-egress-approve:";
pub(super) const DENY_PREFIX: &str = "model-egress-deny:";
pub(super) const END_PREFIX: &str = "model-egress-end:";
const SCHEMA: &str = "elastos.model.egress-decisions/v1";
const DURATION_MS: u64 = 10 * 60 * 1000;
const MAX_DECISIONS: usize = 1024;
static DECISION_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static TRANSITION_GATES: OnceLock<super::model_provider_config::HostedHomeGates> = OnceLock::new();

pub(super) struct ActiveDecision {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub id: String,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub owner_proof_binding_id: String,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub expires_at_ms: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EgressScope {
    pub offer_id: String,
    pub effect: String,
    pub method: String,
    pub url: String,
    pub origin: String,
    pub recipient: String,
    pub payer: String,
    pub provider: String,
    pub purpose: String,
    pub configuration_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ConnectionScope {
    pub version: u8,
    pub offer_id: String,
    pub provider: String,
    pub origin: String,
    pub revision: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DecisionFile {
    schema: String,
    decisions: Vec<EgressDecision>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct EgressDecision {
    id: String,
    scope: EgressScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    connection: Option<ConnectionScope>,
    requested_by_proof: Option<String>,
    owner_proof_binding_id: Option<String>,
    requested_at_ms: u64,
    decided_at_ms: Option<u64>,
    #[serde(default)]
    ended_at_ms: Option<u64>,
    expires_at_ms: u64,
    status: DecisionStatus,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum DecisionStatus {
    Pending,
    Approved,
    Denied,
    Ended,
}

#[derive(Serialize)]
pub(super) struct HostedRouteSummary {
    pub(super) id: String,
    connection: bool,
    pub(super) provider: String,
    offer_id: String,
    method: String,
    pub(super) origin: String,
    path: String,
    url_sha256: String,
    recipient: String,
    payer: String,
    purpose: String,
    status: &'static str,
    pub(super) requested_at: u64,
    decided_at: Option<u64>,
    ended_at: Option<u64>,
    expires_at: u64,
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[derive(Serialize)]
pub(super) struct StagedConnectionSummary {
    id: String,
    provider: String,
    status: &'static str,
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
pub(super) fn staged_connections(data_dir: &Path) -> anyhow::Result<Vec<StagedConnectionSummary>> {
    let now = now_ms()?;
    let file = read(data_dir)?;
    let mut seen = std::collections::HashSet::new();
    Ok(file
        .decisions
        .iter()
        .rev()
        .filter_map(|decision| {
            let connection = decision.connection.as_ref()?;
            if !seen.insert(connection.offer_id.clone()) {
                return None;
            }
            let status = if decision.expires_at_ms <= now {
                "expired"
            } else {
                match decision.status {
                    DecisionStatus::Pending => "pending",
                    DecisionStatus::Approved => "approved",
                    DecisionStatus::Denied => "denied",
                    DecisionStatus::Ended => "ended",
                }
            };
            Some(StagedConnectionSummary {
                id: connection.offer_id.clone(),
                provider: connection.provider.clone(),
                status,
            })
        })
        .collect())
}

impl HostedRouteSummary {
    pub(super) fn is_pending(&self) -> bool {
        self.status == "pending"
    }
}

fn lock() -> &'static Mutex<()> {
    DECISION_LOCK.get_or_init(|| Mutex::new(()))
}

// Product End holds this across its decision write and admission drain. Other
// product decision transitions take it before changing the same decision.
pub(super) fn transition_gate(data_dir: &Path) -> std::sync::Arc<tokio::sync::Mutex<()>> {
    super::model_provider_config::hosted_home_gate(&TRANSITION_GATES, data_dir)
}

fn now_ms() -> anyhow::Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64)
}

fn read(data_dir: &Path) -> anyhow::Result<DecisionFile> {
    let Some(bytes) = read_hosted_egress_decisions(data_dir)? else {
        return Ok(DecisionFile {
            schema: SCHEMA.into(),
            decisions: Vec::new(),
        });
    };
    let file: DecisionFile = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(
        file.schema == SCHEMA && file.decisions.len() <= MAX_DECISIONS,
        "invalid hosted egress decisions"
    );
    Ok(file)
}

fn write(data_dir: &Path, file: &DecisionFile) -> anyhow::Result<()> {
    write_hosted_egress_decisions(data_dir, &serde_json::to_vec(file)?)
}

fn validate_scope(scope: &EgressScope) -> anyhow::Result<()> {
    for field in [
        &scope.offer_id,
        &scope.effect,
        &scope.method,
        &scope.url,
        &scope.origin,
        &scope.recipient,
        &scope.payer,
        &scope.provider,
        &scope.purpose,
        &scope.configuration_id,
    ] {
        anyhow::ensure!(
            !field.is_empty()
                && field.len() <= 1024
                && field
                    .bytes()
                    .all(|byte| byte.is_ascii_graphic() || byte == b' '),
            "invalid hosted egress scope"
        );
    }
    let url = Url::parse(&scope.url)?;
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.origin().ascii_serialization() == scope.origin
            && url.host_str() == Some(scope.recipient.as_str())
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && scope.payer == "this Home"
            && scope.configuration_id.len() == 64
            && scope
                .configuration_id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit()),
        "invalid hosted egress destination scope"
    );
    Ok(())
}

#[cfg(any(test, target_os = "macos", target_os = "linux"))]
fn archive_expired(data_dir: &Path, file: &mut DecisionFile, now: u64) -> anyhow::Result<()> {
    let expired = file
        .decisions
        .iter()
        .filter(|decision| decision.expires_at_ms <= now)
        .collect::<Vec<_>>();
    for decision in &expired {
        archive_hosted_egress_decision(
            data_dir,
            &format!("{:020}-{}.json", decision.requested_at_ms, decision.id),
            &serde_json::to_vec(decision)?,
        )?;
    }
    if !expired.is_empty() {
        file.decisions
            .retain(|decision| decision.expires_at_ms > now);
        write(data_dir, file)?;
    }
    Ok(())
}

#[cfg(any(test, target_os = "macos", target_os = "linux"))]
pub(super) fn request(
    data_dir: &Path,
    scope: &EgressScope,
    requested_by_proof: Option<&str>,
) -> anyhow::Result<String> {
    validate_scope(scope)?;
    let _guard = lock().lock().unwrap_or_else(|error| error.into_inner());
    let now = now_ms()?;
    let mut file = read(data_dir)?;
    archive_expired(data_dir, &mut file, now)?;
    let existing = file.decisions.iter().rev().find(|decision| {
        decision.connection.is_none()
            && decision.scope == *scope
            && decision.requested_by_proof.as_deref() == requested_by_proof
            && decision.expires_at_ms > now
    });
    if let Some(existing) = existing {
        if existing.status == DecisionStatus::Approved {
            return Ok(existing.id.clone());
        }
        anyhow::ensure!(
            existing.status == DecisionStatus::Pending,
            "hosted egress request was denied or ended"
        );
        return Ok(existing.id.clone());
    }
    anyhow::ensure!(
        file.decisions.len() < MAX_DECISIONS,
        "hosted egress decisions full"
    );
    let id = format!("model-egress-{:032x}", rand::random::<u128>());
    file.decisions.push(EgressDecision {
        id: id.clone(),
        scope: scope.clone(),
        connection: None,
        requested_by_proof: requested_by_proof.map(ToString::to_string),
        owner_proof_binding_id: None,
        requested_at_ms: now,
        decided_at_ms: None,
        ended_at_ms: None,
        expires_at_ms: now + DURATION_MS,
        status: DecisionStatus::Pending,
    });
    write(data_dir, &file)?;
    Ok(id)
}

fn validate_connection(scope: &EgressScope, connection: &ConnectionScope) -> anyhow::Result<()> {
    validate_scope(scope)?;
    anyhow::ensure!(
        connection.version == 1
            && connection.offer_id == scope.offer_id
            && connection.provider == scope.provider
            && connection.origin == scope.origin
            && connection.origin.starts_with("https://")
            && connection.revision.len() == 64
            && connection
                .revision
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit()),
        "invalid hosted connection scope"
    );
    Ok(())
}

#[cfg(any(test, target_os = "macos", target_os = "linux"))]
pub(super) fn request_connection(
    data_dir: &Path,
    scope: &EgressScope,
    connection: &ConnectionScope,
    proof: Option<&str>,
) -> anyhow::Result<String> {
    validate_connection(scope, connection)?;
    let _guard = lock().lock().unwrap_or_else(|error| error.into_inner());
    let now = now_ms()?;
    let mut file = read(data_dir)?;
    archive_expired(data_dir, &mut file, now)?;
    if let Some(existing) = file.decisions.iter().rev().find(|decision| {
        decision.connection.as_ref() == Some(connection)
            && (proof.is_none()
                || decision
                    .requested_by_proof
                    .as_deref()
                    .is_none_or(|requested| Some(requested) == proof))
            && matches!(
                decision.status,
                DecisionStatus::Pending | DecisionStatus::Approved | DecisionStatus::Denied
            )
            && decision.expires_at_ms > now
    }) {
        anyhow::ensure!(
            existing.status != DecisionStatus::Denied,
            "hosted connection request was denied"
        );
        if existing.status == DecisionStatus::Pending
            || active_connection(data_dir, scope, connection, proof).is_ok()
        {
            return Ok(existing.id.clone());
        }
    }
    for decision in &mut file.decisions {
        if decision
            .connection
            .as_ref()
            .is_some_and(|old| old.offer_id == connection.offer_id)
            && matches!(
                decision.status,
                DecisionStatus::Pending | DecisionStatus::Approved
            )
        {
            decision.status = DecisionStatus::Ended;
            decision.ended_at_ms = Some(now);
            decision.expires_at_ms = now + DURATION_MS;
        }
    }
    anyhow::ensure!(
        file.decisions.len() < MAX_DECISIONS,
        "hosted egress decisions full"
    );
    let id = format!("model-egress-{:032x}", rand::random::<u128>());
    file.decisions.push(EgressDecision {
        id: id.clone(),
        scope: scope.clone(),
        connection: Some(connection.clone()),
        requested_by_proof: proof.map(ToString::to_string),
        owner_proof_binding_id: None,
        requested_at_ms: now,
        decided_at_ms: None,
        ended_at_ms: None,
        expires_at_ms: now + DURATION_MS,
        status: DecisionStatus::Pending,
    });
    write(data_dir, &file)?;
    Ok(id)
}

pub(super) fn approve(data_dir: &Path, id: &str, proof: &str) -> anyhow::Result<()> {
    let principal = crate::auth::load_principal_for_proof_binding(data_dir, proof)?;
    crate::auth::ensure_proof_binding_not_revoked(&principal)?;
    anyhow::ensure!(
        crate::auth::is_admin(&principal) && principal.proof_binding.passkey.is_some(),
        "hosted egress owner unavailable"
    );
    let _guard = lock().lock().unwrap_or_else(|error| error.into_inner());
    let now = now_ms()?;
    let mut file = read(data_dir)?;
    let decision = file
        .decisions
        .iter_mut()
        .find(|decision| decision.id == id)
        .ok_or_else(|| anyhow::anyhow!("hosted egress request unavailable"))?;
    let requested_matches = match decision.requested_by_proof.as_deref() {
        None => true,
        Some(requested) if requested == proof => true,
        Some(requested) if requested.starts_with("proof:signin-wallet:") => {
            crate::auth::load_principal_for_proof_binding(data_dir, requested)
                .is_ok_and(|requester| requester.principal_id == principal.principal_id)
        }
        Some(_) => false,
    };
    anyhow::ensure!(
        decision.status == DecisionStatus::Pending && decision.expires_at_ms > now,
        "hosted egress request is no longer pending"
    );
    anyhow::ensure!(requested_matches, crate::api::gateway::NO_ANSWER_NOW);
    validate_scope(&decision.scope)?;
    decision.status = DecisionStatus::Approved;
    decision.owner_proof_binding_id = Some(proof.to_string());
    decision.decided_at_ms = Some(now);
    decision.expires_at_ms = if decision.connection.is_some() {
        u64::MAX
    } else {
        now + DURATION_MS
    };
    write(data_dir, &file)
}

pub(super) fn deny(data_dir: &Path, id: &str, proof: &str) -> anyhow::Result<()> {
    let principal = crate::auth::load_principal_for_proof_binding(data_dir, proof)?;
    crate::auth::ensure_proof_binding_not_revoked(&principal)?;
    anyhow::ensure!(
        crate::auth::is_admin(&principal)
            && (principal.proof_binding.passkey.is_some()
                || principal
                    .proof_binding_id
                    .starts_with("proof:signin-wallet:")),
        "hosted egress owner unavailable"
    );
    let _guard = lock().lock().unwrap_or_else(|error| error.into_inner());
    let mut file = read(data_dir)?;
    let decision = file
        .decisions
        .iter_mut()
        .find(|decision| decision.id == id)
        .ok_or_else(|| anyhow::anyhow!("hosted egress request unavailable"))?;
    anyhow::ensure!(
        decision.status == DecisionStatus::Pending && decision.expires_at_ms > now_ms()?,
        "hosted egress request is no longer pending"
    );
    decision.status = DecisionStatus::Denied;
    decision.decided_at_ms = Some(now_ms()?);
    write(data_dir, &file)
}

pub(super) fn end_decision(data_dir: &Path, id: &str, proof: &str) -> anyhow::Result<()> {
    let principal = crate::auth::load_principal_for_proof_binding(data_dir, proof)?;
    crate::auth::ensure_proof_binding_not_revoked(&principal)?;
    anyhow::ensure!(
        crate::auth::is_admin(&principal)
            && (principal.proof_binding.passkey.is_some()
                || principal
                    .proof_binding_id
                    .starts_with("proof:signin-wallet:")),
        "hosted egress owner unavailable"
    );
    let _guard = lock().lock().unwrap_or_else(|error| error.into_inner());
    let now = now_ms()?;
    let mut file = read(data_dir)?;
    let decision = file
        .decisions
        .iter_mut()
        .find(|decision| decision.id == id)
        .ok_or_else(|| anyhow::anyhow!("hosted egress decision unavailable"))?;
    anyhow::ensure!(
        matches!(
            decision.status,
            DecisionStatus::Pending | DecisionStatus::Approved
        ) && decision.expires_at_ms > now,
        "hosted egress decision is no longer active"
    );
    decision.status = DecisionStatus::Ended;
    decision.ended_at_ms = Some(now);
    if decision.connection.is_some() {
        decision.expires_at_ms = now + DURATION_MS;
    }
    write(data_dir, &file)
}

pub(super) fn endable_decision_offer_id(
    data_dir: &Path,
    id: &str,
    proof: &str,
) -> anyhow::Result<String> {
    let principal = crate::auth::load_principal_for_proof_binding(data_dir, proof)?;
    crate::auth::ensure_proof_binding_not_revoked(&principal)?;
    anyhow::ensure!(
        crate::auth::is_admin(&principal)
            && (principal.proof_binding.passkey.is_some()
                || principal
                    .proof_binding_id
                    .starts_with("proof:signin-wallet:")),
        "hosted egress owner unavailable"
    );
    let _guard = lock().lock().unwrap_or_else(|error| error.into_inner());
    let file = read(data_dir)?;
    let decision = file
        .decisions
        .iter()
        .find(|decision| decision.id == id)
        .ok_or_else(|| anyhow::anyhow!("hosted egress decision unavailable"))?;
    anyhow::ensure!(
        matches!(
            decision.status,
            DecisionStatus::Pending | DecisionStatus::Approved
        ) && decision.expires_at_ms > now_ms()?,
        "hosted egress decision is no longer active"
    );
    Ok(decision.scope.offer_id.clone())
}

pub(super) fn inbox_history(data_dir: &Path) -> anyhow::Result<Vec<HostedRouteSummary>> {
    let now = now_ms()?;
    let file = read(data_dir)?;
    let mut decisions = file.decisions;
    let mut known = decisions
        .iter()
        .map(|decision| decision.id.clone())
        .collect::<std::collections::HashSet<_>>();
    for bytes in recent_hosted_egress_history(data_dir, 256)? {
        let archived: EgressDecision = serde_json::from_slice(&bytes)?;
        if known.insert(archived.id.clone()) {
            decisions.push(archived);
        }
    }
    decisions.sort_by_key(|decision| decision.requested_at_ms);
    decisions
        .iter()
        .rev()
        .map(|decision| {
            validate_scope(&decision.scope)?;
            let url = Url::parse(&decision.scope.url)?;
            let status = if decision.expires_at_ms <= now
                && matches!(
                    decision.status,
                    DecisionStatus::Pending | DecisionStatus::Approved
                ) {
                "expired"
            } else {
                match decision.status {
                    DecisionStatus::Pending => "pending",
                    DecisionStatus::Approved => "approved",
                    DecisionStatus::Denied => "denied",
                    DecisionStatus::Ended => "ended",
                }
            };
            Ok(HostedRouteSummary {
                id: decision.id.clone(),
                connection: decision.connection.is_some(),
                provider: decision.scope.provider.clone(),
                offer_id: decision.scope.offer_id.clone(),
                method: decision.scope.method.clone(),
                origin: decision.scope.origin.clone(),
                path: url.path().to_string(),
                url_sha256: hex::encode(Sha256::digest(decision.scope.url.as_bytes())),
                recipient: decision.scope.recipient.clone(),
                payer: decision.scope.payer.clone(),
                purpose: decision.scope.purpose.clone(),
                status,
                requested_at: decision.requested_at_ms / 1000,
                decided_at: decision.decided_at_ms.map(|value| value / 1000),
                ended_at: decision.ended_at_ms.map(|value| value / 1000),
                expires_at: if decision.connection.is_some()
                    && decision.status == DecisionStatus::Approved
                {
                    0
                } else {
                    decision.expires_at_ms / 1000
                },
            })
        })
        .collect()
}

/// Current decisions as Home events compare them: a request, decision, End or
/// expiry changes what Inbox and System show for hosted access.
pub(super) fn realtime_signature(data_dir: &Path) -> anyhow::Result<Vec<String>> {
    let now = now_ms()?;
    Ok(read(data_dir)?
        .decisions
        .iter()
        .map(|decision| {
            format!(
                "hosted-route:{}:{:?}:{}",
                decision.id,
                decision.status,
                decision.expires_at_ms <= now
            )
        })
        .collect())
}

/// Ids of decisions that still carry authority; grants of any other decision are dead.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn approved_ids(data_dir: &Path) -> anyhow::Result<std::collections::HashSet<String>> {
    let file = read(data_dir)?;
    let now = now_ms()?;
    Ok(file
        .decisions
        .into_iter()
        .filter(|decision| {
            decision.status == DecisionStatus::Approved && decision.expires_at_ms > now
        })
        .map(|decision| decision.id)
        .collect())
}

pub(super) fn active(
    data_dir: &Path,
    scope: &EgressScope,
    proof: Option<&str>,
) -> anyhow::Result<ActiveDecision> {
    validate_scope(scope)?;
    let file = read(data_dir)?;
    let now = now_ms()?;
    let decision = file
        .decisions
        .iter()
        .find(|decision| {
            decision.connection.is_none()
                && decision.scope == *scope
                && decision.status == DecisionStatus::Approved
                && decision.expires_at_ms > now
                && decision
                    .requested_by_proof
                    .as_deref()
                    .is_none_or(|requested| Some(requested) == proof)
        })
        .ok_or_else(|| anyhow::anyhow!("hosted egress decision unavailable"))?;
    let owner = decision
        .owner_proof_binding_id
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("hosted egress owner unavailable"))?;
    let principal = crate::auth::load_principal_for_proof_binding(data_dir, owner)?;
    crate::auth::ensure_proof_binding_not_revoked(&principal)?;
    anyhow::ensure!(
        crate::auth::is_admin(&principal) && principal.proof_binding.passkey.is_some(),
        "hosted egress owner unavailable"
    );
    Ok(ActiveDecision {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        id: decision.id.clone(),
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        owner_proof_binding_id: owner.to_string(),
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        expires_at_ms: decision.expires_at_ms,
    })
}

pub(super) fn active_connection(
    data_dir: &Path,
    scope: &EgressScope,
    connection: &ConnectionScope,
    proof: Option<&str>,
) -> anyhow::Result<ActiveDecision> {
    validate_connection(scope, connection)?;
    let file = read(data_dir)?;
    let now = now_ms()?;
    let decision = file
        .decisions
        .iter()
        .rev()
        .find(|decision| {
            decision.connection.as_ref() == Some(connection)
                && decision.status == DecisionStatus::Approved
                && decision.expires_at_ms > now
                && proof.is_none_or(|proof| {
                    decision
                        .requested_by_proof
                        .as_deref()
                        .is_none_or(|requested| requested == proof)
                })
        })
        .ok_or_else(|| anyhow::anyhow!("hosted connection decision unavailable"))?;
    let owner = decision
        .owner_proof_binding_id
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("hosted egress owner unavailable"))?;
    let principal = crate::auth::load_principal_for_proof_binding(data_dir, owner)?;
    crate::auth::ensure_proof_binding_not_revoked(&principal)?;
    anyhow::ensure!(
        crate::auth::is_admin(&principal) && principal.proof_binding.passkey.is_some(),
        "hosted egress owner unavailable"
    );
    Ok(ActiveDecision {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        id: decision.id.clone(),
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        owner_proof_binding_id: owner.to_string(),
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        expires_at_ms: decision.expires_at_ms,
    })
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn connection_state(
    data_dir: &Path,
    scope: &EgressScope,
    connection: &ConnectionScope,
) -> anyhow::Result<&'static str> {
    validate_connection(scope, connection)?;
    let file = read(data_dir)?;
    let now = now_ms()?;
    let Some(decision) = file.decisions.iter().rev().find(|decision| {
        decision.connection.as_ref() == Some(connection) && decision.expires_at_ms > now
    }) else {
        return Ok("none");
    };
    Ok(match decision.status {
        DecisionStatus::Approved
            if active_connection(data_dir, scope, connection, None).is_ok() =>
        {
            "approved"
        }
        DecisionStatus::Pending => "pending",
        _ => "none",
    })
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn refusal_state(
    data_dir: &Path,
    scope: &EgressScope,
    connection: Option<&ConnectionScope>,
) -> anyhow::Result<Option<&'static str>> {
    validate_scope(scope)?;
    if let Some(connection) = connection {
        validate_connection(scope, connection)?;
    }
    let now = now_ms()?;
    let file = read(data_dir)?;
    let latest = file.decisions.iter().rev().find(|decision| {
        decision.expires_at_ms > now
            && if let Some(connection) = connection {
                decision.connection.as_ref() == Some(connection)
            } else {
                decision.connection.is_none() && decision.scope == *scope
            }
    });
    Ok(latest.and_then(|decision| match decision.status {
        DecisionStatus::Pending => Some("pending"),
        DecisionStatus::Denied => Some("denied"),
        DecisionStatus::Ended => Some("ended"),
        DecisionStatus::Approved => None,
    }))
}

pub(super) fn end_offer(data_dir: &Path, offer_id: &str) -> anyhow::Result<usize> {
    let _guard = lock().lock().unwrap_or_else(|error| error.into_inner());
    let mut file = read(data_dir)?;
    let mut ended = 0;
    let now = now_ms()?;
    for decision in &mut file.decisions {
        if decision.scope.offer_id == offer_id
            && matches!(
                decision.status,
                DecisionStatus::Pending | DecisionStatus::Approved
            )
        {
            decision.status = DecisionStatus::Ended;
            decision.ended_at_ms = Some(now);
            if decision.connection.is_some() {
                decision.expires_at_ms = now + DURATION_MS;
            }
            ended += 1;
        }
    }
    if ended > 0 {
        write(data_dir, &file)?;
    }
    Ok(ended)
}

pub(super) fn offer_state(data_dir: &Path, offer_id: &str) -> anyhow::Result<&'static str> {
    let now = now_ms()?;
    let file = read(data_dir)?;
    let mut pending = false;
    for decision in file.decisions.iter().rev() {
        if decision.scope.offer_id != offer_id || decision.expires_at_ms <= now {
            continue;
        }
        match decision.status {
            DecisionStatus::Approved => {
                let approved = if let Some(connection) = &decision.connection {
                    active_connection(
                        data_dir,
                        &decision.scope,
                        connection,
                        decision.requested_by_proof.as_deref(),
                    )
                } else {
                    active(
                        data_dir,
                        &decision.scope,
                        decision.requested_by_proof.as_deref(),
                    )
                };
                if approved.is_ok() {
                    return Ok("approved");
                }
            }
            DecisionStatus::Pending => pending = true,
            DecisionStatus::Denied | DecisionStatus::Ended => {}
        }
    }
    Ok(if pending { "pending" } else { "none" })
}

/// The effects a run can send, and the adapter kind each one runs on.
pub(crate) fn offer_run_matches(effect: &str, kind: &str) -> bool {
    matches!(
        (effect, kind),
        ("text", "open_ai_compatible_text")
            | ("responses", "open_ai_responses_text")
            | ("decisions", "open_router_decisions")
            | (
                "job_create" | "job_status" | "job_cancel",
                "http_job_artifact"
            )
    )
}

pub(super) fn configuration_id_with_fixture_ca(base: String, ca_pem: Option<&str>) -> String {
    match ca_pem {
        Some(pem) => hex::encode(Sha256::digest(
            serde_json::to_vec(&(base, hex::encode(Sha256::digest(pem.as_bytes()))))
                .expect("configuration identity is serializable"),
        )),
        None => base,
    }
}

pub(super) fn configuration_identity(
    adapter: &serde_json::Value,
    credential: Option<&str>,
    url: &Url,
    fixture_ca_pem: Option<&str>,
) -> anyhow::Result<String> {
    let base = hex::encode(Sha256::digest(serde_json::to_vec(&(adapter, credential))?));
    let ca = (url.scheme() == "https" && url.host_str() == Some("127.0.0.1"))
        .then_some(fixture_ca_pem)
        .flatten();
    Ok(configuration_id_with_fixture_ca(base, ca))
}

pub(super) fn chat_url_for_offer(
    adapter: &serde_json::Value,
    fixtures: Option<&HostedValidateFixtures>,
) -> anyhow::Result<String> {
    let mut url = adapter["api_url"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("hosted URL unavailable"))?
        .to_string();
    if let Some(fixtures) = fixtures {
        url = match adapter["hosted"]["backend_provider_label"].as_str() {
            Some("OpenRouter") => fixtures
                .openrouter_chat_url
                .as_ref()
                .map(|value| value.as_str().to_string())
                .unwrap_or(url),
            Some("Venice") => fixtures
                .venice_chat_url
                .as_ref()
                .map(|value| value.as_str().to_string())
                .unwrap_or(url),
            _ => url,
        };
    }
    Ok(url)
}

/// The offer's adapter kind, and the configuration id the broker would send
/// for each effect that kind can run. Absent when the offer cannot be read.
pub(crate) fn current_run_configurations(
    data_dir: &Path,
    offer_id: &str,
) -> Option<(String, Vec<(String, String)>)> {
    let offers = load_model_provider_operator_offers(data_dir).ok()?;
    let offer = offers
        .iter()
        .find(|offer| offer["id"] == offer_id && offer["enabled"] != false)?;
    let adapter = &offer["adapter"];
    let kind = adapter["kind"].as_str()?.to_string();
    let fixtures = load_hosted_validate_fixtures(data_dir).ok()?;
    let mut runs = Vec::new();
    for effect in [
        "text",
        "responses",
        "decisions",
        "job_create",
        "job_status",
        "job_cancel",
    ] {
        if !offer_run_matches(effect, &kind) {
            continue;
        }
        let (raw_url, credential) = if matches!(effect, "text" | "responses" | "decisions") {
            let url = chat_url_for_offer(adapter, fixtures.as_ref()).ok()?;
            let credential = read_hosted_secret(data_dir, offer_id).ok()?;
            (url, credential)
        } else {
            let field = match effect {
                "job_create" => "create_url",
                "job_status" => "status_url",
                _ => "cancel_url",
            };
            let url = adapter[field].as_str()?.to_string();
            let credential = adapter["bearer_token"].as_str().map(str::to_string);
            (url, credential)
        };
        let url = Url::parse(&raw_url).ok()?;
        let ca = fixtures
            .as_ref()
            .and_then(|value| value.loopback_ca_pem.as_deref());
        let configuration =
            configuration_identity(adapter, credential.as_deref(), &url, ca).ok()?;
        runs.push((effect.to_string(), configuration));
    }
    if runs.is_empty() {
        return None;
    }
    Some((kind, runs))
}

/// The policy string the broker hashes into a connection revision.
pub(super) const HOSTED_CONNECTION_POLICY: &str =
    "hosted-connection-policy-v1:validate_models,validate_access,text,responses,decisions";

pub(super) fn connection_revision(
    provider: &str,
    origin: &str,
    credential: &str,
    ca_pem: Option<&str>,
) -> anyhow::Result<String> {
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(&(
        HOSTED_CONNECTION_POLICY,
        provider,
        origin,
        credential,
        ca_pem,
    ))?)))
}

/// The connection the broker sends for this offer's chat route, and a scope
/// that names that same offer, provider and origin. The revision matches
/// `connection_scope` on the text, responses, or decisions send.
pub(super) fn broker_text_connection(
    data_dir: &Path,
    offer_id: &str,
) -> Option<(EgressScope, ConnectionScope)> {
    let offers = load_model_provider_operator_offers(data_dir).ok()?;
    let offer = offers
        .iter()
        .find(|offer| offer["id"] == offer_id && offer["enabled"] != false)?;
    let adapter = &offer["adapter"];
    let kind = adapter["kind"].as_str().unwrap_or_default();
    let effect = ["text", "responses", "decisions"]
        .into_iter()
        .find(|effect| offer_run_matches(effect, kind))?;
    let fixtures = load_hosted_validate_fixtures(data_dir).ok()?;
    let raw = chat_url_for_offer(adapter, fixtures.as_ref()).ok()?;
    let url = Url::parse(&raw).ok()?;
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return None;
    }
    let credential = read_hosted_secret(data_dir, offer_id).ok()??;
    let provider = adapter["hosted"]["backend_provider_label"]
        .as_str()
        .filter(|label| !label.is_empty())
        .unwrap_or("Hosted model")
        .to_string();
    let fixture_ca_pem = if url.scheme() == "https" && url.host_str() == Some("127.0.0.1") {
        fixtures
            .as_ref()
            .and_then(|fixture| fixture.loopback_ca_pem.clone())
    } else {
        None
    };
    let origin = url.origin().ascii_serialization();
    let revision = connection_revision(
        provider.as_str(),
        origin.as_str(),
        credential.as_str(),
        fixture_ca_pem.as_deref(),
    )
    .ok()?;
    let configuration_id = configuration_identity(
        adapter,
        Some(credential.as_str()),
        &url,
        fixture_ca_pem.as_deref(),
    )
    .ok()?;
    let recipient = url.host_str()?.to_string();
    let purpose = if effect == "decisions" {
        "Ask Jev for advice"
    } else {
        "Send an Assistant prompt"
    };
    let connection = ConnectionScope {
        version: 1,
        offer_id: offer_id.to_string(),
        provider: provider.clone(),
        origin: origin.clone(),
        revision,
    };
    let scope = EgressScope {
        offer_id: offer_id.to_string(),
        effect: effect.into(),
        method: "POST".into(),
        url: raw,
        origin,
        recipient,
        payer: "this Home".into(),
        provider,
        purpose: purpose.into(),
        configuration_id,
    };
    Some((scope, connection))
}

/// The offer has an approval for this owner's proof that has not ended.
/// A hosted connection-v1 offer matches the connection the broker sends.
/// Any other offer matches a run effect with no connection, and that
/// effect's current configuration. The requester is this owner or unnamed.
/// Both reads finish before the decision lock.
pub(crate) fn approved_for_owner(data_dir: &Path, offer_id: &str, owner_proof: &str) -> bool {
    let uses_connection = offer_id.starts_with("model:hosted-")
        && super::model_provider_config::offer_uses_connection_authority(data_dir, offer_id)
            .unwrap_or(false);
    let connection = uses_connection
        .then(|| broker_text_connection(data_dir, offer_id))
        .flatten();
    if uses_connection && connection.is_none() {
        return false;
    }
    let runs = if uses_connection {
        None
    } else {
        current_run_configurations(data_dir, offer_id)
    };
    if !uses_connection && runs.is_none() {
        return false;
    }
    let _guard = lock().lock().unwrap_or_else(|error| error.into_inner());
    let (Ok(now), Ok(file)) = (now_ms(), read(data_dir)) else {
        return false;
    };
    file.decisions.iter().any(|decision| {
        let requester = decision
            .requested_by_proof
            .as_deref()
            .is_none_or(|requested| requested == owner_proof);
        decision.scope.offer_id == offer_id
            && decision.status == DecisionStatus::Approved
            && decision.expires_at_ms > now
            && decision.owner_proof_binding_id.as_deref() == Some(owner_proof)
            && requester
            && if let Some((_, connection)) = connection.as_ref() {
                decision.connection.as_ref() == Some(connection)
            } else {
                let Some((kind, runs)) = runs.as_ref() else {
                    return false;
                };
                decision.connection.is_none()
                    && offer_run_matches(&decision.scope.effect, kind)
                    && runs.iter().any(|(effect, configuration)| {
                        decision.scope.effect == *effect
                            && decision.scope.configuration_id == *configuration
                    })
            }
    })
}

/// Stages the pending connection the broker would send for this saved offer.
#[cfg(test)]
pub(crate) fn stage_broker_connection_request(
    data_dir: &Path,
    offer_id: &str,
) -> anyhow::Result<String> {
    let (scope, connection) = broker_text_connection(data_dir, offer_id)
        .ok_or_else(|| anyhow::anyhow!("hosted connection unavailable"))?;
    request_connection(data_dir, &scope, &connection, None)
}

/// Writes one approved text decision for `offer_id` under `owner_proof`.
#[cfg(all(test, unix))]
pub(crate) fn plant_offer_approval(
    data_dir: &Path,
    offer_id: &str,
    owner_proof: &str,
    expires_at_ms: u64,
) {
    plant_offer_decision(data_dir, offer_id, owner_proof, expires_at_ms, "text");
}

/// Writes one approved decision whose effect is `effect`. The stored
/// configuration is the planted text offer's current one.
#[cfg(all(test, unix))]
pub(crate) fn plant_offer_decision(
    data_dir: &Path,
    offer_id: &str,
    owner_proof: &str,
    expires_at_ms: u64,
    effect: &str,
) {
    seed_text_offer(data_dir, offer_id, "fixture/model");
    let configuration = text_configuration(data_dir, offer_id);
    write_planted_decision(
        data_dir,
        offer_id,
        owner_proof,
        expires_at_ms,
        effect,
        &configuration,
    );
}

/// Replaces the planted offer's model and leaves the stored decision as it is.
#[cfg(all(test, unix))]
pub(crate) fn reseed_text_offer_model(data_dir: &Path, offer_id: &str, model: &str) {
    seed_text_offer(data_dir, offer_id, model);
}

#[cfg(all(test, unix))]
fn seed_text_offer(data_dir: &Path, offer_id: &str, model: &str) {
    crate::api::model_provider_config::seed_model_provider_operator_offers_for_test(
        data_dir,
        vec![serde_json::json!({
            "id": offer_id,
            "title": "Fixture",
            "operation": "text.generate",
            "input_modalities": ["text/plain"],
            "output_modalities": ["text/plain"],
            "enabled": true,
            "adapter": {
                "kind": "open_ai_compatible_text",
                "api_url": "https://openrouter.ai/api/v1/chat/completions",
                "api_key": "sk-plant",
                "model": model,
                "hosted": {
                    "backend_provider_label": "OpenRouter",
                    "selection_mode": "pinned",
                    "privacy_policy_ref": "fixture:privacy:v1",
                    "terms_ref": "fixture:terms:v1",
                    "upstream_routing_fallback_assertion": "operator_asserted_disabled"
                }
            }
        })],
    )
    .unwrap();
}

#[cfg(all(test, unix))]
fn text_configuration(data_dir: &Path, offer_id: &str) -> String {
    current_run_configurations(data_dir, offer_id)
        .and_then(|(_kind, runs)| {
            runs.into_iter()
                .find(|(effect, _)| effect == "text")
                .map(|(_, configuration)| configuration)
        })
        .expect("planted text offer has a configuration")
}

#[cfg(all(test, unix))]
fn write_planted_decision(
    data_dir: &Path,
    offer_id: &str,
    owner_proof: &str,
    expires_at_ms: u64,
    effect: &str,
    configuration: &str,
) {
    let file = DecisionFile {
        schema: SCHEMA.into(),
        decisions: vec![EgressDecision {
            id: "model-egress-plant".into(),
            scope: EgressScope {
                offer_id: offer_id.into(),
                effect: effect.into(),
                method: "POST".into(),
                url: "https://openrouter.ai/api/v1/chat/completions".into(),
                origin: "https://openrouter.ai".into(),
                recipient: "openrouter.ai".into(),
                payer: "this Home".into(),
                provider: "OpenRouter".into(),
                purpose: effect.into(),
                configuration_id: configuration.into(),
            },
            connection: None,
            requested_by_proof: None,
            owner_proof_binding_id: Some(owner_proof.into()),
            requested_at_ms: 1,
            decided_at_ms: Some(1),
            ended_at_ms: None,
            expires_at_ms,
            status: DecisionStatus::Approved,
        }],
    };
    write(data_dir, &file).unwrap();
}
