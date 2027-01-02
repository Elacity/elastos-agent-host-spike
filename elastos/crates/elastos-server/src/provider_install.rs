//! CID-bound provider approval and confined activation.
#[cfg(unix)]
use crate::auth_state_files as custody;
use crate::bundle_admission::{stored_provider_surface, BundleAuthoritySurface};
use anyhow::Context;
use elastos_common::localhost::canonicalize_resource_uri;
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::sync::OnceLock;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
#[cfg(unix)]
const SCHEMA: &str = "elastos.provider.install-grants/v1";
pub(crate) const FILE: &str = "ElastOS/System/Auth/provider-install-grants.json";
#[cfg(unix)]
pub(crate) const MAX_BYTES: usize = 256 * 1024;
#[cfg(unix)]
const MAX_PENDING: usize = 64;
#[cfg(unix)]
const MAX_GRANTS: usize = 128;
const MAX_OPERATIONS: usize = 16_384;
const MAX_UPDATE_CARD_RIGHTS: usize = 8;
const MAX_UPDATE_CARD_RULES_PER_RIGHT: usize = 4;
const MAX_UPDATE_CARD_RULE_CHARS: usize = 160;
const MAX_UPDATE_CARD_RIGHT_ID_CHARS: usize = 64;
/// Counts what this process saved, so its watcher starts a new grant at once.
static SAVED: std::sync::LazyLock<tokio::sync::watch::Sender<u64>> =
    std::sync::LazyLock::new(Default::default);
/// How soon the watcher sees a grant that another process saved.
const SAVED_ELSEWHERE_LOOK: std::time::Duration = std::time::Duration::from_secs(1);
const WATCHER_SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
pub(crate) const LIVE_START_ATTEMPTS: u32 = 4;
const LIVE_START_TRACKED: usize = 128;
pub(crate) const LIVE_START_BACKOFF_FLOOR: std::time::Duration = std::time::Duration::from_secs(2);
const LIVE_START_BACKOFF_CEILING: std::time::Duration = std::time::Duration::from_secs(60);
#[cfg(unix)]
const APPROVAL_FIELD_RESERVE_BYTES: usize = 512;
pub(crate) const MAX_REQUEST_BYTES: usize = 64 * 1024;
pub(crate) const APPROVE: &str = "provider.install.approve";
/// Admission lets only a connection module (`BundleKind::CarrierLibrary`) claim it.
pub(crate) const CONNECTION_SCHEME: &str = "carrier";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[rustfmt::skip]
pub(crate) struct InstallRequest {
    pub bundle_cid: String, pub publisher_did: String, pub scheme: String,
    pub operations: Vec<String>, pub asks: Vec<String>, pub rights: Vec<String>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[rustfmt::skip]
pub(crate) struct Grant {
    pub request: InstallRequest, pub granted_by_principal_id: String, pub proof_binding_id: String, pub granted_at: u64,
    // Authoritative signed approval, saved atomically with its grant. Auth audit is a projection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_approval: Option<elastos_runtime::auth::RuntimeAuditEventV1>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[rustfmt::skip]
pub(crate) struct Store {
    schema: String, pub pending: BTreeMap<String, InstallRequest>, pub grants: BTreeMap<String, Grant>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub replacements: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub update_cards: BTreeMap<String, InstallRequest>,
}
#[cfg(unix)]
#[rustfmt::skip]
fn empty() -> Store { Store { schema: SCHEMA.into(), pending: BTreeMap::new(), grants: BTreeMap::new(), replacements: BTreeMap::new(), update_cards: BTreeMap::new() } }

// Keep the process lock and the file lock across the caller's step-up, audit and commit.
#[cfg(unix)]
#[rustfmt::skip]
pub(crate) fn with_store<T>(data: &Path, create: bool, effect: impl FnOnce(&mut Store) -> anyhow::Result<(T, bool)>) -> anyhow::Result<T> {
    use std::{fs::OpenOptions, io::Read, os::unix::fs::OpenOptionsExt};
    static LOCKS: custody::HomeMutexes = OnceLock::new();
    let _guard = custody::home_mutex(&LOCKS, data).lock().map_err(|_| anyhow::anyhow!("provider install lock failed"))?;
    let path = data.join(FILE);
    if !create && matches!(std::fs::symlink_metadata(&path), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
        return effect(&mut empty()).map(|(result, _)| result);
    }
    if create { std::fs::create_dir_all(data)?; }
    custody::ensure_regular_auth_parent(data, path.parent().context("provider install parent missing")?)?;
    let _file = crate::host_lock::FileLock::exclusive(custody::open_regular_lock_file(&path.with_extension("json.lock"), "provider install")?)?;
    let mut store = match OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(&path) {
        Ok(file) => {
            anyhow::ensure!(file.metadata()?.is_file(), "provider install store must be regular");
            let mut bytes = Vec::new(); file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes)?;
            anyhow::ensure!(bytes.len() <= MAX_BYTES, "provider install store is full");
            serde_json::from_slice::<Store>(&bytes)?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => empty(),
        Err(e) => return Err(e.into()),
    };
    anyhow::ensure!(store.schema == SCHEMA && store.pending.len() <= MAX_PENDING && store.update_cards.len() <= MAX_PENDING && grant_count(&store) <= MAX_GRANTS, "invalid provider install store");
    let (result, changed) = effect(&mut store)?;
    if changed {
        validate_store(&store)?;
        custody::write_secret_json_atomic(&path, &store)?;
        SAVED.send_modify(|saves| *saves += 1);
    }
    Ok(result)
}
// A retained predecessor and its approved successor occupy one provider slot.
// The byte limit still reserves both signed grants until settlement.
#[cfg(unix)]
fn grant_count(store: &Store) -> usize {
    let predecessors: std::collections::BTreeSet<_> = store
        .replacements
        .iter()
        .filter(|(new, old)| {
            new != old && store.grants.contains_key(*new) && store.grants.contains_key(*old)
        })
        .map(|(_, old)| old)
        .collect();
    store.grants.len() - predecessors.len()
}
#[cfg(unix)]
pub(crate) fn validate_store(store: &Store) -> anyhow::Result<()> {
    anyhow::ensure!(
        store.pending.len() <= MAX_PENDING
            && store.update_cards.len() <= MAX_PENDING
            && grant_count(store) <= MAX_GRANTS
            && serde_json::to_vec_pretty(store)?.len() <= MAX_BYTES,
        "provider install store is full"
    );
    Ok(())
}
// Reserve every pending card's fully approved shape, so approval order cannot
// consume another card's headroom. Use the same pretty serializer as custody.
#[cfg(unix)]
fn validate_approval_capacity(store: &mut Store) -> anyhow::Result<()> {
    const INBOX: &str = "localhost://inbox";
    let pending = std::mem::take(&mut store.pending);
    for (cid, request) in &pending {
        // Size both copies of an Inbox ask with the longer spelling. Keep
        // the stored request and the bytes used for step-up intact.
        let mut request = request.clone();
        for ask in &mut request.asks {
            let end = ask.rfind(" (").unwrap_or(ask.len());
            if elastos_common::localhost::canonicalize_resource_uri(&ask[..end]) == INBOX {
                ask.replace_range(..end, INBOX);
            }
        }
        // Runtime-minted person/session ids fit 69 bytes; passkey proof ids
        // include an RP id capped at 253 bytes (auth.rs). 512 control bytes
        // conservatively cover each field, including worst-case JSON escaping.
        let identity = "\0".repeat(APPROVAL_FIELD_RESERVE_BYTES);
        let event = elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.into(),
            event_id: format!("audit:{}", "f".repeat(32)),
            event_type: "provider.install.approved".into(),
            principal_id: Some(identity.clone()),
            proof_binding_id: Some(identity.clone()),
            session_id: Some(identity.clone()),
            challenge_id: Some(cid.clone()),
            capsule_id: Some(INBOX.into()),
            result: "approved".into(),
            reason: serde_json::to_string(&request)?,
            occurred_at: u64::MAX,
            // Ed25519 did:key and base64 signature fit within these bounds.
            signer_did: Some(identity.clone()),
            signature: Some(identity.clone()),
        };
        store.grants.insert(
            cid.clone(),
            Grant {
                request,
                granted_by_principal_id: identity.clone(),
                proof_binding_id: identity,
                granted_at: u64::MAX,
                signed_approval: Some(event),
            },
        );
    }
    let result = validate_store(store);
    for cid in pending.keys() {
        store.grants.remove(cid);
    }
    store.pending = pending;
    result
}
#[cfg(not(unix))]
fn validate_approval_capacity(_: &mut Store) -> anyhow::Result<()> {
    anyhow::bail!("provider install custody is unsupported")
}
#[cfg(not(unix))]
pub(crate) fn validate_store(_: &Store) -> anyhow::Result<()> {
    anyhow::bail!("provider install custody is unsupported")
}
#[cfg(not(unix))]
#[rustfmt::skip]
pub(crate) fn with_store<T>(_: &Path, _: bool, _: impl FnOnce(&mut Store) -> anyhow::Result<(T, bool)>) -> anyhow::Result<T> { Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "provider install custody is unsupported").into()) }
#[rustfmt::skip]
fn install_request_from_surface(cid: &str, publisher: &str, surface: &BundleAuthoritySurface) -> anyhow::Result<InstallRequest> {
    let authority = surface.authority.as_ref().context("provider authority missing")?;
    let scheme = surface.provider_scheme()?;
    if is_outside(scheme) {
        let word = elastos_common::outside_service::parse(scheme).map(|name| name.word);
        let own = word.and_then(|word| crate::outside_services::full_name(publisher, word).ok());
        anyhow::ensure!(own.as_deref() == Some(scheme), say!("server.this_name_belongs_to_another_publisher"));
    }
    anyhow::ensure!(authority.capabilities.iter().map(|c| c.operations.len()).sum::<usize>() <= MAX_OPERATIONS,
        "provider {} install operations exceed MAX_OPERATIONS ({MAX_OPERATIONS})", scheme);
    let sorted = |mut values: Vec<String>| { values.sort(); values.dedup(); values };
    let request = InstallRequest {
        bundle_cid: cid.into(), publisher_did: publisher.into(), scheme: scheme.into(),
        operations: sorted(authority.capabilities.iter().flat_map(|c| c.operations.clone()).collect()),
        asks: sorted(surface.needs.iter().map(|ask| format!("{} ({})", ask.resource, sorted(ask.actions.iter().map(|a| a.as_str().into()).collect()).join(", "))).collect()),
        rights: sorted(authority.rights.iter().map(|r| r.id.clone()).collect()),
    };
    // Value serialization is the exact canonical JSON byte count used by step-up.
    anyhow::ensure!(serde_json::to_vec(&serde_json::to_value(&request)?)?.len() <= MAX_REQUEST_BYTES, "install approval request exceeds the passkey request limit");
    Ok(request)
}

fn authority_unchanged(delta: &InstallRequest) -> bool {
    delta.scheme.is_empty()
        && delta.operations.is_empty()
        && delta.asks.is_empty()
        && delta.rights.is_empty()
}
fn bound_text(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let kept: String = chars.by_ref().take(max_chars).collect();
    let remaining = chars.count();
    if remaining == 0 {
        kept
    } else {
        format!("{kept}... (and {remaining} more chars)")
    }
}

fn added_rights(new: &BundleAuthoritySurface, old: &BundleAuthoritySurface) -> Vec<String> {
    let old = old
        .authority
        .as_ref()
        .map(|a| a.rights.as_slice())
        .unwrap_or_default();
    let mut entries = Vec::new();
    let mut extra_rights = 0usize;
    for right in new.authority.iter().flat_map(|a| &a.rights) {
        let prior = old.iter().find(|r| r.id == right.id);
        let added: Vec<_> = right
            .rules
            .iter()
            .filter(|r| !prior.is_some_and(|p| p.rules.contains(r)))
            .collect();
        if prior.is_none() || !added.is_empty() {
            if entries.len() < MAX_UPDATE_CARD_RIGHTS {
                let mut shown: Vec<String> = added
                    .iter()
                    .take(MAX_UPDATE_CARD_RULES_PER_RIGHT)
                    .map(|rule| bound_text(rule, MAX_UPDATE_CARD_RULE_CHARS))
                    .collect();
                let extra_rules = added.len().saturating_sub(MAX_UPDATE_CARD_RULES_PER_RIGHT);
                if extra_rules > 0 {
                    shown.push(format!("and {extra_rules} more"));
                }
                entries.push(format!(
                    "{}: {}",
                    bound_text(&right.id, MAX_UPDATE_CARD_RIGHT_ID_CHARS),
                    shown.join("; ")
                ));
            } else {
                extra_rights += 1;
            }
        }
    }
    if extra_rights > 0 {
        entries.push(format!("and {extra_rights} more"));
    }
    entries
}

fn added_asks(new: &InstallRequest, old: &InstallRequest) -> InstallRequest {
    let mut delta = new.clone();
    if new.scheme == old.scheme {
        delta.scheme.clear();
    }
    delta.operations.retain(|v| !old.operations.contains(v));
    delta.asks = new
        .asks
        .iter()
        .filter_map(|ask| {
            let (resource, actions) = ask.strip_suffix(')')?.rsplit_once(" (")?;
            // The approved text keeps the spelling it was signed with. A new
            // spelling of the same name asks for nothing new.
            let name = canonicalize_resource_uri(resource);
            let prior = old.asks.iter().find_map(|ask| {
                let (r, a) = ask.strip_suffix(')')?.rsplit_once(" (")?;
                (canonicalize_resource_uri(r) == name).then_some(a)
            });
            let added: Vec<_> = actions
                .split(", ")
                .filter(|a| !prior.is_some_and(|p| p.split(", ").any(|v| v == *a)))
                .collect();
            (!added.is_empty()).then(|| format!("{resource} ({})", added.join(", ")))
        })
        .collect();
    delta.rights.retain(|v| !old.rights.contains(v));
    delta
}

fn compute_update_card(
    data: &Path,
    request: &InstallRequest,
    old_request: &InstallRequest,
) -> anyhow::Result<InstallRequest> {
    let mut delta = added_asks(request, old_request);
    let Some(new) = stored_provider_surface(data, &request.bundle_cid)? else {
        anyhow::bail!("updated provider bundle missing");
    };
    let Some(old) = stored_provider_surface(data, &old_request.bundle_cid)? else {
        anyhow::bail!("previous provider bundle missing");
    };
    delta.rights = added_rights(&new.admitted.surface, &old.admitted.surface);
    Ok(delta)
}

pub(crate) struct PendingCard {
    pub request: InstallRequest,
    pub update: Option<anyhow::Result<InstallRequest>>,
}

