//! The identity of an agent and the key that signs for it.
//!
//! An agent is named by its first key for good. When that key is stolen, its
//! owner exchanges it: another key signs from then on, and the name stays.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AgentSigningKey {
    pub(crate) did: String,
    /// How often the key was exchanged; the key file has this number.
    pub(crate) exchanges: u64,
}

impl StoredAgent {
    /// The public half of the key that signs for this agent now.
    pub(crate) fn signing_did(&self) -> Option<&str> {
        match &self.signing_key {
            Some(key) => Some(&key.did),
            None => self.agent_did.as_deref(),
        }
    }
}

/// What an owner is shown of one of their agents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct AgentView {
    pub(crate) agent_id: String,
    pub(crate) display_name: String,
    pub(crate) agent_host: Option<AgentHostPackage>,
    pub(crate) created_at: u64,
    pub(crate) retired_at: Option<u64>,
    // Read-only. The activate route is what changes it.
    pub(crate) active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) agent_did: Option<String>,
    /// How often the agent's key was exchanged; its identity stayed.
    #[serde(skip_serializing_if = "is_zero")]
    pub(crate) key_exchanges: u64,
}

pub(super) fn view(agent: &StoredAgent) -> AgentView {
    AgentView {
        agent_id: agent.record.principal_id.clone(),
        display_name: agent.record.display_name.clone(),
        agent_host: agent.record.agent_host_package.clone(),
        created_at: agent.record.created_at,
        retired_at: agent.record.retired_at,
        active: agent.active,
        agent_did: agent.agent_did.clone(),
        key_exchanges: agent.signing_key.as_ref().map_or(0, |key| key.exchanges),
    }
}

pub(super) fn repeated_or_invalid_agent_did(
    agents: &[StoredAgent],
    device_did: Option<&str>,
) -> Option<&'static str> {
    for (index, agent) in agents.iter().enumerate() {
        if agent.signing_key.as_ref().is_some_and(|key| {
            key.exchanges == 0 || agent.agent_did.as_deref().is_none_or(|did| did == key.did)
        }) {
            return Some(BAD_AGENT_DID);
        }
        let dids = |agent: &StoredAgent| {
            let signing = agent.signing_key.as_ref().map(|key| key.did.clone());
            agent.agent_did.clone().into_iter().chain(signing)
        };
        for did in dids(agent) {
            if crate::crypto::decode_did_key(&did).is_err() {
                return Some(BAD_AGENT_DID);
            }
            if device_did == Some(did.as_str()) {
                return Some(BAD_AGENT_DID);
            }
            if agents[..index]
                .iter()
                .any(|other| dids(other).any(|other| other == did))
            {
                return Some(REPEATED_AGENT_DID);
            }
        }
    }
    None
}

/// `new` is `old` with another signing key, numbered one higher, and
/// `updated_at` moved, and nothing else changed.
pub(super) fn exchanges_key(old: &StoredAgent, new: &StoredAgent) -> bool {
    let Some(key) = &new.signing_key else {
        return false;
    };
    let mut expected = old.clone();
    expected.signing_key = Some(key.clone());
    expected.record.updated_at = new.record.updated_at;
    let exchanged = old.signing_key.as_ref().map_or(0, |key| key.exchanges);
    old.record.retired_at.is_none()
        && old.signing_did().is_some_and(|did| did != key.did)
        && exchanged.checked_add(1) == Some(key.exchanges)
        && expected == *new
}