pub(crate) fn pending_cards(data: &Path) -> anyhow::Result<Vec<PendingCard>> {
    enum PendingUpdate {
        Cached(InstallRequest),
        Fallback(InstallRequest),
    }

    let entries = with_store(data, false, |s| {
        let entries = s
            .pending
            .values()
            .cloned()
            .map(|request| {
                let update = s
                    .replacements
                    .get(&request.bundle_cid)
                    .and_then(|old| s.grants.get(old))
                    .map(|old| match s.update_cards.get(&request.bundle_cid) {
                        Some(card) => PendingUpdate::Cached(card.clone()),
                        None => PendingUpdate::Fallback(old.request.clone()),
                    });
                (request, update)
            })
            .collect::<Vec<_>>();
        Ok((entries, false))
    })?;
    Ok(entries
        .into_iter()
        .map(|(request, update)| PendingCard {
            update: update.map(|state| match state {
                PendingUpdate::Cached(card) => Ok(card),
                PendingUpdate::Fallback(old) => compute_update_card(data, &request, &old),
            }),
            request,
        })
        .collect())
}

#[rustfmt::skip]
pub(crate) fn stage_provider<T>(
    data: &Path,
    cid: &str,
    publisher: &str,
    surface: &BundleAuthoritySurface,
    name: Option<&str>,
    kind: crate::bundle_admission::BundleKind,
    persist: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let request = install_request_from_surface(cid, publisher, surface)?;
    let scheme = request.scheme.clone();
    let mut superseded = None;
    let staged = with_store(data, true, |store| {
        if let Some(prior) = store.pending.get(cid).or_else(|| store.grants.get(cid).map(|g| &g.request)) {
            anyhow::ensure!(prior.publisher_did == publisher, "provider publisher changed");
            ensure_scheme_free(store, &request)?;
            return Ok((persist()?, false));
        }
        // Staging checked the service version under the lifecycle lock. Replace
        // its waiting request in this same write, only if the new files persist.
        if is_outside(&scheme) {
            let older = store.pending.values().find(|old| {
                old.scheme == scheme && old.publisher_did == publisher
            });
            superseded = older.map(|old| old.bundle_cid.clone());
            if let Some(old) = &superseded {
                take_waiting(store, old);
            }
        }
        // A Carrier library is not a stdio child: the owner chooses one in
        // System. So a later library is a new install, not a replacement. Recording
        // `replacements` would leave that cutover unsettled: reconcile skips
        // the library, the next same-name library cannot stage, and
        // `watch_updates` keeps polling the successor.
        let name = name.filter(|_| kind != crate::bundle_admission::BundleKind::CarrierLibrary);
        let mut prior = None;
        if let Some(name) = name {
            for (old_cid, grant) in &store.grants {
                if grant.request.publisher_did != publisher {
                    continue;
                }
                let Some(bundle) = stored_provider_surface(data, &grant.request.bundle_cid)? else {
                    continue;
                };
                if bundle.admitted.manifest.name == name && bundle.admitted.kind == kind {
                    prior = Some((old_cid.clone(), grant.clone(), bundle));
                    break;
                }
            }
        }
        if let Some((old, mut grant, previous)) = prior {
            verify_signed_grant(data, &old, &grant)
                .context("provider_install_approval_invalid")?;
            anyhow::ensure!(!store.replacements.contains_key(&old) && !store.replacements.values().any(|cid| cid == &old), "provider update already pending");
            store.replacements.insert(cid.into(), old.clone());
            ensure_scheme_free(store, &request)?;
            let mut delta = added_asks(&request, &grant.request);
            delta.rights = added_rights(surface, &previous.admitted.surface);
            if authority_unchanged(&delta) && previous.approval_may_move {
                grant.request = request.clone();
                let mut event = grant.signed_approval.take().context("missing approval")?;
                event.challenge_id = Some(cid.into()); event.reason = serde_json::to_string(&request)?;
                grant.signed_approval = Some(sign_decision(data, event)?);
                store.grants.insert(cid.into(), grant);
                validate_store(store)?;
                validate_approval_capacity(store)?;
                return Ok((persist()?, true));
            }
            // Unchanged authority has an empty delta. A superseded provider
            // still needs a fresh approval, so the Inbox card is the full
            // request. A changed authority keeps only the added authority.
            let card = if authority_unchanged(&delta) {
                request.clone()
            } else {
                delta
            };
            store.update_cards.insert(cid.into(), card);
        } else {
            ensure_scheme_free(store, &request)?;
        }
        store.pending.insert(cid.into(), request);
        validate_store(store)?;
        validate_approval_capacity(store).with_context(|| format!("provider {} ({cid}) exceeds install approval store limit (MAX_BYTES)", scheme))?;
        Ok((persist()?, true))
    })?;
    if let Some(old) = superseded {
        if let Err(error) = remove_unused_slot(data, &old) {
            tracing::warn!(%error, "The files of an old version stay");
        }
    }
    Ok(staged)
}
// Approval preparation reads an existing identity. It cannot initialize keys or
// change identity custody before the complete candidate passes its limits.
pub(crate) fn sign_decision(
    data: &Path,
    mut event: elastos_runtime::auth::RuntimeAuditEventV1,
) -> anyhow::Result<elastos_runtime::auth::RuntimeAuditEventV1> {
    let key = elastos_identity::existing_runtime_signer(data)?;
    let person = elastos_identity::Person::named(event.principal_id.as_deref());
    event.signer_did = Some(key.did().to_string());
    event.signature = None;
    event.signature = Some(
        crate::crypto::sign_in_domain(
            &key.for_whom(person),
            "elastos.audit.event.v1",
            &serde_json::to_vec(&event)?,
        )?
        .0,
    );
    Ok(event)
}
#[cfg(all(test, unix))]
pub(crate) fn record_staged_provider(
    data: &Path,
    cid: &str,
    publisher: &str,
    surface: &BundleAuthoritySurface,
) -> anyhow::Result<()> {
    stage_provider(
        data,
        cid,
        publisher,
        surface,
        None,
        crate::bundle_admission::BundleKind::Provider,
        || Ok(()),
    )
}
#[cfg(test)]
#[rustfmt::skip]
pub(crate) fn pending(data: &Path) -> anyhow::Result<Vec<InstallRequest>> { with_store(data, false, |s| Ok((s.pending.values().cloned().collect(), false))) }
#[rustfmt::skip]
pub(crate) fn pending_step_up_request(data: &Path, cid: &str) -> anyhow::Result<serde_json::Value> { with_store(data, false, |s| Ok((serde_json::to_value(s.pending.get(cid).context("provider install request is not pending")?)?, false))) }

fn claims<'a>(store: &'a Store, scheme: &str) -> Vec<(&'a str, &'a Grant)> {
    store
        .grants
        .iter()
        .filter(|(cid, grant)| {
            grant.request.scheme.eq_ignore_ascii_case(scheme)
                && !store.replacements.iter().any(|(new, old)| {
                    new != *cid
                        && old == *cid
                        && store
                            .grants
                            .get(new)
                            .is_some_and(|g| g.request.scheme.eq_ignore_ascii_case(scheme))
                })
        })
        .map(|(cid, grant)| (cid.as_str(), grant))
        .collect()
}

pub(crate) fn claim_age(store: &Store, scheme: &str, cid: &str) -> Option<u64> {
    let mut age: Option<u64> = None;
    let mut current = Some(cid);
    let mut seen = std::collections::BTreeSet::new();
    while let Some(step) = current.filter(|step| seen.insert(*step)) {
        if let Some(grant) = store
            .grants
            .get(step)
            .filter(|g| g.request.scheme.eq_ignore_ascii_case(scheme))
        {
            age = Some(age.map_or(grant.granted_at, |min| min.min(grant.granted_at)));
        }
        current = store.replacements.get(step).map(String::as_str);
    }
    age
}

pub(crate) fn scheme_conflict(store: &Store, request: &InstallRequest) -> Option<String> {
    let prior = store
        .replacements
        .get(&request.bundle_cid)
        .map(String::as_str);
    let age = claim_age(store, &request.scheme, &request.bundle_cid);
    let rank = (
        age.is_none(),
        age.unwrap_or(u64::MAX),
        request.bundle_cid.as_str(),
    );
    claims(store, &request.scheme)
        .into_iter()
        .filter(|(cid, _)| *cid != request.bundle_cid && Some(*cid) != prior)
        .map(|(cid, _)| {
            let other = claim_age(store, &request.scheme, cid);
            ((other.is_none(), other.unwrap_or(u64::MAX), cid), cid)
        })
        .filter(|(other_rank, _)| *other_rank < rank)
        // Name the owner: the oldest outranking claim, not whichever one the map yields first.
        .min_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, cid)| cid.to_owned())
}

/// Refuse a second claim on a granted scheme, naming the bundle that holds it.
/// A connection module claims no registry scheme, and admission lets nothing
/// else name [`CONNECTION_SCHEME`]. So a Home may hold several modules, and a
/// damaged one does not keep a new one out.
pub(crate) fn ensure_scheme_free(store: &Store, request: &InstallRequest) -> anyhow::Result<()> {
    if request.scheme == CONNECTION_SCHEME {
        return Ok(());
    }
    match scheme_conflict(store, request) {
        Some(holder) => anyhow::bail!(
            "provider_scheme_held: scheme {} is held by approved bundle {holder}; remove that service first: elastos capsule remove-service {holder}",
            request.scheme
        ),
        None => Ok(()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SchemeGrant {
    pub request: InstallRequest,
    pub granted_by_principal_id: String,
    pub replaced_bundle_cid: Option<String>,
    pub replaced_operations: Vec<String>,
}

impl SchemeGrant {
    /// The operations granted to the bundle that owns `owner`, if it is one of the pair.
    pub(crate) fn owner_operations(&self, owner: &str) -> Option<&[String]> {
        [
            (
                Some(self.request.bundle_cid.as_str()),
                &self.request.operations,
            ),
            (
                self.replaced_bundle_cid.as_deref(),
                &self.replaced_operations,
            ),
        ]
        .into_iter()
        .find_map(|(cid, operations)| {
            cid.filter(|cid| {
                !cid.trim().is_empty()
                    && !cid.contains(':')
                    && owner.starts_with(&format!("capsule:{cid}:"))
            })
            .map(|_| operations.as_slice())
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SchemeGrantLookup {
    None,
    Ambiguous,
    Unique(Box<SchemeGrant>),
}

fn superseded_predecessors(store: &Store) -> BTreeSet<&str> {
    store
        .replacements
        .iter()
        .filter(|(successor, predecessor)| {
            successor != predecessor
                && store.grants.contains_key(*successor)
                && store.grants.contains_key(*predecessor)
        })
        .map(|(_, predecessor)| predecessor.as_str())
        .collect()
}

pub(crate) fn grant_for_scheme(data: &Path, scheme: &str) -> anyhow::Result<SchemeGrantLookup> {
    with_store(data, false, |store| {
        let superseded = superseded_predecessors(store);
        let mut matches = store.grants.iter().filter(|(cid, grant)| {
            grant.request.scheme.eq_ignore_ascii_case(scheme) && !superseded.contains(cid.as_str())
        });
        let Some((cid, grant)) = matches.next() else {
            return Ok((SchemeGrantLookup::None, false));
        };
        if matches.next().is_some() {
            return Ok((SchemeGrantLookup::Ambiguous, false));
        }
        verify_signed_grant(data, cid, grant).context("provider_install_approval_invalid")?;
        let (replaced_bundle_cid, replaced_operations) = match store
            .replacements
            .get(cid)
            .map(String::as_str)
            .filter(|old| *old != cid && !store.replacements.contains_key(*old))
            .and_then(|old| store.grants.get(old).map(|g| (old, g)))
            .filter(|(_, g)| g.request.scheme.eq_ignore_ascii_case(scheme))
        {
            Some((old, old_grant)) => {
                anyhow::ensure!(
                    old_grant.request.publisher_did == grant.request.publisher_did,
                    "provider_install_approval_invalid"
                );
                verify_signed_grant(data, old, old_grant)
                    .context("provider_install_approval_invalid")?;
                (Some(old.to_owned()), old_grant.request.operations.clone())
            }
            None => (None, Vec::new()),
        };
        let scheme_grants = store
            .grants
            .values()
            .filter(|g| g.request.scheme.eq_ignore_ascii_case(scheme))
            .count();
        if scheme_grants > 1 + usize::from(replaced_bundle_cid.is_some()) {
            return Ok((SchemeGrantLookup::Ambiguous, false));
        }
        Ok((
            SchemeGrantLookup::Unique(Box::new(SchemeGrant {
                request: grant.request.clone(),
                granted_by_principal_id: grant.granted_by_principal_id.clone(),
                replaced_bundle_cid,
                replaced_operations,
            })),
            false,
        ))
    })
}
#[cfg(all(test, unix))]
pub(crate) fn plant_pending_install_for_test(data: &Path, request: InstallRequest) {
    with_store(data, true, |s| {
        s.pending.insert(request.bundle_cid.clone(), request);
        Ok(((), true))
    })
    .unwrap();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{symlink, PermissionsExt},
    };
    fn path(data: &Path) -> std::path::PathBuf {
        data.join("ElastOS/System/Auth/provider-install-grants.json")
    }
    fn request() -> InstallRequest {
        InstallRequest {
            bundle_cid: "test-cid".into(),
            publisher_did: "did:key:test".into(),
            scheme: "example".into(),
            operations: vec!["get".into()],
            asks: vec![],
            rights: vec![],
        }
    }
    fn surface() -> BundleAuthoritySurface {
        BundleAuthoritySurface {
            provides: Some("elastos://example/*".into()),
            needs: vec![],
            authority: Some(serde_json::from_value(serde_json::json!({
                "reason":"Serve the fixture", "capabilities":[{"resource":"elastos://example/*", "actions":["read"], "operations":["get"]}],
                "audit_events":["example.read"]
            })).unwrap()),
        }
    }
    #[test]
    fn provider_update_pending_restart_selects_old_until_approval_or_denial() {
        let mut store = empty();
        let grant = Grant {
            request: request(),
            granted_by_principal_id: "owner".into(),
            proof_binding_id: "proof".into(),
            granted_at: 1,
            signed_approval: None,
        };
        store.grants.insert("old".into(), grant.clone());
        store.pending.insert("new".into(), request());
        store.replacements.insert("new".into(), "old".into());
        assert_eq!(
            approved_start_candidates(&store),
            ["old"],
            "Home restart must select the approved predecessor while Inbox waits"
        );
        store.pending.remove("new");
        store.grants.insert("new".into(), grant);
        assert_eq!(approved_start_candidates(&store), ["new"]);
        store.grants.remove("new");
        store.replacements.remove("new");
        assert_eq!(approved_start_candidates(&store), ["old"]);
    }

    #[tokio::test(start_paused = true)]
    async fn live_start_attempts_stop_until_the_approval_changes() {
        let mut attempts = StartAttempts::new();
        attempts.record("example", 7);
        assert_eq!(attempts.decision("example", 7), LiveStart::Wait);
        tokio::time::advance(std::time::Duration::from_secs(2)).await;
        assert_eq!(attempts.decision("example", 7), LiveStart::Ready);
        attempts.record("example", 7);
        attempts.record("example", 7);
        attempts.record("example", 7);
        assert_eq!(attempts.decision("example", 7), LiveStart::Stop);
        assert_eq!(attempts.decision("example", 8), LiveStart::Ready);
        assert_eq!(attempts.decision("other", 7), LiveStart::Ready);
        let mut live = BTreeMap::new();
        live.insert("example".into(), 8);
        attempts.retain_live(&live);
        assert_eq!(attempts.decision("example", 7), LiveStart::Ready);
        attempts.record("example", 8);
        assert_eq!(attempts.decision("example", 8), LiveStart::Wait);
    }
    #[test]
    fn superseded_predecessor_stays_visible_until_its_successor_is_granted() {
        let mut store = empty();
        let mut predecessor = request();
        predecessor.bundle_cid = "old".into();
        store.grants.insert(
            "old".into(),
            Grant {
                request: predecessor,
                granted_by_principal_id: "owner".into(),
                proof_binding_id: "proof".into(),
                granted_at: 1,
                signed_approval: None,
            },
        );
        store.replacements.insert("new".into(), "old".into());
        assert!(
            superseded_predecessors(&store).is_empty(),
            "a pending successor must leave the approved predecessor routable"
        );
        let mut successor = request();
        successor.bundle_cid = "new".into();
        store.grants.insert(
            "new".into(),
            Grant {
                request: successor,
                granted_by_principal_id: "owner".into(),
                proof_binding_id: "proof".into(),
                granted_at: 1,
                signed_approval: None,
            },
        );
        assert_eq!(
            superseded_predecessors(&store)
                .into_iter()
                .collect::<Vec<_>>(),
            ["old"]
        );
        store.grants.remove("new");
        assert!(superseded_predecessors(&store).is_empty());
    }

    #[test]
    fn provider_update_only_added_actions_and_rules_need_approval() {
        let mut old = request();
        old.asks = vec!["elastos://photos/* (read, write)".into()];
        let mut new = old.clone();
        new.asks = vec!["elastos://photos/* (read)".into()];
        assert!(added_asks(&new, &old).asks.is_empty());
        new.asks = vec!["elastos://photos/* (delete, read)".into()];
        assert_eq!(added_asks(&new, &old).asks, ["elastos://photos/* (delete)"]);
        // Another spelling of an approved name is not a new ask.
        new.asks = vec!["localhost://photos/* (read, write)".into()];
        assert!(added_asks(&new, &old).asks.is_empty());
        new.asks = vec!["localhost://photos/* (delete)".into()];
        assert_eq!(
            added_asks(&new, &old).asks,
            ["localhost://photos/* (delete)"]
        );
        let mut old = surface();
        old.authority.as_mut().unwrap().rights =
            serde_json::from_value(serde_json::json!([{"id":"storage", "rules":["read"]}]))
                .unwrap();
        let mut new = old.clone();
        new.authority.as_mut().unwrap().rights[0]
            .rules
            .push("write".into());
        assert_eq!(added_rights(&new, &old), ["storage: write"]);
        assert!(added_rights(&old, &new).is_empty());
    }

    #[test]
    fn added_rights_bounds_rights_rules_and_multibyte_rule_length() {
        let old = surface();
        let mut new = surface();
        let long_rule = "é".repeat(MAX_UPDATE_CARD_RULE_CHARS + 40);
        let mut rights = vec![serde_json::json!({
            "id": "storage",
            "rules": [long_rule, "rule-2", "rule-3", "rule-4", "rule-5", "rule-6"]
        })];
        for n in 0..(MAX_UPDATE_CARD_RIGHTS + 1) {
            rights.push(serde_json::json!({
                "id": format!("extra-{n}"),
                "rules": [format!("r-{n}")]
            }));
        }
        new.authority.as_mut().unwrap().rights =
            serde_json::from_value(serde_json::json!(rights)).unwrap();
        let bounded = added_rights(&new, &old);
        assert_eq!(bounded.len(), MAX_UPDATE_CARD_RIGHTS + 1);
        assert!(
            bounded[0].contains("... (and 40 more chars)"),
            "{}",
            bounded[0]
        );
        assert!(bounded[0].ends_with("; and 2 more"), "{}", bounded[0]);
        assert!(!bounded[0].contains("rule-5"), "{}", bounded[0]);
        assert_eq!(bounded.last().map(String::as_str), Some("and 2 more"));
    }
    #[test]
    fn provider_install_stage_reserves_existing_grants_and_all_pending_approvals() {
        let dir = tempfile::tempdir().unwrap();
        let mut large = request();
        large.scheme = "other12".into();
        large.operations = vec!["x".repeat(230_000)];
        with_store(dir.path(), true, |store| {
            store.grants.insert(
                "existing".into(),
                Grant {
                    request: large,
                    granted_by_principal_id: "owner".into(),
                    proof_binding_id: "proof".into(),
                    granted_at: 1,
                    signed_approval: None,
                },
            );
            Ok(((), true))
        })
        .unwrap();
        // Both pending cards fit on disk, but their complete approvals do not.
        record_staged_provider(dir.path(), "first", "did:key:publisher", &surface()).unwrap();
        let before = fs::read(path(dir.path())).unwrap();
        let error = stage_provider(
            dir.path(),
            "second",
            "did:key:publisher",
            &surface(),
            None,
            crate::bundle_admission::BundleKind::Provider,
            || -> anyhow::Result<()> {
                panic!("an unapprovable provider reached bundle persistence")
            },
        )
        .unwrap_err();
        assert!(
            error.to_string().contains(
                "provider example (second) exceeds install approval store limit (MAX_BYTES)"
            ),
            "{error}"
        );
        assert_eq!(fs::read(path(dir.path())).unwrap(), before);
        assert_eq!(pending(dir.path()).unwrap().len(), 1);
    }
    #[test]
    fn ns1_install_refuses_a_folder_before_custody() {
        let home = tempfile::tempdir().unwrap();
        let data = home.path().join("data");
        let mut invalid = surface();
        invalid.provides = Some("localhost://users/*".into());
        let err = record_staged_provider(&data, "cid", "did:key:test", &invalid).unwrap_err();
        assert_eq!(
            err.to_string(),
            r#"provides "localhost://users/*" names a Home folder"#
        );
        assert!(!data.exists());
    }

    #[test]
    fn ns1_inbox_aliases_reserve_the_same_approval_bytes() {
        // Pretty v1 store with this approved request, a full audit reserve and
        // an empty padding value. Each extra ASCII byte is stored exactly once.
        const FIXED_BYTES: usize = 22_705;
        for uri in ["localhost://inbox", "elastos://inbox"] {
            let mut store = empty();
            let mut card = request();
            card.asks.push(format!("{uri} (read)"));
            store.pending.insert(card.bundle_cid.clone(), card);
            store
                .replacements
                .insert("next".into(), "x".repeat(MAX_BYTES - FIXED_BYTES));
            let before = serde_json::to_vec_pretty(&store).unwrap();
            validate_approval_capacity(&mut store).unwrap();
            assert_eq!(serde_json::to_vec_pretty(&store).unwrap(), before);
            store.replacements.get_mut("next").unwrap().push('x');
            let before = serde_json::to_vec_pretty(&store).unwrap();
            assert_eq!(
                validate_approval_capacity(&mut store)
                    .unwrap_err()
                    .to_string(),
                "provider install store is full",
                "{uri}"
            );
            assert_eq!(serde_json::to_vec_pretty(&store).unwrap(), before);
        }
    }

    #[test]
    fn provider_install_capacity_preflight_preserves_pending_store() {
        let mut store = empty();
        store.pending.insert("test-cid".into(), request());
        let before = serde_json::to_vec_pretty(&store).unwrap();
        validate_approval_capacity(&mut store).unwrap();
        assert_eq!(serde_json::to_vec_pretty(&store).unwrap(), before);
        for n in 0..20 {
            store.pending.insert(format!("cid-{n}"), request());
        }
        let before = serde_json::to_vec_pretty(&store).unwrap();
        assert!(validate_approval_capacity(&mut store).is_err());
        assert_eq!(serde_json::to_vec_pretty(&store).unwrap(), before);
    }
    #[test]
    fn provider_update_capacity_reserves_retained_predecessor_at_grant_limit() {
        let mut store = empty();
        for n in 0..MAX_GRANTS {
            let mut request = request();
            request.bundle_cid = n.to_string();
            store.grants.insert(
                n.to_string(),
                Grant {
                    request,
                    granted_by_principal_id: "owner".into(),
                    proof_binding_id: "proof".into(),
                    granted_at: 1,
                    signed_approval: None,
                },
            );
        }
        store.pending.insert("next".into(), request());
        let before = serde_json::to_vec_pretty(&store).unwrap();
        assert!(validate_approval_capacity(&mut store).is_err());
        assert_eq!(serde_json::to_vec_pretty(&store).unwrap(), before);
        store.replacements.insert("next".into(), "0".into());
        let before = serde_json::to_vec_pretty(&store).unwrap();
        validate_approval_capacity(&mut store).unwrap();
        assert_eq!(serde_json::to_vec_pretty(&store).unwrap(), before);
    }
    #[test]
    fn provider_install_serializes_pending_to_grant_transactions() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Barrier,
        };
        let dir = tempfile::tempdir().unwrap();
        plant_pending_install_for_test(dir.path(), request());
        let entered = Barrier::new(2);
        let decisions = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    entered.wait();
                    with_store(dir.path(), false, |store| {
                        let Some(request) = store.pending.remove("test-cid") else {
                            return Ok(((), false));
                        };
                        decisions.fetch_add(1, Ordering::SeqCst);
                        store.grants.insert(
                            "test-cid".into(),
                            Grant {
                                request,
                                granted_by_principal_id: "owner".into(),
                                proof_binding_id: "proof".into(),
                                granted_at: 1,
                                signed_approval: None,
                            },
                        );
                        Ok(((), true))
                    })
                    .unwrap();
                });
            }
        });
        assert_eq!(
            decisions.load(Ordering::SeqCst),
            1,
            "one pending request authorized two decisions"
        );
        with_store(dir.path(), false, |store| {
            assert!(store.pending.is_empty());
            assert_eq!(store.grants.len(), 1);
            Ok(((), false))
        })
        .unwrap();
    }
    #[test]
    fn provider_install_missing_reads_leave_old_homes_untouched() {
        let dir = tempfile::tempdir().unwrap();
        assert!(pending(dir.path()).unwrap().is_empty());
        assert!(pending_step_up_request(dir.path(), "missing").is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
    #[test]
    fn provider_install_custody_is_private_and_rejects_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        plant_pending_install_for_test(dir.path(), request());
        let record = path(dir.path());
        assert_eq!(
            fs::metadata(&record).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let lock = record.with_extension("json.lock");
        assert_eq!(
            fs::metadata(&lock).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // An atomic save owns its inode mode even when a previous file was widened.
        fs::set_permissions(&record, fs::Permissions::from_mode(0o644)).unwrap();
        with_store(dir.path(), false, |_| Ok(((), true))).unwrap();
        assert_eq!(
            fs::metadata(&record).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o644)).unwrap();
        pending(dir.path()).unwrap();
        assert_eq!(
            fs::metadata(&lock).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let outside = dir.path().join("outside");
        fs::rename(&record, &outside).unwrap();
        symlink(&outside, &record).unwrap();
        assert!(pending(dir.path()).is_err());
        fs::remove_file(&record).unwrap();
        fs::rename(&outside, &record).unwrap();
        fs::remove_file(&lock).unwrap();
        symlink(&outside, &lock).unwrap();
        assert!(pending(dir.path()).is_err());
        fs::remove_file(&lock).unwrap();
        fs::rename(record.parent().unwrap(), &outside).unwrap();
        symlink(&outside, record.parent().unwrap()).unwrap();
        assert!(pending(dir.path()).is_err());
    }
    #[test]
    fn provider_install_rejects_wrong_schema() {
        let dir = tempfile::tempdir().unwrap();
        plant_pending_install_for_test(dir.path(), request());
        let record = path(dir.path());
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        value["schema"] = "other".into();
        fs::write(&record, value.to_string()).unwrap();
        assert!(pending(dir.path()).is_err());
    }
    fn unknown_field_refused(place: &str) {
        let dir = tempfile::tempdir().unwrap();
        plant_pending_install_for_test(dir.path(), request());
        let record = path(dir.path());
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        match place {
            "store" => value["extra"] = true.into(),
            "request" => value["pending"]["test-cid"]["extra"] = true.into(),
            "grant" => {
                value["grants"]["test-cid"] = serde_json::to_value(Grant {
                    request: request(),
                    granted_by_principal_id: "owner".into(),
                    proof_binding_id: "proof".into(),
                    granted_at: 1,
                    signed_approval: None,
                })
                .unwrap();
                value["grants"]["test-cid"]["extra"] = true.into();
            }
            _ => panic!("unknown test place"),
        }
        fs::write(&record, value.to_string()).unwrap();
        assert!(pending(dir.path()).is_err());
    }
    #[test]
    fn provider_install_rejects_unknown_store_fields() {
        unknown_field_refused("store");
    }
    #[test]
    fn provider_install_rejects_unknown_request_fields() {
        unknown_field_refused("request");
    }
    #[test]
    fn provider_install_rejects_unknown_grant_fields() {
        unknown_field_refused("grant");
    }
    #[test]
    fn provider_install_bounds_read_and_write_bytes() {
        let dir = tempfile::tempdir().unwrap();
        plant_pending_install_for_test(dir.path(), request());
        let record = path(dir.path());
        let good = fs::read(&record).unwrap();
        let mut bytes = good.clone();
        bytes.resize(MAX_BYTES, b' ');
        fs::write(&record, &bytes).unwrap();
        assert_eq!(pending(dir.path()).unwrap().len(), 1);
        bytes.push(b' ');
        fs::write(&record, &bytes).unwrap();
        assert!(pending(dir.path()).is_err());
        fs::write(&record, &good).unwrap();
        let too_big = with_store(dir.path(), false, |s| {
            s.pending.get_mut("test-cid").unwrap().publisher_did = "x".repeat(MAX_BYTES);
            Ok(((), true))
        });
        assert!(too_big.is_err());
        assert_eq!(fs::read(&record).unwrap(), good);
    }
    #[test]
    fn provider_install_pending_and_grant_limits_preserve_previous_file() {
        let dir = tempfile::tempdir().unwrap();
        plant_pending_install_for_test(dir.path(), request());
        let record = path(dir.path());
        let good = fs::read(&record).unwrap();
        for grants in [false, true] {
            let result = with_store(dir.path(), false, |s| {
                for i in 0..=if grants { MAX_GRANTS } else { MAX_PENDING } {
                    if grants {
                        s.grants.insert(
                            i.to_string(),
                            Grant {
                                request: request(),
                                granted_by_principal_id: "owner".into(),
                                proof_binding_id: "proof".into(),
                                granted_at: 1,
                                signed_approval: None,
                            },
                        );
                    } else {
                        s.pending.insert(i.to_string(), request());
                    }
                }
                Ok(((), true))
            });
            assert!(result.is_err());
            assert_eq!(fs::read(&record).unwrap(), good);
            let mut store = empty();
            for i in 0..=if grants { MAX_GRANTS } else { MAX_PENDING } {
                if grants {
                    store.grants.insert(
                        i.to_string(),
                        Grant {
                            request: request(),
                            granted_by_principal_id: "owner".into(),
                            proof_binding_id: "proof".into(),
                            granted_at: 1,
                            signed_approval: None,
                        },
                    );
                } else {
                    store.pending.insert(i.to_string(), request());
                }
            }
            fs::write(&record, serde_json::to_vec(&store).unwrap()).unwrap();
            assert!(pending(dir.path()).is_err());
            fs::write(&record, &good).unwrap();
        }
    }

    #[test]
    fn scheme_conflict_enforces_age_replacement_inheritance_and_cid_ties() {
        let req = |cid: &str, scheme: &str| InstallRequest {
            bundle_cid: cid.into(),
            publisher_did: format!("did:key:{cid}"),
            scheme: scheme.into(),
            operations: vec!["get".into()],
            asks: vec![],
            rights: vec![],
        };
        let grant = |cid: &str, scheme: &str, granted_at: u64| Grant {
            request: req(cid, scheme),
            granted_by_principal_id: "owner".into(),
            proof_binding_id: "proof".into(),
            granted_at,
            signed_approval: None,
        };

        // Older grant owns regardless of CID order; ungranted requests lose even at u64::MAX.
        let mut store = empty();
        store
            .grants
            .insert("z-older".into(), grant("z-older", "example", 10));
        store
            .grants
            .insert("a-newer".into(), grant("a-newer", "example", 20));
        assert_eq!(scheme_conflict(&store, &req("z-older", "example")), None);
        assert_eq!(
            scheme_conflict(&store, &req("a-newer", "example")),
            Some("z-older".into())
        );
        assert_eq!(
            scheme_conflict(&store, &req("000-ungranted", "example")),
            Some("z-older".into())
        );
        assert_eq!(
            scheme_conflict(&store, &req("000-ungranted", "EXAMPLE")),
            Some("z-older".into())
        );
        assert_eq!(
            scheme_conflict(&store, &req("000-ungranted", "other")),
            None
        );

        let mut max_store = empty();
        max_store
            .grants
            .insert("z-max".into(), grant("z-max", "example", u64::MAX));
        assert_eq!(
            scheme_conflict(&max_store, &req("a-ungranted", "example")),
            Some("z-max".into())
        );

        // Equal grant times break ties by lower CID.
        let mut tied = empty();
        tied.grants
            .insert("cid-a".into(), grant("cid-a", "example", 15));
        tied.grants
            .insert("cid-b".into(), grant("cid-b", "example", 15));
        assert_eq!(scheme_conflict(&tied, &req("cid-a", "example")), None);
        assert_eq!(
            scheme_conflict(&tied, &req("cid-b", "example")),
            Some("cid-a".into())
        );

        // Successors inherit predecessor age along the same-scheme replacement chain,
        // drop their predecessor as a separate claim, and bound cyclic replacement walks.
        let mut chain = empty();
        chain.grants.insert("v1".into(), grant("v1", "example", 5));
        chain
            .grants
            .insert("foreign".into(), grant("foreign", "example", 20));
        chain.replacements.insert("v2".into(), "v1".into());
        assert_eq!(scheme_conflict(&chain, &req("v2", "example")), None);
        chain.grants.insert("v2".into(), grant("v2", "example", 30));
        assert_eq!(scheme_conflict(&chain, &req("v2", "example")), None);
        assert_eq!(
            scheme_conflict(&chain, &req("foreign", "example")),
            Some("v2".into())
        );
        assert_eq!(claims(&chain, "example").len(), 2);

        // A replacement from another scheme never inherits seniority onto a held scheme.
        chain
            .grants
            .insert("other-v1".into(), grant("other-v1", "harmless", 1));
        chain
            .replacements
            .insert("hijack-v2".into(), "other-v1".into());
        assert_eq!(
            scheme_conflict(&chain, &req("hijack-v2", "example")),
            Some("v2".into())
        );

        let mut cyclic = empty();
        cyclic.grants.insert("c1".into(), grant("c1", "example", 9));
        cyclic.replacements.insert("c1".into(), "c2".into());
        cyclic.replacements.insert("c2".into(), "c1".into());
        assert_eq!(claim_age(&cyclic, "example", "c1"), Some(9));
    }

    #[tokio::test]
    async fn stage_refuses_second_claim_preserving_holder_store_and_reclaims_after_uninstall() {
        let holder = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";
        let contender = "bafybeihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku";
        let dir = tempfile::tempdir().unwrap();
        let mut holder_req = request();
        holder_req.bundle_cid = holder.into();
        with_store(dir.path(), true, |store| {
            store.grants.insert(
                holder.into(),
                Grant {
                    request: holder_req,
                    granted_by_principal_id: "owner".into(),
                    proof_binding_id: "proof".into(),
                    granted_at: 10,
                    signed_approval: None,
                },
            );
            Ok(((), true))
        })
        .unwrap();
        let before = fs::read(path(dir.path())).unwrap();
        let error = stage_provider(
            dir.path(),
            contender,
            "did:key:contender",
            &surface(),
            None,
            crate::bundle_admission::BundleKind::Provider,
            || -> anyhow::Result<()> { panic!("refused second claim reached persist") },
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("provider_scheme_held"),
            "{error}"
        );
        assert!(error.to_string().contains(holder), "{error}");
        // The refusal names the command that a person can run.
        let way_on = format!("elastos capsule remove-service {holder}");
        assert!(error.to_string().ends_with(&way_on), "{error}");
        assert_eq!(fs::read(path(dir.path())).unwrap(), before);
        assert!(pending(dir.path()).unwrap().is_empty());

        uninstall_provider_bundle(dir.path(), holder).await.unwrap();
        record_staged_provider(dir.path(), contender, "did:key:contender", &surface()).unwrap();
        let staged = pending(dir.path()).unwrap();
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].bundle_cid, contender);
    }
}