/// Exchanges the signing key of one of the caller's agents. The agent keeps
/// its id, its identity, its storage and its settings. Whatever the earlier key
/// signed and still waits, a plan above all, no longer passes for this agent's.
/// `confirmed` uses up the owner's passkey yes, after every refusal.
pub(crate) fn exchange_key(
    data_dir: &Path,
    caller: &Caller<'_>,
    agent_id: &str,
    now: u64,
    confirmed: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<AgentView> {
    require_build()?;
    exchange_key_in_any_build(data_dir, caller, agent_id, now, confirmed)
}

pub(super) fn exchange_key_in_any_build(
    data_dir: &Path,
    caller: &Caller<'_>,
    agent_id: &str,
    now: u64,
    confirmed: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<AgentView> {
    let opened = open(data_dir, true)?;
    if opened.file.enabled.is_none() {
        return refused(NOT_ENABLED);
    }
    let owner = caller_person(&opened.owner_file, caller)?;
    let mut after = opened.file.clone();
    let Some(agent) = after
        .agents
        .iter_mut()
        .find(|agent| agent.record.principal_id == agent_id && owned_by(agent, owner))
    else {
        return refused(NO_SUCH_AGENT);
    };
    if agent.record.retired_at.is_some() {
        return refused(ALREADY_RETIRED);
    }
    if agent.agent_did.is_none() {
        return refused(crate::agent_admission::NO_SIGNING_KEY);
    }
    let earlier = agent.signing_key.as_ref().map_or(0, |key| key.exchanges);
    let (Some(exchanges), Some(sequence)) =
        (earlier.checked_add(1), opened.file.sequence.checked_add(1))
    else {
        return refused(BAD_SEQUENCE);
    };
    after.sequence = sequence;
    let root = agent.record.localhost_root.clone();
    #[cfg(unix)]
    let data_key = crate::auth::open_agent_root_data_key(data_dir, &agent.protection)?;
    #[cfg(not(unix))]
    let data_key = [0u8; 32];
    confirmed()?;
    let forget = |exchanges| {
        crate::agent_signing_key::remove_agent_signing_key_file_after(data_dir, &root, exchanges)
    };
    let did = crate::agent_signing_key::mint_and_store_agent_signing_key_after(
        data_dir,
        agent_id,
        &root,
        &data_key,
        &agent.protection,
        exchanges,
        now,
    )
    .inspect_err(|_| forget(exchanges))?;
    agent.signing_key = Some(AgentSigningKey { did, exchanges });
    agent.record.updated_at = now;
    let shown = view(agent);
    if let Err(err) = write(
        data_dir,
        &opened,
        Operation::ExchangeKey,
        &after,
        caller,
        agent_id,
        now,
    ) {
        // As in create: the record may name the new key although the write
        // failed after it. A key that may still be needed stays.
        if !agent_key_committed(data_dir, agent_id, exchanges) {
            forget(exchanges);
        }
        return Err(err);
    }
    forget(earlier);
    Ok(shown)
}

/// True when the record names key `exchanges` of this agent, or cannot be read.
fn agent_key_committed(data_dir: &Path, agent_id: &str, exchanges: u64) -> bool {
    let read = agent_file_path(data_dir)
        .ok()
        .and_then(|path| read_agent_file(data_dir, &path).ok());
    match read {
        Some(None) => false,
        Some(Some(bytes)) => parse_strict(&bytes).map_or(true, |file| {
            file.agents.iter().any(|agent| {
                agent.record.principal_id == agent_id
                    && agent
                        .signing_key
                        .as_ref()
                        .is_some_and(|key| key.exchanges == exchanges)
            })
        }),
        None => true,
    }
}

/// The public half of the key that signs now for this owner's agent, or `None`
/// where `live_agent_did` has none.
pub(crate) fn live_agent_signing_did(
    data_dir: &Path,
    owner_id: &str,
    agent_id: &str,
) -> anyhow::Result<Option<String>> {
    let opened = open(data_dir, false)?;
    let agent = opened.file.agents.iter().find(|agent| {
        agent.record.principal_id == agent_id
            && agent.record.owner.as_deref() == Some(owner_id)
            && agent.record.retired_at.is_none()
    });
    Ok(agent.and_then(|agent| agent.signing_did().map(str::to_string)))
}

/// The public identity of this owner's agent, or `None` when it has none, is
/// retired, or belongs to somebody else. Turning an agent off keeps it.
pub(crate) fn live_agent_did(
    data_dir: &Path,
    owner_id: &str,
    agent_id: &str,
) -> anyhow::Result<Option<String>> {
    let opened = open(data_dir, false)?;
    let agent = opened.file.agents.iter().find(|agent| {
        agent.record.principal_id == agent_id
            && agent.record.owner.as_deref() == Some(owner_id)
            && agent.record.retired_at.is_none()
    });
    Ok(agent.and_then(|agent| agent.agent_did.clone()))
}