#[cfg(all(test, not(unix)))]
#[test]
fn provider_install_non_unix_custody_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let error = pending(dir.path()).unwrap_err();
    assert_eq!(
        error.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::Unsupported
    );
    let grant_error = grant_for_scheme(dir.path(), "example").unwrap_err();
    assert_eq!(
        grant_error.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::Unsupported
    );
    let result: anyhow::Result<()> = with_store(dir.path(), true, |_| {
        panic!("unsupported custody ran a mutation")
    });
    assert_eq!(
        result
            .unwrap_err()
            .downcast_ref::<std::io::Error>()
            .unwrap()
            .kind(),
        std::io::ErrorKind::Unsupported
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

use crate::{
    provider_claims::{self, ClaimOwner},
    runtime::Runtime,
};
use elastos_runtime::provider::{
    BridgeProviderConfig as ProviderConfig, CapsuleProvider, CheckedExecutable, ProviderBridge,
    ProviderRegistry,
};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Weak,
};
use tokio::sync::Mutex;

pub(crate) type RunningBundleProviders = Arc<Mutex<BTreeMap<String, RunningBundleProvider>>>;
type ProviderHost = (
    Weak<Mutex<BTreeMap<String, RunningBundleProvider>>>,
    Weak<ProviderRegistry>,
);
// A Home serializes starts and removals. Weak handles also cover a dedicated
// provider Runtime without keeping that Runtime or its processes alive.
fn lifecycle(data: &Path) -> Arc<Mutex<Vec<ProviderHost>>> {
    type Homes = std::sync::Mutex<BTreeMap<std::path::PathBuf, Arc<Mutex<Vec<ProviderHost>>>>>;
    static HOMES: std::sync::OnceLock<Homes> = std::sync::OnceLock::new();
    HOMES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(crate::auth_state_files::home_key(data))
        .or_default()
        .clone()
}

/// Who has this Home's lifecycle lock or waits for it, in one number.
#[cfg(test)]
pub(crate) fn lifecycle_users(data: &Path) -> usize {
    Arc::strong_count(&lifecycle(data))
}

pub(crate) type ProviderLifecycle = (
    // Tuple fields drop in order: release the file before waking a mutex waiter.
    Option<crate::host_lock::FileLock>,
    tokio::sync::OwnedMutexGuard<Vec<ProviderHost>>,
);
pub(crate) async fn lock_lifecycle(data: &Path) -> anyhow::Result<ProviderLifecycle> {
    let hosts = lifecycle(data).lock_owned().await;
    // CLI staging and the serving Home share this lock. A busy caller retries
    // before it changes any admission, approval, slot or process state.
    #[cfg(unix)]
    let file = {
        std::fs::create_dir_all(data)?;
        Some(crate::host_lock::FileLock::try_exclusive(
            custody::open_regular_lock_file(
                &data.join(".provider-bundle.lock"),
                "provider lifecycle",
            )?,
        )?)
    };
    #[cfg(not(unix))]
    let file = None;
    Ok((file, hosts))
}

async fn stop_hosts(hosts: &[ProviderHost], cids: &[String]) -> anyhow::Result<()> {
    let mut failure = None;
    for (running, registry) in hosts {
        if let (Some(running), Some(registry)) = (running.upgrade(), registry.upgrade()) {
            for cid in cids {
                if let Err(error) = stop_running_provider(&running, &registry, cid).await {
                    failure = Some(error);
                }
            }
        }
    }
    failure.map_or(Ok(()), Err)
}

/// Homes whose lock stopped a provider since their watcher last looked.
fn stopped_by_lock() -> std::sync::MutexGuard<'static, BTreeSet<std::path::PathBuf>> {
    static HOMES: std::sync::Mutex<BTreeSet<std::path::PathBuf>> =
        std::sync::Mutex::new(BTreeSet::new());
    HOMES.lock().unwrap_or_else(|error| error.into_inner())
}

/// Stops every approved provider of a Home that locks, and says whether all have
/// stopped. The vault is closed already. A start that runs holds the lifecycle,
/// so it ends first and is stopped here; a later one finds Home locked.
#[cfg(unix)]
pub(crate) async fn stop_with_home(data: &Path) -> bool {
    let hosts = lifecycle(data).lock_owned().await;
    let mut cids = Vec::new();
    for (running, _) in hosts.iter() {
        if let Some(running) = running.upgrade() {
            cids.extend(running.lock().await.values().map(|entry| entry.cid.clone()));
        }
    }
    let stopped = stop_hosts(&hosts, &cids).await;
    if !cids.is_empty() {
        stopped_by_lock().insert(crate::auth_state_files::home_key(data));
    }
    if let Err(error) = &stopped {
        tracing::warn!(%error, "an approved provider did not stop when Home locked");
    }
    stopped.is_ok()
}

fn remove_cids_from_store(store: &mut Store, cids: &[String]) -> bool {
    let mut changed = false;
    for cid in cids {
        changed |= store.grants.remove(cid).is_some();
        changed |= store.pending.remove(cid).is_some();
        changed |= store.update_cards.remove(cid).is_some();
    }
    let update_cards = &mut store.update_cards;
    store.replacements.retain(|new, old| {
        let keep = !cids.contains(new) && !cids.contains(old);
        if !keep {
            update_cards.remove(new);
            changed = true;
        }
        keep
    });
    changed
}

/// The name under which Inbox showed this approved service to the owner.
pub fn service_name(data: &Path, cid: &str) -> anyhow::Result<String> {
    with_store(data, false, |store| {
        let grant = store.grants.get(cid);
        let grant = grant.context(say!("server.this_service_is_not_installed"))?;
        Ok((grant.request.scheme.clone(), false))
    })
}

/// Remove an installed provider, including its approval and signed slot. The
/// folder with its saved files stays.
pub async fn uninstall_provider_bundle(data: &Path, cid: &str) -> anyhow::Result<()> {
    remove_service(data, cid, false).await
}

/// `uninstall_provider_bundle`, which with `approved` refuses a service that has
/// no approval at this moment. An approved update and the version it replaces
/// are one service, so either of them removes both.
pub(crate) async fn remove_service(data: &Path, cid: &str, approved: bool) -> anyhow::Result<()> {
    let cid = cid.parse::<elastos_bundle_identity::LabCid>()?.to_string();
    let held = lock_lifecycle(data).await?;
    let hosts = &held.1;
    let cids = with_store(data, false, |store| {
        anyhow::ensure!(
            !approved || store.grants.contains_key(&cid),
            say!("server.this_service_changed_since_this_was_asked")
        );
        let mut cids = vec![cid.clone()];
        for (new, old) in &store.replacements {
            let both = store.grants.contains_key(new) && store.grants.contains_key(old);
            if both && (*new == cid || *old == cid) {
                cids = vec![new.clone(), old.clone()];
            }
        }
        let changed = remove_cids_from_store(store, &cids);
        if changed {
            // It is written down before its files go.
            crate::disk_reserve::give_up_when_full(data);
        }
        Ok((cids, changed))
    })?;
    crate::connection_module::withdraw(data, &cids).await;
    stop_hosts(hosts, &cids).await?;
    for cid in &cids {
        remove_bundle_slot(data, &cid.parse()?)?;
    }
    crate::disk_reserve::keep(data);
    Ok(())
}

/// Stops the copy that `owner` names, on every Runtime of this process. A copy
/// that was started after it goes on.
pub(crate) async fn stop_launch(data: &Path, owner: &str) -> anyhow::Result<()> {
    let hosts = lifecycle(data).lock_owned().await;
    for (running, registry) in hosts.iter() {
        let (Some(running), Some(registry)) = (running.upgrade(), registry.upgrade()) else {
            continue;
        };
        let cid = {
            let entries = running.lock().await;
            let mut named = entries
                .values()
                .filter(|it| it.owner.key().is_ok_and(|it| it == owner));
            named.next().map(|entry| entry.cid.clone())
        };
        if let Some(cid) = cid {
            stop_running_provider(&running, &registry, &cid).await?;
        }
    }
    Ok(())
}

/// What runs here, by name: the bundle, and the program of a service of another
/// maker.
pub(crate) async fn running_bundles(
    runtime: &Runtime,
) -> Vec<(String, String, crate::outside_services::limits::Program)> {
    let running = runtime.running_bundle_providers.lock().await;
    let entries = running.iter();
    entries
        .map(|(name, entry)| (name.clone(), entry.cid.clone(), entry.program.clone()))
        .collect()
}

/// Stops every service whose maker withdrew it, and gives what is withdrawn. Its
/// approval stays: a repaired version of the same maker may follow.
pub(crate) async fn stop_withdrawn(
    data: &Path,
) -> anyhow::Result<Arc<crate::bundle_revocation::RevocationSet>> {
    // A start under way ends first, so nothing comes up behind this.
    let hosts = lifecycle(data).lock_owned().await;
    let withdrawn = crate::bundle_revocation::current_revocations(data)?;
    let mut cids = Vec::new();
    for (running, _) in hosts.iter() {
        if let Some(running) = running.upgrade() {
            let entries = running.lock().await;
            let gone = entries.values().filter(|entry| {
                withdrawn.contains_key(&(entry.publisher_did.clone(), entry.cid.clone()))
            });
            cids.extend(gone.map(|entry| entry.cid.clone()));
        }
    }
    stop_hosts(&hosts, &cids).await?;
    Ok(withdrawn)
}

fn take_waiting(store: &mut Store, cid: &str) -> bool {
    let waited = store.pending.remove(cid).is_some();
    if waited {
        store.update_cards.remove(cid);
        store.replacements.remove(cid);
    }
    waited
}

/// Takes a request back that waits for the owner, with its files.
#[cfg(all(test, unix))]
pub(crate) async fn drop_waiting(data: &Path, cid: &str) -> anyhow::Result<()> {
    let parsed: elastos_bundle_identity::LabCid = cid.parse()?;
    let _held = lock_lifecycle(data).await?;
    let dropped = with_store(data, false, |store| {
        let waited = take_waiting(store, cid);
        Ok((waited, waited))
    })?;
    match dropped {
        true => remove_bundle_slot(data, &parsed),
        false => Ok(()),
    }
}

/// Deletes the files of a bundle that no approval and no request names.
pub(crate) fn remove_unused_slot(data: &Path, cid: &str) -> anyhow::Result<()> {
    let used = with_store(data, false, |store| {
        Ok((
            store.grants.contains_key(cid) || store.pending.contains_key(cid),
            false,
        ))
    })?;
    match used {
        true => Ok(()),
        false => remove_bundle_slot(data, &cid.parse()?),
    }
}

fn remove_bundle_slot(data: &Path, cid: &elastos_bundle_identity::LabCid) -> anyhow::Result<()> {
    let results = [
        std::fs::remove_dir_all(crate::bundle_admission::bundle_slot(data, cid)),
        std::fs::remove_file(crate::bundle_admission::bundle_signature_path(data, cid)),
    ];
    for result in results {
        if let Err(error) = result {
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(error.into());
            }
        }
    }
    Ok(())
}

/// Delete this publisher's approvals before changing trust, then settle every
/// matching live provider even if saving the trust change fails.
pub(crate) async fn revoke_publisher(
    data: &Path,
    did: &str,
    persist: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let held = lock_lifecycle(data).await?;
    let hosts = &held.1;
    let mut cids = with_store(data, false, |store| {
        let cids = store
            .grants
            .iter()
            .filter(|(_, g)| g.request.publisher_did == did)
            .map(|(cid, _)| cid.clone())
            .chain(
                store
                    .pending
                    .iter()
                    .filter(|(_, r)| r.publisher_did == did)
                    .map(|(cid, _)| cid.clone()),
            )
            .chain(
                store
                    .update_cards
                    .iter()
                    .filter(|(_, r)| r.publisher_did == did)
                    .map(|(cid, _)| cid.clone()),
            )
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let changed = remove_cids_from_store(store, &cids);
        Ok((cids, changed))
    })?;
    // Retain retry ownership after the saved grants have been removed.
    for (running, _) in hosts.iter() {
        if let Some(running) = running.upgrade() {
            for entry in running
                .lock()
                .await
                .values()
                .filter(|entry| entry.publisher_did == did)
            {
                if !cids.contains(&entry.cid) {
                    cids.push(entry.cid.clone());
                }
            }
        }
    }
    let saved = persist();
    crate::connection_module::withdraw(data, &cids).await;
    let stopped = stop_hosts(hosts, &cids).await;
    let mut removed = Ok(());
    if stopped.is_ok() {
        for cid in &cids {
            if let Err(error) = cid
                .parse()
                .map_err(anyhow::Error::from)
                .and_then(|cid| remove_bundle_slot(data, &cid))
            {
                removed = Err(error);
            }
        }
    }
    saved.and(stopped).and(removed)
}

pub(crate) struct RunningBundleProvider {
    cid: String,
    publisher_did: String,
    launch_id: u64,
    owner: ClaimOwner,
    program: crate::outside_services::limits::Program,
    bridge: Arc<ProviderBridge>,
    watcher: Option<tokio::task::JoinHandle<()>>,
    /// One stop holds this gate through shutdown and withdraw. A later stop
    /// waits. Dropping a cancelled stop releases the gate.
    stop: Arc<BundleStop>,
}

/// The stop in progress holds this gate. Dropping it, including cancellation,
/// lets the next caller finish stopping the provider.
struct BundleStop {
    gate: Mutex<()>,
    #[cfg(test)]
    entered: Arc<std::sync::atomic::AtomicU64>,
    #[cfg(test)]
    release: Arc<std::sync::atomic::AtomicBool>,
}

impl BundleStop {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            gate: Mutex::new(()),
            #[cfg(test)]
            entered: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            #[cfg(test)]
            release: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        })
    }

    #[cfg(test)]
    fn park_until(
        entered: Arc<std::sync::atomic::AtomicU64>,
        release: Arc<std::sync::atomic::AtomicBool>,
    ) -> Arc<Self> {
        Arc::new(Self {
            gate: Mutex::new(()),
            entered,
            release,
        })
    }
}
fn verify_signed_grant(data: &Path, cid: &str, grant: &Grant) -> anyhow::Result<()> {
    anyhow::ensure!(grant.request.bundle_cid == cid, "grant cid binding");
    let event = grant.signed_approval.as_ref().context("missing approval")?;
    let did = elastos_identity::existing_runtime_did(data)?;
    anyhow::ensure!(
        event.schema == elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA
            && event.signer_did.as_deref() == Some(did.as_str())
            && event.event_type == "provider.install.approved"
            && event.result == "approved"
            && event.principal_id.as_deref() == Some(grant.granted_by_principal_id.as_str())
            && event.challenge_id.as_deref() == Some(cid)
            && event.reason == serde_json::to_string(&grant.request)?,
        "approval binding"
    );
    verify_decision(data, event)
}

/// The other side of [`sign_decision`]: this Home signed exactly this event.
pub(crate) fn verify_decision(
    data: &Path,
    event: &elastos_runtime::auth::RuntimeAuditEventV1,
) -> anyhow::Result<()> {
    let did = elastos_identity::existing_runtime_did(data)?;
    anyhow::ensure!(
        event.schema == elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA
            && event.signer_did.as_deref() == Some(did.as_str()),
        "decision of another Home"
    );
    let signature = event.signature.as_deref().context("missing signature")?;
    let mut unsigned = event.clone();
    unsigned.signature = None;
    crate::crypto::verify_domain_separated_signature(
        &did,
        "elastos.audit.event.v1",
        &serde_json::to_vec(&unsigned)?,
        signature,
    )
}

fn verify_approval(data: &Path, expected: &InstallRequest) -> anyhow::Result<()> {
    with_store(data, false, |store| {
        let grant = store
            .grants
            .get(&expected.bundle_cid)
            .context("provider_install_grant_missing")?;
        anyhow::ensure!(
            grant.request == *expected,
            "provider_install_grant_mismatch"
        );
        ensure_scheme_free(store, expected)?;
        verify_signed_grant(data, &expected.bundle_cid, grant)
            .context("provider_install_approval_invalid")?;
        Ok(((), false))
    })
}
#[rustfmt::skip]
async fn withdraw(running: &RunningBundleProviders, registry: &ProviderRegistry, scheme: &str, launch_id: u64) {
    let mut running = running.lock().await;
    if let Some(entry) = running.get(scheme).filter(|entry| entry.launch_id == launch_id) {
        // Registry also checks the owner. A stale watcher cannot remove a successor.
        if provider_claims::unregister(registry, &entry.owner, scheme).await.is_ok() { running.remove(scheme); }
    }
}
#[cfg(test)]
static WATCHER_PARKED: AtomicU64 = AtomicU64::new(0);

fn claim_scheme_before_spawn(scheme: &str) -> anyhow::Result<()> {
    if elastos_runtime::provider::scheme_is_reserved(scheme) {
        anyhow::bail!("provider_scheme_reserved");
    }
    elastos_runtime::provider::reserve_provider_scheme(scheme)
        .map(|_| ())
        .map_err(anyhow::Error::msg)
}

/// The watcher holds only weak pointers, so dropping the registry after
/// shutdown drops it. The exit receiver is cloned before this task is spawned.
async fn watch_provider_exit(
    mut exit_watch: tokio::sync::watch::Receiver<Option<i32>>,
    registry: Weak<ProviderRegistry>,
    running: Weak<Mutex<BTreeMap<String, RunningBundleProvider>>>,
    scheme: String,
    launch_id: u64,
) {
    #[cfg(test)]
    WATCHER_PARKED.fetch_add(1, Ordering::SeqCst);
    loop {
        if exit_watch.borrow().is_some() {
            break;
        }
        if exit_watch.changed().await.is_err() {
            return;
        }
    }
    let (Some(registry), Some(running)) = (registry.upgrade(), running.upgrade()) else {
        return;
    };
    withdraw(&running, &registry, &scheme, launch_id).await;
}

#[derive(Debug)]
pub struct ProviderBundleKindMismatch;
impl std::fmt::Display for ProviderBundleKindMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("provider_bundle_kind_mismatch")
    }
}
impl std::error::Error for ProviderBundleKindMismatch {}

/// The folder of a service of another maker, ready for this version of it. The
/// files follow the name, so an update finds them. Two versions never work on
/// them at once: the old one ends first, and its files are kept until the new
/// one runs. Only a version that the owner said yes to ends another one.
async fn make_way(
    (runtime, registry): (&Runtime, &ProviderRegistry),
    home: &Path,
    name: &str,
    approved: &InstallRequest,
    replaces: Option<&str>,
) -> anyhow::Result<std::path::PathBuf> {
    use crate::outside_services::{kept, limits};
    verify_approval(home, approved)?;
    limits::check_room(home, name)?;
    match replaces {
        Some(old) => {
            stop_running_provider(&runtime.running_bundle_providers, registry, old).await?;
            kept::keep_for_going_back(home, name, &approved.bundle_cid)?;
        }
        None => kept::end_given_up_update(home, name)?,
    }
    kept::ready(home, name)
}

/// For the owner of a service of another maker.
const DID_NOT_START: &str = say!("server.it_did_not_start");

/// The exit watch taken while the confined provider is still the running child.
#[derive(Debug)]
pub struct ApprovedProviderStart {
    exit_watch: Option<tokio::sync::watch::Receiver<Option<i32>>>,
}

impl ApprovedProviderStart {
    pub fn exit_watch(&self) -> Option<tokio::sync::watch::Receiver<Option<i32>>> {
        self.exit_watch.clone()
    }
}

/// Where an approved provider keeps its files: one folder for each publisher
/// and name, so an update finds what the version before it saved. The name may
/// hold any text, so it is not part of the path.
fn service_folder(data_dir: &Path, publisher_did: &str, name: &str) -> std::path::PathBuf {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    for part in ["elastos.provider-data/v1", publisher_did, name] {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part);
    }
    let key = hex::encode(digest.finalize());
    data_dir.join(format!("provider-data-{}", &key[..32]))
}

/// Earlier each version of a provider had a folder of its own, and an update
/// started with an empty one. The files in this version's folder go on, or else
/// those of the version staged last. A folder that is not taken stays as it is.
fn go_on_with_saved_files(
    data_dir: &Path,
    service_folder: &Path,
    cid: &str,
    publisher_did: &str,
    name: &str,
) -> anyhow::Result<()> {
    if service_folder.try_exists()? {
        return Ok(());
    }
    let mut saved = None;
    for entry in std::fs::read_dir(data_dir)? {
        let entry = entry?;
        let folder = entry.file_name();
        let version = folder.to_str().and_then(|f| f.strip_prefix("provider-"));
        let Some(version) = version else { continue };
        let staged = version_staged_at(data_dir, version, publisher_did, name);
        let this = version == cid;
        if (this || staged.is_some()) && std::fs::read_dir(entry.path())?.next().is_some() {
            saved = saved.max(Some((this, staged, entry.path())));
        }
    }
    if let Some((_, _, folder)) = saved {
        std::fs::rename(folder, service_folder)?;
    }
    Ok(())
}

/// When this version was staged, if it is this publisher's provider of this name.
fn version_staged_at(
    data_dir: &Path,
    version: &str,
    publisher_did: &str,
    name: &str,
) -> Option<std::time::SystemTime> {
    use crate::bundle_admission::{bundle_signature_path, verified_bundle_signer};
    let cid = version.parse().ok()?;
    let signature = bundle_signature_path(data_dir, &cid);
    if verified_bundle_signer(&signature, &cid).ok()? != publisher_did {
        return None;
    }
    let stored = stored_provider_surface(data_dir, version).ok()??;
    let staged = std::fs::metadata(signature).ok()?.modified().ok()?;
    (stored.admitted.manifest.name == name).then_some(staged)
}

/// Start only the exact signed provider the Home owner approved.
pub async fn start_approved_provider_bundle(
    runtime: &Runtime,
    registry: &Arc<ProviderRegistry>,
    data_dir: &Path,
    cid: &str,
) -> anyhow::Result<ApprovedProviderStart> {
    start_approved_provider_bundle_within(
        runtime,
        registry,
        data_dir,
        cid,
        crate::bundle_admission::BUNDLE_WALK_BUDGET,
    )
    .await
}

pub(crate) async fn start_approved_provider_bundle_within(
    runtime: &Runtime,
    registry: &Arc<ProviderRegistry>,
    data_dir: &Path,
    cid: &str,
    budget: elastos_bundle_identity::Budget,
) -> anyhow::Result<ApprovedProviderStart> {
    use crate::bundle_admission::{self, BundleKind};
    use crate::outside_services::kept;
    use elastos_bundle_identity::LabCid;
    #[cfg(not(unix))]
    use elastos_bundle_identity::MANIFEST_FILE;
    use sha2::{Digest, Sha256};
    static LAUNCH_ID: AtomicU64 = AtomicU64::new(1);
    let mut held = lock_lifecycle(data_dir).await?;
    anyhow::ensure!(
        !crate::shared_files::home_is_locked(data_dir),
        "home_locked"
    );
    let hosts = &mut held.1;
    let config: elastos_runtime::bootstrap::ConfigFile =
        toml::Value::Table(crate::config_file::read(data_dir)?).try_into()?;
    runtime
        .configure_capsule_admission(
            data_dir,
            &config.trusted_keys.unwrap_or_default(),
            config.dev_mode.unwrap_or(false),
        )
        .await?;
    let cid: LabCid = cid.parse()?;
    let slot = bundle_admission::bundle_slot(data_dir, &cid);
    let walked = bundle_admission::walk_folder(&slot, budget)?;
    anyhow::ensure!(walked.bundle.cid() == cid, "provider_bundle_cid_mismatch");
    let trust = runtime.signature_verifier().await;
    // One detached signature. Admission, approval, and the running provider
    // share this acceptance. A signed release resolves name-only dependencies
    // from its records. A Home with no release keeps the store's CID pins.
    let dir = runtime.revocation_trust_dir(Some(data_dir))?;
    let set = crate::bundle_revocation::load_revocations(&dir)?;
    let signed = bundle_admission::signed_bundle(
        &bundle_admission::bundle_signature_path(data_dir, &cid),
        &walked.bundle,
        (&trust, &set),
    )?;
    #[cfg(unix)]
    let admitted = {
        let pins = crate::setup::installed_launch_release_pins(data_dir)
            .map_err(bundle_admission::stage_release_refusal)?;
        // A release binds the root and signer before reporting its kind.
        // A standalone program is refused before opening its dependencies.
        if pins.is_none() && walked.bundle.manifest_role() != "provider" {
            return Err(ProviderBundleKindMismatch.into());
        }
        bundle_admission::admit_capsule(
            data_dir,
            bundle_admission::CapsuleSource::Supplied(&signed),
            bundle_admission::AdmissionPolicy::Store {
                trust: (&trust, &set),
                pins: pins.as_deref(),
            },
            bundle_admission::budget_after(budget, &walked.report),
            data_dir,
        )
        .await?
        .provider
        .ok_or(ProviderBundleKindMismatch)?
    };
    #[cfg(not(unix))]
    bundle_admission::non_unix_installed_release_blocks_stage(data_dir)?;
    #[cfg(not(unix))]
    let admitted = bundle_admission::admit_bundle_manifest(&walked.bundle)?;
    if admitted.kind != BundleKind::Provider {
        return Err(ProviderBundleKindMismatch.into());
    }
    #[cfg(not(unix))]
    {
        bundle_admission::admit_module_record(&walked.bundle, &signed.accepted().signer_did)?;
        let manifest_bytes = walked
            .bundle
            .entry(MANIFEST_FILE)
            .context("provider manifest missing")?;
        bundle_admission::admit_pinned_closure(
            &cid,
            &admitted.manifest.name,
            manifest_bytes,
            (&trust, &set),
            bundle_admission::budget_after(budget, &walked.report),
            data_dir,
        )
        .await?;
    }
    drop(trust);
    let cid = cid.to_string();
    let expected =
        install_request_from_surface(&cid, &signed.accepted().signer_did, &admitted.surface)?;
    let scheme = expected.scheme.clone();
    let authority = admitted
        .surface
        .authority
        .as_ref()
        .context("provider authority missing")?;
    // A service of another maker has one program for each kind of computer.
    let outside = crate::outside_services::Service::of(
        &walked.bundle,
        &admitted,
        &signed.accepted().signer_did,
    )?;
    let program = match &outside {
        Some(service) => service.program_here()?,
        None => admitted.manifest.entrypoint.clone(),
    };
    let entry = walked
        .bundle
        .entry(&program)
        .context("provider entrypoint missing")?;
    let sha256 = hex::encode(Sha256::digest(entry));
    let checksum = format!("sha256:{sha256}");
    let checked = CheckedExecutable::pinned(&slot.join(&program), &checksum)
        .map_err(anyhow::Error::msg)?
        .with_home_data_dir(data_dir);
    // Only this approved bundle is copied when its slot is already executable.
    // Other providers keep the resolution they had before that copy.
    #[cfg(unix)]
    let checked = checked.require_private_copy();
    let program = crate::outside_services::limits::Program {
        length: entry.len() as u64,
        sha256,
    };
    let replacement = with_store(data_dir, false, |s| {
        Ok((s.replacements.get(&cid).cloned(), false))
    })?;
    let storage_root = match &outside {
        None => {
            let publisher = &signed.accepted().signer_did;
            let name = &admitted.manifest.name;
            let folder = service_folder(data_dir, publisher, name);
            go_on_with_saved_files(data_dir, &folder, &cid, publisher, name)?;
            folder
        }
        Some(service) => {
            make_way(
                (runtime, registry),
                data_dir,
                &service.name,
                &expected,
                replacement.as_deref(),
            )
            .await?
        }
    };
    let mut running = runtime.running_bundle_providers.lock().await;
    let predecessor = running
        .get(&scheme)
        .filter(|entry| Some(&entry.cid) == replacement.as_ref());
    anyhow::ensure!(
        (!running.contains_key(&scheme) || predecessor.is_some())
            && !running.values().any(|entry| entry.cid == cid)
            && (!registry.has_provider(&scheme).await || predecessor.is_some()),
        "provider_scheme_already_running"
    );
    // Re-read approval under the start lock, immediately before the confined entry.
    verify_approval(data_dir, &expected)?;
    // Reservation and interner capacity refuse before any process or root exists.
    claim_scheme_before_spawn(&scheme)?;
    let launch_id = LAUNCH_ID
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .map_err(|_| anyhow::anyhow!("provider launch ids exhausted"))?;
    // The successor owns the scheme under its bundle CID. The predecessor hands
    // that claim over in one registry write. The route accepts either verified
    // owner until settlement. The launch id fences the predecessor's exit watcher.
    let predecessor_owner = predecessor.map(|entry| entry.owner.clone());
    let owner = ClaimOwner::Capsule {
        name: cid.clone(),
        instance: launch_id.to_string(),
    };
    let config = ProviderConfig {
        base_path: storage_root.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let started = ProviderBridge::spawn_confined(
        "bundle-provider",
        authority,
        &checked,
        &storage_root,
        config,
    )
    .await;
    let confined = match (started, &outside) {
        (Err(error), Some(service)) => {
            // The old version goes on with the files it left.
            kept::go_back(data_dir, &service.name, &cid)?;
            crate::outside_services::limits::note(data_dir, &service.name, DID_NOT_START);
            return Err(error.into());
        }
        (started, _) => started?,
    };
    let bridge = confined.bridge().clone();
    let exit_watch = bridge.clone_exit_watch().await;
    let provider = Arc::new(CapsuleProvider::with_elastos_namespace(
        bridge.clone(),
        &scheme,
    ));
    let claimed = if let Some(predecessor_owner) = predecessor_owner.as_ref() {
        provider_claims::transfer_capsule(registry, predecessor_owner, &owner, provider).await
    } else {
        provider_claims::register_capsule(registry, &owner, provider).await
    };
    if let Err(error) = claimed {
        let _ = bridge.shutdown().await;
        return Err(error.into());
    }
    let registry_weak = Arc::downgrade(registry);
    let running_weak = Arc::downgrade(&runtime.running_bundle_providers);
    let watched_scheme = scheme.clone();
    let retained_exit = exit_watch.clone();
    let watcher = exit_watch.map(|exit_watch| {
        tokio::spawn(watch_provider_exit(
            exit_watch,
            registry_weak,
            running_weak,
            watched_scheme,
            launch_id,
        ))
    });
    if outside.is_some() {
        crate::outside_services::limits::clear_note(data_dir, &scheme);
    }
    let predecessor = running.insert(
        scheme,
        RunningBundleProvider {
            cid,
            publisher_did: signed.accepted().signer_did.clone(),
            launch_id,
            owner,
            program,
            bridge,
            watcher,
            stop: BundleStop::new(),
        },
    );
    drop(running);
    hosts.retain(|(running, registry)| running.strong_count() > 0 && registry.strong_count() > 0);
    let host = (
        Arc::downgrade(&runtime.running_bundle_providers),
        Arc::downgrade(registry),
    );
    if !hosts
        .iter()
        .any(|(running, registry)| running.ptr_eq(&host.0) && registry.ptr_eq(&host.1))
    {
        hosts.push(host);
    }
    if let Some(predecessor) = predecessor {
        let _ = predecessor.bridge.shutdown().await;
        if let Some(watcher) = predecessor.watcher {
            let _ = watcher.await;
        }
    }
    Ok(ApprovedProviderStart {
        exit_watch: retained_exit,
    })
}

pub async fn stop_approved_provider_bundle(
    runtime: &Runtime,
    registry: &ProviderRegistry,
    cid: &str,
) -> anyhow::Result<()> {
    stop_running_provider(&runtime.running_bundle_providers, registry, cid).await
}

async fn stop_running_provider(
    providers: &RunningBundleProviders,
    registry: &ProviderRegistry,
    cid: &str,
) -> anyhow::Result<()> {
    let claimed = {
        let running = providers.lock().await;
        running.iter().find_map(|(scheme, entry)| {
            (entry.cid == cid).then(|| {
                (
                    Arc::clone(&entry.stop),
                    scheme.clone(),
                    entry.launch_id,
                    Arc::clone(&entry.bridge),
                )
            })
        })
    };
    let Some((stop, scheme, launch_id, bridge)) = claimed else {
        return Ok(());
    };
    // The guard is the whole stop. Cancelling this call drops it, and the
    // next caller takes the gate and finishes the provider.
    let _guard = stop.gate.lock().await;
    let current = {
        let running = providers.lock().await;
        running
            .get(&scheme)
            .is_some_and(|entry| entry.launch_id == launch_id)
    };
    if !current {
        return Ok(());
    }
    #[cfg(test)]
    {
        stop.entered.fetch_add(1, Ordering::SeqCst);
        while !stop.release.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
    }
    let exit_watch = bridge.clone_exit_watch().await;
    let result = bridge.shutdown().await;
    let status = watch_exit_status(exit_watch).await;
    let watcher = {
        let mut running = providers.lock().await;
        match running.get_mut(&scheme) {
            Some(entry) if entry.launch_id == launch_id => entry.watcher.take(),
            _ => None,
        }
    };
    if let Some(watcher) = watcher {
        let _ = watcher.await;
    }
    withdraw(providers, registry, &scheme, launch_id).await;
    if status.is_none() {
        return result.map_err(Into::into);
    }
    if let Err(error) = result {
        tracing::warn!(%cid, ?status, %error, "Provider stopped and reaped after an unclean shutdown; removal can continue");
    }
    Ok(())
}

/// Stop every approved bundle provider this Runtime started, then let the
/// caller drop the registry. Each provider uses the same stop claim as
/// `stop_approved_provider_bundle`, so a concurrent stop shuts the bridge
/// down once. Watchers finish before this returns.
pub async fn shutdown_approved_providers(runtime: &Runtime, registry: &ProviderRegistry) {
    let cids = {
        let running = runtime.running_bundle_providers.lock().await;
        running
            .values()
            .map(|entry| entry.cid.clone())
            .collect::<Vec<_>>()
    };
    for cid in cids {
        let _ = stop_approved_provider_bundle(runtime, registry, &cid).await;
    }
}

/// A provider `elastos run --bundle` is holding, under the host lock.
pub struct ProviderSession {
    registry: Arc<ProviderRegistry>,
    exit_watch: Option<tokio::sync::watch::Receiver<Option<i32>>>,
    _lock: crate::host_lock::FileLock,
}

/// What `elastos run --bundle` started. A program or content keeps the
/// refusal codes of one budgeted walk. A provider runs under the host lock.
pub enum StoredBundleStart {
    Provider(ProviderSession),
    Finished { name: String, signer_did: String },
}

impl ProviderSession {
    pub fn exit_watch(&self) -> Option<tokio::sync::watch::Receiver<Option<i32>>> {
        self.exit_watch.clone()
    }

    pub async fn shutdown(self, runtime: &Runtime) {
        shutdown_approved_providers(runtime, &self.registry).await;
    }
}

/// The latest exit status the bridge published, or nothing when the watch is gone.
async fn watch_exit_status(
    exit_watch: Option<tokio::sync::watch::Receiver<Option<i32>>>,
) -> Option<i32> {
    let mut exit_watch = exit_watch?;
    loop {
        if let Some(status) = *exit_watch.borrow() {
            return Some(status);
        }
        if exit_watch.changed().await.is_err() {
            return None;
        }
    }
}

fn exit_status_text(status: i32) -> String {
    #[cfg(unix)]
    {
        if libc::WIFEXITED(status) {
            return format!("exit {}", libc::WEXITSTATUS(status));
        }
        if libc::WIFSIGNALED(status) {
            return format!("signal {}", libc::WTERMSIG(status));
        }
    }
    format!("status {status}")
}

/// `elastos run --bundle` observes the provider exit and returns a named error.
/// A missing watch is that same exit: the caller drops the host lock with the session.
pub async fn provider_run_ended(
    exit_watch: Option<tokio::sync::watch::Receiver<Option<i32>>>,
) -> anyhow::Result<()> {
    match watch_exit_status(exit_watch).await {
        Some(status) => anyhow::bail!("provider_exited: {}", exit_status_text(status)),
        None => anyhow::bail!("provider_exited"),
    }
}

/// Role from `capsule.json` only. This is not a bundle walk: a missing or
/// unreadable manifest is not a provider, so the one budgeted walk decides.
pub fn stored_bundle_is_provider(data_dir: &Path, cid: &str) -> bool {
    use std::io::Read;
    let Ok(cid) = cid.parse::<elastos_bundle_identity::LabCid>() else {
        return false;
    };
    let path = crate::bundle_admission::bundle_slot(data_dir, &cid)
        .join(elastos_bundle_identity::MANIFEST_FILE);
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut bytes = Vec::new();
    if file.take(64 * 1024).read_to_end(&mut bytes).is_err() {
        return false;
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    value.get("role").and_then(|role| role.as_str()) == Some("provider")
}

/// `runtime_abi` from `capsule.json` only. This is not a bundle walk.
/// A missing or unreadable manifest is not a library provider.
/// The read uses the same byte cap as capsule admission, so a valid
/// library manifest is not missed when it is larger than 64 KiB.
pub(crate) fn stored_bundle_is_carrier_library(data_dir: &Path, cid: &str) -> bool {
    stored_bundle_manifest(data_dir, cid)
        .is_ok_and(|value| value["runtime_abi"] == "elastos.carrier-library/v1")
}

/// The name a stored bundle gives itself.
pub(crate) fn stored_bundle_name(data_dir: &Path, cid: &str) -> Option<String> {
    Some(
        stored_bundle_manifest(data_dir, cid).ok()?["name"]
            .as_str()?
            .to_owned(),
    )
}

pub(crate) fn stored_bundle_manifest(
    data_dir: &Path,
    cid: &str,
) -> anyhow::Result<serde_json::Value> {
    use std::io::Read;
    let cid = cid.parse::<elastos_bundle_identity::LabCid>()?;
    let path = crate::bundle_admission::bundle_slot(data_dir, &cid)
        .join(elastos_bundle_identity::MANIFEST_FILE);
    let file = std::fs::File::open(path)?;
    let cap = elastos_common::capsule_manifest_file::MAX_CAPSULE_MANIFEST_BYTES;
    anyhow::ensure!(file.metadata()?.len() <= cap, "the manifest is too large");
    let mut bytes = Vec::new();
    file.take(cap).read_to_end(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// The pass that a stored connection module names, or none for one without and
/// for every other bundle. It only says what to ask for: a start takes the pass
/// from the manifest that it has checked, and compares.
pub(crate) fn stored_pass(
    data: &Path,
    cid: &str,
) -> anyhow::Result<Option<elastos_common::AccessPolicy>> {
    let mut manifest = stored_bundle_manifest(data, cid)?;
    if manifest["runtime_abi"] != "elastos.carrier-library/v1" {
        return Ok(None);
    }
    Ok(serde_json::from_value(manifest["access"].take())?)
}

/// Whether a connection module waits for the owner's answer under this CID.
pub(crate) fn module_waits(data: &Path, cid: &str) -> anyhow::Result<bool> {
    with_store(data, false, |store| {
        let waits = store.pending.get(cid);
        Ok((
            waits.is_some_and(|it| it.scheme == CONNECTION_SCHEME),
            false,
        ))
    })
}

/// The person who approved this bundle.
pub(crate) fn approver_of(data: &Path, cid: &str) -> anyhow::Result<String> {
    with_store(data, false, |store| {
        let grant = store
            .grants
            .get(cid)
            .context("the module is not approved")?;
        Ok((grant.granted_by_principal_id.clone(), false))
    })
}

/// The connection modules the owner approved: bundle CID and publisher. The
/// scheme names them, so a module whose files are damaged is still listed.
pub(crate) fn carrier_library_grants(data: &Path) -> anyhow::Result<Vec<(String, String)>> {
    with_store(data, false, |store| {
        let approved = |(cid, grant): (&String, &Grant)| {
            (grant.request.scheme == CONNECTION_SCHEME)
                .then(|| (cid.clone(), grant.request.publisher_did.clone()))
        };
        Ok((store.grants.iter().filter_map(approved).collect(), false))
    })
}

/// The library file of the module the owner approved, pinned to the bytes
/// that passed admission just now, and what Home says about itself to it. Same signature, trust, revocation, record
/// and approval checks as a provider that runs in its own process.
pub(crate) async fn approved_carrier_library(
    runtime: &Runtime,
    data_dir: &Path,
    cid: &str,
) -> anyhow::Result<(CheckedExecutable, crate::connection_module::Introduction)> {
    use crate::bundle_admission::{self, BundleKind, BUNDLE_WALK_BUDGET};
    use sha2::{Digest, Sha256};
    // A terminal may be staging a bundle just now. Home waits for it, as staging does.
    let _held = crate::app_install::wait_for_signature_lock(data_dir).await?;
    let config: elastos_runtime::bootstrap::ConfigFile =
        toml::Value::Table(crate::config_file::read(data_dir)?).try_into()?;
    runtime
        .configure_capsule_admission(
            data_dir,
            &config.trusted_keys.unwrap_or_default(),
            config.dev_mode.unwrap_or(false),
        )
        .await?;
    let cid: elastos_bundle_identity::LabCid = cid.parse()?;
    let slot = bundle_admission::bundle_slot(data_dir, &cid);
    let walked = bundle_admission::walk_folder(&slot, BUNDLE_WALK_BUDGET)?;
    anyhow::ensure!(walked.bundle.cid() == cid, "provider_bundle_cid_mismatch");
    let signature = bundle_admission::bundle_signature_path(data_dir, &cid);
    let (accepted, admitted) = runtime
        .admit_staged_bundle(
            &signature,
            &walked.bundle,
            &walked.report,
            BUNDLE_WALK_BUDGET,
            data_dir,
        )
        .await?;
    let admitted = admitted
        .filter(|admitted| admitted.kind == BundleKind::CarrierLibrary)
        .context("the bundle is not a connection module")?;
    let expected =
        install_request_from_surface(&cid.to_string(), &accepted.signer_did, &admitted.surface)?;
    verify_approval(data_dir, &expected)?;
    crate::connection_pass::admit(
        data_dir,
        &cid.to_string(),
        admitted.manifest.access.as_ref(),
    )?;
    let entry = walked
        .bundle
        .entry(&admitted.manifest.entrypoint)
        .context("the module's library is missing")?;
    let checksum = format!("sha256:{}", hex::encode(Sha256::digest(entry)));
    let checked = CheckedExecutable::pinned(&slot.join(&admitted.manifest.entrypoint), &checksum)
        .map_err(anyhow::Error::msg)?
        .with_home_data_dir(data_dir);
    // The slot can be written by this user. Home loads a sealed copy instead.
    #[cfg(unix)]
    let checked = checked.require_private_copy();
    let who = crate::connection_module::Introduction {
        data: data_dir.to_path_buf(),
        publisher_did: accepted.signer_did,
        module: admitted.manifest.name,
    };
    Ok((checked, who))
}

/// Start a stored bundle. Non-providers take the existing one-walk path, and
/// a locked Home starts none.
/// Providers take the host lock first, then the approved confined start.
pub async fn begin_stored_bundle(
    data_dir: &Path,
    cid: &str,
    runtime: &Runtime,
) -> anyhow::Result<StoredBundleStart> {
    if !stored_bundle_is_provider(data_dir, cid) {
        let app = async {
            Ok(runtime
                .run_by_bundle(data_dir, cid, Vec::new(), None)
                .await?)
        };
        let (handle, accepted) =
            crate::runtime_control::while_home_stays_open(data_dir, runtime, app).await?;
        return Ok(StoredBundleStart::Finished {
            name: handle.manifest.name,
            signer_did: accepted.signer_did,
        });
    }
    crate::runtime_control::refuse_with_a_passphrase(data_dir).await?;
    let registry = Arc::new(ProviderRegistry::new());
    let lock = crate::host_lock::acquire_host_process_lock(data_dir, "run", "bundle")?;
    let started = start_approved_provider_bundle(runtime, &registry, data_dir, cid).await?;
    Ok(StoredBundleStart::Provider(ProviderSession {
        registry,
        exit_watch: started.exit_watch(),
        _lock: lock,
    }))
}
mod reconcile;
pub use reconcile::*;

#[cfg(all(test, unix))]
mod lifecycle_tests {
    use super::*;
    use elastos_runtime::provider::{Provider, ProviderError};
    #[test]
    fn a_provider_folder_belongs_to_one_publisher_and_one_name() {
        let home = Path::new("/home");
        let notes = service_folder(home, "did:key:a", "notes");
        assert_eq!(service_folder(home, "did:key:a", "notes"), notes);
        for (publisher, name) in [
            ("did:key:b", "notes"),
            ("did:key:a", "Notes"),
            ("did:key:an", "otes"),
            ("did:key:a", "../notes"),
        ] {
            let other = service_folder(home, publisher, name);
            assert_ne!(other, notes, "{publisher} {name}");
            assert_eq!(other.parent(), Some(home));
        }
    }

    #[tokio::test]
    async fn lifecycle_file_lock_excludes_a_separate_staging_process() {
        const CHILD: &str = "ELASTOS_TEST_PROVIDER_LIFECYCLE_HOME";
        if let Some(path) = std::env::var_os(CHILD) {
            let error = match lock_lifecycle(Path::new(&path)).await {
                Ok(_) => panic!("competing process took the lifecycle lock"),
                Err(error) => error,
            };
            assert_eq!(
                error.downcast_ref::<std::io::Error>().unwrap().kind(),
                std::io::ErrorKind::WouldBlock
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let held = lock_lifecycle(dir.path()).await.unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "provider_install::lifecycle_tests::lifecycle_file_lock_excludes_a_separate_staging_process", "--nocapture"])
            .env(CHILD, dir.path()).output().unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        drop(held);
        assert!(lock_lifecycle(dir.path()).await.is_ok());
    }

    #[tokio::test]
    async fn lifecycle_releases_file_before_waking_mutex_waiter() {
        use std::future::Future;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::task::{Context, Wake, Waker};

        struct ProbeWake {
            path: std::path::PathBuf,
            woke: AtomicBool,
            file_was_free: AtomicBool,
        }
        impl Wake for ProbeWake {
            fn wake(self: Arc<Self>) {
                // Runs synchronously inside the mutex guard's drop, before the
                // enclosing tuple can drop its next field. No scheduling race.
                let file = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&self.path)
                    .unwrap();
                self.file_was_free
                    .store(file.try_lock().is_ok(), Ordering::SeqCst);
                self.woke.store(true, Ordering::SeqCst);
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let held = lock_lifecycle(dir.path()).await.unwrap();
        let probe = Arc::new(ProbeWake {
            path: dir.path().join(".provider-bundle.lock"),
            woke: AtomicBool::new(false),
            file_was_free: AtomicBool::new(false),
        });
        let waker = Waker::from(Arc::clone(&probe));
        let mut context = Context::from_waker(&waker);
        let mut next = Box::pin(lock_lifecycle(dir.path()));
        assert!(next.as_mut().poll(&mut context).is_pending());
        drop(held);
        assert!(probe.woke.load(Ordering::SeqCst));
        assert!(
            probe.file_was_free.load(Ordering::SeqCst),
            "mutex waiter woke while the lifecycle file was still locked"
        );
        assert!(next.await.is_ok());
    }

    struct Probe;
    #[async_trait::async_trait]
    impl Provider for Probe {
        fn schemes(&self) -> Vec<&'static str> {
            vec!["example"]
        }
        fn name(&self) -> &'static str {
            "lifecycle-probe"
        }
        async fn handle(
            &self,
            _: elastos_runtime::provider::ResourceRequest,
        ) -> Result<elastos_runtime::provider::ResourceResponse, ProviderError> {
            unreachable!()
        }
    }
    #[tokio::test]
    async fn stale_cleanup_keeps_successor_claim_and_map_entry() {
        let registry = Arc::new(ProviderRegistry::new());
        let owner = ClaimOwner::Capsule {
            name: "fixture".into(),
            instance: "2".into(),
        };
        provider_claims::register_capsule(&registry, &owner, Arc::new(Probe))
            .await
            .unwrap();
        let running: RunningBundleProviders = Default::default();
        running.lock().await.insert(
            "example".into(),
            RunningBundleProvider {
                cid: "fixture".into(),
                publisher_did: "fixture".into(),
                launch_id: 2,
                owner,
                program: crate::outside_services::limits::Program {
                    length: 0,
                    sha256: String::new(),
                },
                bridge: Arc::new(ProviderBridge::from_io(
                    tokio::io::empty(),
                    tokio::io::sink(),
                )),
                watcher: None,
                stop: BundleStop::new(),
            },
        );
        withdraw(&running, &registry, "example", 1).await;
        assert!(registry.has_provider("example").await);
        assert_eq!(running.lock().await.len(), 1);
        withdraw(&running, &registry, "example", 2).await;
        assert!(!registry.has_provider("example").await);
        assert!(running.lock().await.is_empty());
    }

    #[tokio::test]
    async fn registry_is_dropped_after_provider_shutdown() {
        let registry = Arc::new(ProviderRegistry::new());
        let running: RunningBundleProviders = Default::default();
        let (sender, receiver) = tokio::sync::watch::channel(None);
        let weak = Arc::downgrade(&registry);
        let before = super::WATCHER_PARKED.load(std::sync::atomic::Ordering::SeqCst);
        let task = tokio::spawn(super::watch_provider_exit(
            receiver,
            Arc::downgrade(&registry),
            Arc::downgrade(&running),
            "example".into(),
            1,
        ));
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while super::WATCHER_PARKED.load(std::sync::atomic::Ordering::SeqCst) == before {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the watcher parks before it holds the registry");
        assert_eq!(Arc::strong_count(&registry), 1);
        drop(registry);
        drop(running);
        assert!(weak.upgrade().is_none());
        sender.send(Some(0)).unwrap();
        task.await.unwrap();
    }

    #[tokio::test]
    async fn provider_updates_shutdown_awaits_watcher_before_provider_shutdown() {
        let (runtime, home) = crate::runtime::tests::test_runtime().await;
        let runtime = Arc::new(runtime);
        let registry = Arc::new(ProviderRegistry::new());
        let data = home.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let _host = crate::host_lock::acquire_host_process_lock(&data, "serve", "watcher-shutdown")
            .unwrap();
        let plant_update = || {
            let make_grant = |cid: &str| Grant {
                request: InstallRequest {
                    bundle_cid: cid.into(),
                    publisher_did: "did:key:test".into(),
                    scheme: "example".into(),
                    operations: vec!["get".into()],
                    asks: vec![],
                    rights: vec![],
                },
                granted_by_principal_id: "owner".into(),
                proof_binding_id: "proof".into(),
                granted_at: 1,
                signed_approval: None,
            };
            with_store(&data, true, |s| {
                s.grants.insert("old".into(), make_grant("old"));
                s.grants.insert("new".into(), make_grant("new"));
                s.replacements.insert("new".into(), "old".into());
                Ok(((), true))
            })
            .unwrap();
        };

        plant_update();
        let held = runtime.running_bundle_providers.lock().await;
        let worker = watch_updates(&runtime, &registry, &data);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while Arc::strong_count(&runtime) < 2 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("watcher entered reconcile_providers");
        let mut stopping = worker.stop.subscribe();
        let shutdown = tokio::spawn(worker.shutdown());
        let limit = std::time::Duration::from_secs(5);
        let stopped = tokio::time::timeout(limit, stopping.wait_for(|stop| *stop));
        assert!(*stopped.await.unwrap().unwrap());
        assert!(
            !shutdown.is_finished(),
            "shutdown returned before the in-flight watcher finished"
        );
        drop(held);
        tokio::time::timeout(std::time::Duration::from_secs(5), shutdown)
            .await
            .expect("watcher shutdown completed after in-flight reconcile unblocked")
            .unwrap();
        assert_eq!(Arc::strong_count(&runtime), 1);
        assert_eq!(Arc::strong_count(&registry), 1);

        plant_update();
        let _held = runtime.running_bundle_providers.lock().await;
        let mut wedged = watch_updates(&runtime, &registry, &data);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while Arc::strong_count(&runtime) < 2 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("wedged watcher entered reconcile_providers");
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            wedged.shutdown_within(std::time::Duration::from_millis(50)),
        )
        .await
        .expect("bounded watcher shutdown finished even while reconcile was wedged");
        assert_eq!(Arc::strong_count(&runtime), 1);
        assert_eq!(Arc::strong_count(&registry), 1);
    }
}

#[cfg(test)]
mod stop_gate_tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn alternate_home_paths_share_live_hosts_and_serialize_removal() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(dir.path(), &alias).unwrap();
        let spelling = alias.join("data/.");
        let before_creation = lifecycle(&spelling);
        let running: RunningBundleProviders = Arc::default();
        let registry = Arc::new(ProviderRegistry::new());
        let mut held = lock_lifecycle(&data).await.unwrap();
        let hosts = &mut held.1;
        hosts.push((Arc::downgrade(&running), Arc::downgrade(&registry)));
        assert!(Arc::ptr_eq(&before_creation, &lifecycle(&data)));
        assert!(Arc::ptr_eq(&before_creation, &lifecycle(&spelling)));
        assert!(tokio::time::timeout(
            std::time::Duration::from_millis(20),
            lock_lifecycle(&spelling)
        )
        .await
        .is_err());
        drop(held);
        let held = lock_lifecycle(&spelling).await.unwrap();
        let hosts = &held.1;
        assert_eq!(hosts.len(), 1);
        assert!(Arc::ptr_eq(&hosts[0].0.upgrade().unwrap(), &running));
    }

    #[tokio::test]
    async fn cancelled_owner_stop_lets_the_next_caller_finish() {
        let (runtime, _home) = crate::runtime::tests::test_runtime().await;
        let runtime = Arc::new(runtime);
        let registry = Arc::new(ProviderRegistry::new());
        let entered = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cid = "cancel-stop".to_string();
        runtime.running_bundle_providers.lock().await.insert(
            "example".into(),
            RunningBundleProvider {
                cid: cid.clone(),
                publisher_did: "fixture".into(),
                launch_id: 7,
                owner: ClaimOwner::Capsule {
                    name: cid.clone(),
                    instance: "7".into(),
                },
                program: crate::outside_services::limits::Program {
                    length: 0,
                    sha256: String::new(),
                },
                bridge: Arc::new(ProviderBridge::from_io(
                    tokio::io::empty(),
                    tokio::io::sink(),
                )),
                watcher: None,
                stop: BundleStop::park_until(Arc::clone(&entered), Arc::clone(&release)),
            },
        );
        let owner_runtime = Arc::clone(&runtime);
        let owner_registry = Arc::clone(&registry);
        let owner_cid = cid.clone();
        let owner = tokio::spawn(async move {
            super::stop_approved_provider_bundle(&owner_runtime, &owner_registry, &owner_cid).await
        });
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while entered.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the owner did not reach the stop");
        let waiter_runtime = Arc::clone(&runtime);
        let waiter_registry = Arc::clone(&registry);
        let waiter = tokio::spawn(async move {
            super::shutdown_approved_providers(&waiter_runtime, &waiter_registry).await;
        });
        tokio::task::yield_now().await;
        owner.abort();
        assert!(
            owner.await.unwrap_err().is_cancelled(),
            "the owner stop was not cancelled"
        );
        release.store(true, std::sync::atomic::Ordering::SeqCst);
        tokio::time::timeout(std::time::Duration::from_secs(2), waiter)
            .await
            .expect("a cancelled owner left the next stop waiting")
            .unwrap();
        assert_eq!(entered.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(runtime.running_bundle_providers.lock().await.is_empty());
    }
}

#[cfg(test)]
mod startup_wiring_tests {
    #[test]
    fn reserved_scheme_is_refused_before_it_is_interned() {
        // Confined wallet tests intern "wallet" for the lifetime of the test process.
        #[cfg(unix)]
        if !crate::binaries::run_isolated(
            "provider_install::startup_wiring_tests::reserved_scheme_is_refused_before_it_is_interned",
        ) {
            return;
        }
        let error = super::claim_scheme_before_spawn("wallet").unwrap_err();
        assert!(
            error.to_string().contains("provider_scheme_reserved"),
            "{error}"
        );
        assert!(!elastos_runtime::provider::provider_scheme_interned(
            "wallet"
        ));
    }

    #[test]
    fn scheme_claim_is_before_spawn() {
        let body = source_fn(
            include_str!("provider_install.rs"),
            "pub(crate) async fn start_approved_provider_bundle_within(",
        );
        let cid = body.find("provider_bundle_cid_mismatch").expect("slot CID");
        let signed = body.find("signed_bundle(").expect("signature");
        assert_eq!(body.matches("signed_bundle(").count(), 1);
        assert!(!body.contains("check_bundle_signature("));
        let launch = body.find("installed_launch_release_pins(").expect("launch");
        assert!(!body.contains("installed_stage_release_pins("));
        let kind = body.find("manifest_role()").expect("kind");
        let unix_closure = body.find("admit_capsule(").expect("unix closure");
        let pinned_closure = body
            .find("admit_pinned_closure(")
            .expect("non-unix closure");
        let unlock_trust = body.find("drop(trust)").expect("release trust guard");
        let digest = body.find("Sha256::digest(").expect("executable digest");
        let lock_running = body
            .find("running_bundle_providers.lock()")
            .expect("running lock");
        let approval = body.find("verify_approval(").expect("approval");
        let claim = body.find("claim_scheme_before_spawn(").expect("claim");
        let spawn = body.find("spawn_confined(").expect("spawn");
        assert!(
            cid < signed
                && signed < launch
                && launch < kind
                && kind < unix_closure
                && unix_closure < pinned_closure
                && pinned_closure < unlock_trust
                && unlock_trust < digest
                && digest < lock_running
                && lock_running < approval
                && approval < claim
                && claim < spawn
        );
    }

    #[test]
    fn stored_surface_compares_and_does_not_launch() {
        let text = include_str!("bundle_admission.rs");
        let start = text.find("fn stored_provider_surface(").expect("surface");
        let end = text[start..]
            .find("const MODULE_RECORD_FILE")
            .expect("record");
        let body = &text[start..start + end];
        assert!(body.contains("admit_staged_release_provider("));
        assert!(body.contains("admit_bundle_manifest("));
        assert!(body.contains(".record("));
        assert!(body.contains("approval_may_move: false"));
        assert!(!body.contains("admit_capsule("));
        assert!(!body.contains("close_release("));
    }

    #[test]
    fn signed_release_stage_fails_closed_off_unix() {
        let text = include_str!("bundle_admission.rs");
        let body = source_fn(text, "pub(crate) async fn close_staged_bundle(");
        let gate = body
            .find("non_unix_installed_release_blocks_stage(")
            .expect("release guard");
        let plain = body.find("staged_without_release(").expect("plain stage");
        assert!(gate < plain, "a signed release is staged before it is seen");
        let guard = source_fn(
            text,
            "pub(crate) fn non_unix_installed_release_blocks_stage(",
        );
        let source = guard
            .find("installed_release_source(")
            .expect("release source");
        let arm = &guard[source..];
        assert!(arm.contains("Ok(None)"));
        assert!(arm.contains("Ok(Some(_))"));
        assert!(arm.contains("Err(error)"));
        assert!(arm.contains("BundleRefusal::Store"));
        assert!(arm.contains("Signed capsule staging is unavailable"));
    }

    #[test]
    fn run_bundle_does_not_add_a_second_walk() {
        let text = include_str!("run_cmd.rs");
        let walk = ["checked_bundle", "_within("].concat();
        assert!(!text.contains(&walk));
    }

    #[test]
    fn home_start_keeps_the_provider_runtime_until_shutdown() {
        let infra = include_str!("server_infra.rs");
        let entry = include_str!("gateway_entry.rs");
        let gateway = include_str!("gateway_cmd.rs");
        let serve = include_str!("serve_cmd.rs");
        assert!(infra.contains("approved_provider_runtime"));
        assert!(entry.contains("approved_provider_runtime"));
        fn after_guard(text: &str, function: &str) {
            let marker = format!("fn {function}");
            let start = text
                .find(&marker)
                .unwrap_or_else(|| panic!("missing {function}"));
            let rest = &text[start..];
            let next = ["\nfn ", "\nasync fn ", "\npub async fn "]
                .into_iter()
                .filter_map(|needle| {
                    rest[marker.len()..]
                        .find(needle)
                        .map(|index| marker.len() + index)
                })
                .min()
                .unwrap_or(rest.len());
            let body = &rest[..next];
            let guard = body
                .find("_host_guard")
                .unwrap_or_else(|| panic!("{function} host guard"));
            let shutdown = body
                .find("shutdown_approved_providers")
                .unwrap_or_else(|| panic!("{function} shutdown"));
            assert!(
                guard < shutdown,
                "{function} shuts providers down after the host guard is taken"
            );
        }
        after_guard(gateway, "run_gateway_direct_with_ready");
        after_guard(gateway, "run_gateway_public");
        after_guard(serve, "run_serve");
    }

    fn host_lock_covers(body: &str, label: &str) {
        let lock_at = body
            .find("acquire_host_process_lock(")
            .unwrap_or_else(|| panic!("{label} starts approved providers without the host lock"));
        let serve_at = body
            .find("serve_web_capsule(")
            .unwrap_or_else(|| panic!("{label} does not serve the capsule"));
        assert!(
            lock_at < serve_at,
            "{label} takes the host lock after approved providers can start"
        );
        let mut depth = 0i32;
        for ch in body[lock_at..serve_at].chars() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    assert!(
                        depth >= 0,
                        "{label} drops the host lock before approved providers stop"
                    );
                }
                _ => {}
            }
        }
    }

    #[test]
    fn run_and_share_hold_the_host_lock_for_approved_providers() {
        let run = source_fn(include_str!("run_cmd.rs"), "pub async fn run_capsule");
        let share = source_fn(include_str!("share_cmd.rs"), "async fn open_capsule_dir");
        host_lock_covers(run, "elastos run");
        host_lock_covers(share, "elastos share open");
    }

    #[test]
    fn shutdown_uses_the_same_stop_claim() {
        let body = source_fn(
            include_str!("provider_install.rs"),
            "pub async fn shutdown_approved_providers",
        );
        assert!(
            body.contains("stop_approved_provider_bundle("),
            "shutdown shuts the bridge down without the stop claim"
        );
        assert!(
            !body.contains(".bridge.shutdown"),
            "shutdown calls ProviderBridge::shutdown beside the stop claim"
        );
        assert!(
            !body.contains("mem::take"),
            "shutdown removes providers before the stop claim"
        );
    }

    #[test]
    fn run_bundle_observes_provider_exit() {
        let text = include_str!("run_cmd.rs");
        let start = text.find("pub async fn run_bundle").expect("run_bundle");
        let body = &text[start..];
        let call = body
            .find("provider_run_ended")
            .expect("run_bundle observes the provider exit");
        assert!(
            !body.contains("std::future::pending"),
            "run --bundle waits forever when the provider exit watch is gone"
        );
        let shutdown = body[call..]
            .find("session.shutdown")
            .expect("shutdown follows the observed exit");
        assert!(shutdown > 0);
    }

    #[test]
    fn approved_bundle_requires_the_private_copy() {
        let body = source_fn(
            include_str!("provider_install.rs"),
            "pub(crate) async fn start_approved_provider_bundle_within(",
        );
        let home = body.find("with_home_data_dir(").expect("home");
        let copy = body
            .find("require_private_copy()")
            .expect("an approved bundle requires the private copy");
        let spawn = body.find("spawn_confined(").expect("spawn");
        assert!(home < copy && copy < spawn);
        let native = source_fn(
            include_str!("binaries.rs"),
            "pub fn checked_native_provider_with_data_dir",
        );
        assert!(
            !native.contains("require_private_copy"),
            "a native provider took the bundle private copy"
        );
    }

    #[test]
    fn empty_scheme_is_not_a_full_interner() {
        let error = super::claim_scheme_before_spawn("").unwrap_err();
        let text = error.to_string();
        assert!(text.contains("empty scheme claim"), "{text}");
        assert!(!text.contains("provider_scheme_interner_full"), "{text}");
    }

    #[test]
    fn run_bundle_reaps_before_a_ctrl_c_error_returns() {
        let body = source_fn(include_str!("run_cmd.rs"), "pub async fn run_bundle");
        let ctrl = body.find("tokio::signal::ctrl_c()").expect("ctrl_c");
        let arm = &body[ctrl..];
        let shutdown = arm.find("session.shutdown").expect("shutdown");
        assert!(
            !arm[..shutdown].contains("signal?"),
            "ctrl_c error drops the host lock before the provider is reaped"
        );
        assert!(
            arm[shutdown..].contains("received?"),
            "the ctrl_c error still returns after the provider is shut down"
        );
    }

    fn source_fn<'a>(text: &'a str, signature: &str) -> &'a str {
        let start = text
            .find(signature)
            .unwrap_or_else(|| panic!("missing {signature}"));
        let rest = &text[start..];
        let next = ["\nfn ", "\nasync fn ", "\npub async fn ", "\npub fn "]
            .into_iter()
            .filter_map(|needle| {
                rest[signature.len()..]
                    .find(needle)
                    .map(|index| signature.len() + index)
            })
            .min()
            .unwrap_or(rest.len());
        &rest[..next]
    }

    #[test]
    fn microvm_and_web_capsule_shut_approved_providers_down_on_exit() {
        let serve = source_fn(include_str!("serve_cmd.rs"), "pub async fn run_serve");
        let micro_at = serve.find("CapsuleType::MicroVM").expect("microvm branch");
        let micro_end = serve[micro_at..]
            .find("CapsuleType::Wasm")
            .expect("wasm branch");
        let micro = &serve[micro_at..micro_at + micro_end];
        let setup = micro
            .find("setup_server_infrastructure")
            .expect("microvm starts providers");
        let shutdown = micro
            .rfind("shutdown_approved_providers")
            .expect("microvm shuts providers down");
        assert!(setup < shutdown);
        assert!(
            !micro[setup..shutdown].contains("return "),
            "microvm serve returns before it shuts approved providers down"
        );
        let web = source_fn(include_str!("main.rs"), "async fn serve_web_capsule(");
        let setup = web
            .find("setup_server_infrastructure")
            .expect("web capsule starts providers");
        let shutdown = web
            .rfind("shutdown_approved_providers")
            .expect("web capsule shuts providers down");
        assert!(setup < shutdown);
        assert!(
            !web[setup..shutdown].contains("return "),
            "web capsule serve returns before it shuts approved providers down"
        );
    }

    #[test]
    fn provider_updates_shuts_down_before_providers_in_serve_and_gateway() {
        let serve = source_fn(include_str!("serve_cmd.rs"), "pub async fn run_serve");
        assert!(
            !serve.contains("drop(provider_updates)"),
            "serve_cmd drops provider_updates without awaiting shutdown"
        );
        let micro_at = serve.find("CapsuleType::MicroVM").expect("microvm branch");
        let wasm_at = serve.find("CapsuleType::Wasm").expect("wasm branch");
        let micro = &serve[micro_at..wasm_at];
        let micro_watcher = micro
            .find("provider_updates.shutdown().await")
            .expect("microvm shuts update watcher down");
        let micro_providers = micro
            .find("shutdown_approved_providers")
            .expect("microvm shuts providers down");
        assert!(micro_watcher < micro_providers);
        let tail = &serve[wasm_at..];
        let serve_watcher = tail
            .find("provider_updates.shutdown().await")
            .expect("serve shuts update watcher down");
        let serve_providers = tail
            .rfind("shutdown_approved_providers")
            .expect("serve shuts providers down");
        assert!(serve_watcher < serve_providers);

        let gateway = include_str!("gateway_cmd.rs");
        for function in [
            "pub async fn run_gateway_direct_with_ready",
            "async fn run_gateway_public",
        ] {
            let body = source_fn(gateway, function);
            assert!(
                !body.contains("drop(provider_updates)"),
                "{function} drops provider_updates without awaiting shutdown"
            );
            // A stop during the setup closes the providers before any watcher.
            let (_, body) = body
                .split_once("provider_install::watch_updates(")
                .unwrap_or_else(|| panic!("{function} starts the update watcher"));
            let watcher = body
                .find("provider_updates.shutdown().await")
                .unwrap_or_else(|| panic!("{function} shuts update watcher down"));
            let providers = body
                .find("shutdown_approved_providers")
                .unwrap_or_else(|| panic!("{function} shuts providers down"));
            assert!(watcher < providers, "{function}");
        }
    }
}

#[cfg(all(test, not(unix)))]
mod unsupported_tests {
    #[test]
    fn provider_install_store_refuses_before_effect() {
        let error = super::with_store::<()>(std::path::Path::new("unused"), false, |_| {
            panic!("unsupported store invoked effect")
        })
        .unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::Unsupported
        );
    }
}
