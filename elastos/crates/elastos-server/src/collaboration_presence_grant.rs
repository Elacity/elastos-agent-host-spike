//! A person's grant to be shown in Community: a capability token the Runtime
//! mints for that person (subject = principal id, action `message`, resource
//! `elastos://chat/presence/<network>/<conversation>/always|while-open`) when
//! they answer in Inbox or System → Security (Community section), and validates with all twelve
//! checks on every announcement.
//!
//! The token lives with its holder, the Runtime acting for that person, in one
//! owner-only file in the person's own principal root. No capsule sees it;
//! routes report the mode only. The file is new, so every file an older
//! Runtime reads keeps its exact shape and Undo still loads.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::Context;
use elastos_runtime::capability::token::TokenId;
use elastos_runtime::capability::{
    Action, CapabilityManager, CapabilityToken, ResourceId, TokenConstraints,
};
use serde::{Deserialize, Serialize};

pub(crate) const PRESENCE_GRANT_SCHEMA: &str = "elastos.community.presence-grant/v1";
const PRESENCE_RESOURCE_PREFIX: &str = "elastos://chat/presence";
const PRESENCE_GRANT_OBJECT: &str = ".AppData/ElastOS/Home/community-presence.json";
const MAX_PRESENCE_GRANT_BYTES: usize = 4 * 1024;
/// A token that keeps validating is audited once per hour; every refusal is
/// audited when it happens.
const SUCCESS_AUDIT_INTERVAL_SECS: u64 = 60 * 60;

/// When a granted person may be announced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PresenceMode {
    /// While the Home runs: the Runtime timer announces.
    Always,
    /// Only while Community is open in Chat: Chat's heartbeat announces.
    WhileOpen,
}

impl PresenceMode {
    fn resource_suffix(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::WhileOpen => "while-open",
        }
    }
}

/// An answer that grants nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PresenceStatus {
    /// Chat asked; the Inbox card is open.
    Requested,
    /// Later: no question; Community offers one "Join" button.
    Deferred,
    /// Never: no card, no line, until changed in System → Security (Community section).
    Refused,
    /// System's Hidden: the grant was revoked.
    Hidden,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PresenceScope {
    pub(crate) network_id: String,
    pub(crate) conversation_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PresenceGrant {
    scope: PresenceScope,
    mode: PresenceMode,
    /// `CapabilityToken::to_base64`; never leaves the Runtime.
    token: String,
    token_id: String,
    /// The Profile the person granted as; any other Profile revokes.
    profile_did: String,
    issued_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PresenceRequest {
    scope: PresenceScope,
    status: PresenceStatus,
    at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PresenceGrantFile {
    schema: String,
    principal_id: String,
    localhost_root: String,
    grants: Vec<PresenceGrant>,
    requests: Vec<PresenceRequest>,
}

/// The person's answer, in Inbox or System → Security (Community section).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PresenceDecision {
    Always,
    WhileOpen,
    Later,
    Never,
    /// System's "Hidden": revokes a grant.
    Hidden,
}

/// Who is about to announce a person. Each asks for exactly one resource:
/// the Runtime timer `/always`, Chat's heartbeat `/while-open`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PresencePublisher {
    /// The Runtime timer, whether or not anyone has Home open.
    Runtime,
    /// Chat, while its Community view is visible.
    CommunityOpen,
}

impl PresencePublisher {
    fn mode(self) -> PresenceMode {
        match self {
            Self::Runtime => PresenceMode::Always,
            Self::CommunityOpen => PresenceMode::WhileOpen,
        }
    }
}

/// The publisher and grant generation that authorized preparation. This holds
/// a digest of the token id, never the bearer token. The existing immutable
/// request id carries it through persistence and restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GrantedPresence {
    pub(crate) mode: PresenceMode,
    generation: String,
}

impl GrantedPresence {
    fn from_grant(grant: &PresenceGrant) -> Self {
        use sha2::{Digest, Sha256};
        Self {
            mode: grant.mode,
            generation: hex::encode(Sha256::digest(grant.token_id.as_bytes())),
        }
    }

    fn request_prefix(&self) -> String {
        format!(
            "presence:{}:{}:",
            self.mode.resource_suffix(),
            self.generation
        )
    }

    pub(crate) fn bind_request_id(&self, request_id: &str) -> String {
        use sha2::{Digest, Sha256};
        format!(
            "{}{}",
            self.request_prefix(),
            hex::encode(Sha256::digest(request_id.as_bytes()))
        )
    }

    fn authorizes_request(&self, request_id: &str) -> bool {
        let prefix = self.request_prefix();
        request_id
            .strip_prefix(prefix.as_str())
            .is_some_and(|suffix| {
                suffix.len() == 64 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
    }
}

/// The Runtime's capability manager plus when each presence token's success
/// was last audited. Only audit timestamps are remembered: a success never
/// lets a later call skip validation.
pub(crate) struct PresenceAuthority {
    manager: Arc<CapabilityManager>,
    success_audited_at: Mutex<HashMap<String, u64>>,
}

impl PresenceAuthority {
    pub(crate) fn new(manager: Arc<CapabilityManager>) -> Self {
        Self {
            manager,
            success_audited_at: Mutex::new(HashMap::new()),
        }
    }

    #[cfg(unix)]
    #[cfg(test)]
    pub(crate) fn manager(&self) -> &Arc<CapabilityManager> {
        &self.manager
    }

    fn success_audit_due(&self, token_id: &str, now: u64) -> bool {
        self.success_audited_at
            .lock()
            .map(|audited| {
                audited
                    .get(token_id)
                    .is_none_or(|at| now.saturating_sub(*at) >= SUCCESS_AUDIT_INTERVAL_SECS)
            })
            .unwrap_or(true)
    }

    fn record_success_audit(&self, token_id: &str, now: u64) {
        if let Ok(mut audited) = self.success_audited_at.lock() {
            audited.insert(token_id.to_string(), now);
        }
    }

    fn forget(&self, token_id: &str) {
        if let Ok(mut audited) = self.success_audited_at.lock() {
            audited.remove(token_id);
        }
    }
}

pub(crate) fn presence_resource(scope: &PresenceScope, mode: PresenceMode) -> ResourceId {
    ResourceId::new(format!(
        "{PRESENCE_RESOURCE_PREFIX}/{}/{}/{}",
        scope.network_id,
        scope.conversation_id,
        mode.resource_suffix()
    ))
}

fn object_uri(data_dir: &std::path::Path, principal_id: &str) -> anyhow::Result<String> {
    Ok(format!(
        "{}/{PRESENCE_GRANT_OBJECT}",
        crate::auth::principal_stored_localhost_root(Some(data_dir), principal_id)
            .map_err(|err| anyhow::anyhow!(err))?
    ))
}

fn object_path(
    data_dir: &std::path::Path,
    principal_id: &str,
) -> anyhow::Result<std::path::PathBuf> {
    elastos_common::localhost::rooted_localhost_fs_path(
        data_dir,
        &object_uri(data_dir, principal_id)?,
    )
    .ok_or_else(|| anyhow::anyhow!("invalid Community presence grant root"))
}

fn empty_file(data_dir: &std::path::Path, principal_id: &str) -> anyhow::Result<PresenceGrantFile> {
    Ok(PresenceGrantFile {
        schema: PRESENCE_GRANT_SCHEMA.to_string(),
        principal_id: principal_id.to_string(),
        localhost_root: crate::auth::principal_stored_localhost_root(Some(data_dir), principal_id)
            .map_err(|err| anyhow::anyhow!(err))?,
        grants: Vec::new(),
        requests: Vec::new(),
    })
}

fn load_file(data_dir: &std::path::Path, principal_id: &str) -> anyhow::Result<PresenceGrantFile> {
    let path = object_path(data_dir, principal_id)?;
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return empty_file(data_dir, principal_id)
        }
        Err(error) => return Err(error).context("could not inspect Community presence grant"),
        Ok(metadata) if !metadata.is_file() => {
            anyhow::bail!("Community presence grant must be a regular file")
        }
        Ok(_) => {}
    }
    let localhost_root = crate::auth::principal_stored_localhost_root(Some(data_dir), principal_id)
        .map_err(|err| anyhow::anyhow!(err))?;
    let raw = crate::auth::read_principal_root_object(
        data_dir,
        principal_id,
        &localhost_root,
        &object_uri(data_dir, principal_id)?,
        &path,
    )?;
    if raw.len() > MAX_PRESENCE_GRANT_BYTES {
        anyhow::bail!("Community presence grant is too large");
    }
    let file: PresenceGrantFile =
        serde_json::from_slice(&raw).context("invalid Community presence grant")?;
    if file.schema != PRESENCE_GRANT_SCHEMA
        || file.principal_id != principal_id
        || file.localhost_root != localhost_root
    {
        anyhow::bail!("Community presence grant belongs to another schema or person");
    }
    Ok(file)
}

fn save_file(
    data_dir: &std::path::Path,
    principal_id: &str,
    file: &PresenceGrantFile,
) -> anyhow::Result<()> {
    let path = object_path(data_dir, principal_id)?;
    if let Some(parent) = path.parent() {
        crate::auth::create_owner_only_dir_all(data_dir, parent)?;
        crate::collaboration_core::ensure_owner_only_directory(parent)?;
    }
    let raw = serde_json::to_vec(file)?;
    if raw.len() > MAX_PRESENCE_GRANT_BYTES {
        anyhow::bail!("Community presence grant is too large");
    }
    crate::auth::write_principal_root_object(
        data_dir,
        principal_id,
        &crate::auth::principal_stored_localhost_root(Some(data_dir), principal_id)
            .map_err(|err| anyhow::anyhow!(err))?,
        &object_uri(data_dir, principal_id)?,
        &path,
        &raw,
    )
}

/// Remove `token_id`'s grant if it is still the one on file; a newer
/// decision written meanwhile is kept.
async fn drop_grant(data_dir: &std::path::Path, principal_id: &str, token_id: &str) {
    let _turn = ANSWERS.lock().await;
    let Ok(mut file) = load_file(data_dir, principal_id) else {
        return;
    };
    let before = file.grants.len();
    file.grants.retain(|grant| grant.token_id != token_id);
    if file.grants.len() != before {
        if let Err(error) = save_file(data_dir, principal_id, &file) {
            tracing::warn!("could not remove a failed Community presence grant: {error:#}");
        }
    }
}

/// A valid answer whose token still has the earlier form, or is from ahead of the clock.
async fn is_earlier_grant(
    authority: &PresenceAuthority,
    principal_id: &str,
    grant: &PresenceGrant,
    token: &CapabilityToken,
) -> bool {
    crate::saved_permission::is_renewable(
        &authority.manager,
        token,
        principal_id,
        Action::Message,
        &presence_resource(&grant.scope, grant.mode),
    )
    .await
}

/// The grant and token to check: the ones on file, or a current token for a
/// valid answer in the earlier form, saved in its place. `None`: the answer
/// stays as it is and nothing is announced now.
async fn renewed_grant(
    authority: &PresenceAuthority,
    data_dir: &std::path::Path,
    principal_id: &str,
    grant: PresenceGrant,
    token: CapabilityToken,
) -> Option<(PresenceGrant, CapabilityToken)> {
    let Some(renewed) = crate::saved_permission::renew(
        data_dir,
        &authority.manager,
        &token,
        principal_id,
        Action::Message,
        &presence_resource(&grant.scope, grant.mode),
    )
    .await
    .ok()?
    else {
        return Some((grant, token));
    };
    let turn = ANSWERS.lock().await;
    let mut file = load_file(data_dir, principal_id).ok()?;
    let saved = file.grants.iter_mut().find(|saved| **saved == grant)?;
    saved.token = renewed.to_base64().ok()?;
    saved.token_id = renewed.id().to_string();
    let grant = saved.clone();
    save_file(data_dir, principal_id, &file)
        .inspect_err(|error| {
            tracing::warn!("could not renew a Community presence grant: {error:#}")
        })
        .ok()?;
    drop(turn);
    // A new answer revokes the token it read before it saves. If that was the
    // earlier token, the new answer decides.
    if !is_earlier_grant(authority, principal_id, &grant, &token).await {
        drop_grant(data_dir, principal_id, &grant.token_id).await;
        return None;
    }
    crate::saved_permission::retire(&authority.manager, &token).await;
    Some((grant, renewed))
}

/// Product state for Chat and System: `requested`, `deferred`, `refused`,
/// `hidden`, `always`, `while_open`, or `None` (not asked yet, or a grant
/// that stopped validating and was removed, so Chat asks again).
pub(crate) fn state(
    data_dir: &std::path::Path,
    principal_id: &str,
    scope: &PresenceScope,
) -> anyhow::Result<Option<&'static str>> {
    let file = load_file(data_dir, principal_id)?;
    if let Some(grant) = file.grants.iter().find(|grant| &grant.scope == scope) {
        return Ok(Some(match grant.mode {
            PresenceMode::Always => "always",
            PresenceMode::WhileOpen => "while_open",
        }));
    }
    Ok(file
        .requests
        .iter()
        .find(|request| &request.scope == scope)
        .map(|request| match request.status {
            PresenceStatus::Requested => "requested",
            PresenceStatus::Deferred => "deferred",
            PresenceStatus::Refused => "refused",
            PresenceStatus::Hidden => "hidden",
        }))
}

/// When the open Inbox request for `scope` was filed, if one is open.
pub(crate) fn open_request_at(
    data_dir: &std::path::Path,
    principal_id: &str,
    scope: &PresenceScope,
) -> anyhow::Result<Option<u64>> {
    let file = load_file(data_dir, principal_id)?;
    if file.grants.iter().any(|grant| &grant.scope == scope) {
        return Ok(None);
    }
    Ok(file
        .requests
        .iter()
        .find(|request| &request.scope == scope && request.status == PresenceStatus::Requested)
        .map(|request| request.at))
}

/// Chat asks once: a first Community open, or the person's own "Show me in
/// Community" after Later. Never, Hidden and any grant are kept. It never
/// grants anything.
pub(crate) async fn request(
    data_dir: &std::path::Path,
    principal_id: &str,
    scope: &PresenceScope,
    asked_by_person: bool,
    now: u64,
) -> anyhow::Result<()> {
    let _turn = ANSWERS.lock().await;
    let mut file = load_file(data_dir, principal_id)?;
    if file.grants.iter().any(|grant| &grant.scope == scope) {
        return Ok(());
    }
    let ask = match file.requests.iter().find(|request| &request.scope == scope) {
        None => true,
        Some(request) => request.status == PresenceStatus::Deferred && asked_by_person,
    };
    if !ask {
        return Ok(());
    }
    file.requests.retain(|request| &request.scope != scope);
    file.requests.push(PresenceRequest {
        scope: scope.clone(),
        status: PresenceStatus::Requested,
        at: now,
    });
    save_file(data_dir, principal_id, &file)
}

/// May `publisher` announce this person in `scope` now? Validates the held
/// token against the live capability store on every call, for the one
/// resource this publisher may ask for. `None`: no grant for this publisher,
/// not decided, unreadable, or the token failed (it is then removed, so Chat
/// asks again). A Profile other than the one granted revokes the token.
pub(crate) async fn presence_grant(
    authority: &PresenceAuthority,
    data_dir: &std::path::Path,
    principal_id: &str,
    profile_did: &str,
    scope: &PresenceScope,
    publisher: PresencePublisher,
    now: u64,
) -> Option<GrantedPresence> {
    let file = load_file(data_dir, principal_id).ok()?;
    let grant = file
        .grants
        .into_iter()
        .find(|grant| &grant.scope == scope)?;
    // A token is presented only to the publisher its recorded mode names;
    // the recorded mode is not trusted beyond that, the token's signed
    // resource decides below.
    if grant.mode != publisher.mode() {
        return None;
    }
    let token = match CapabilityToken::from_base64(&grant.token) {
        Ok(token) if token.id().to_string() == grant.token_id => token,
        _ => {
            authority.forget(&grant.token_id);
            drop_grant(data_dir, principal_id, &grant.token_id).await;
            return None;
        }
    };
    if grant.profile_did != profile_did {
        authority
            .manager
            .revoke(*token.id(), "profile changed")
            .await
            .unwrap_or_else(
                |error| tracing::error!(%error, "Presence revocation persistence failed"),
            );
        authority.forget(&grant.token_id);
        drop_grant(data_dir, principal_id, &grant.token_id).await;
        return None;
    }
    let (grant, token) = renewed_grant(authority, data_dir, principal_id, grant, token).await?;
    if validate_presence_grant(authority, principal_id, scope, &grant, &token, now).await {
        Some(GrantedPresence::from_grant(&grant))
    } else {
        authority.forget(&grant.token_id);
        drop_grant(data_dir, principal_id, &grant.token_id).await;
        None
    }
}

/// Check the live capability without changing the holder's grant file.
async fn validate_presence_grant(
    authority: &PresenceAuthority,
    principal_id: &str,
    scope: &PresenceScope,
    grant: &PresenceGrant,
    token: &CapabilityToken,
    now: u64,
) -> bool {
    let audit_success = authority.success_audit_due(&grant.token_id, now);
    match authority
        .manager
        .validate_recurring(
            token,
            principal_id,
            Action::Message,
            &presence_resource(scope, grant.mode),
            None,
            audit_success,
        )
        .await
    {
        Ok(()) => {
            if audit_success {
                authority.record_success_audit(&grant.token_id, now);
            }
            true
        }
        Err(error) => {
            tracing::info!("Community presence grant no longer valid: {error}");
            false
        }
    }
}

/// Publisher maintenance checks the current grant and retires a failed holder.
/// Effects use `own_presence_operation_authorized` with their original binding.
pub(crate) async fn current_presence_grant_usable(
    authority: &PresenceAuthority,
    data_dir: &std::path::Path,
    principal_id: &str,
    profile_did: &str,
    scope: &PresenceScope,
    now: u64,
) -> bool {
    let Some(mode) = load_file(data_dir, principal_id).ok().and_then(|file| {
        file.grants
            .into_iter()
            .find(|grant| &grant.scope == scope)
            .map(|grant| grant.mode)
    }) else {
        return false;
    };
    let publisher = match mode {
        PresenceMode::Always => PresencePublisher::Runtime,
        PresenceMode::WhileOpen => PresencePublisher::CommunityOpen,
    };
    presence_grant(
        authority,
        data_dir,
        principal_id,
        profile_did,
        scope,
        publisher,
        now,
    )
    .await
    .is_some()
}

/// An effect presents the generation and publisher that prepared its operation.
/// A newer valid grant cannot revive work from an older generation. Snapshot
/// checks pass false for retirement; only lifecycle/effect calls change state.
pub(crate) async fn own_presence_operation_authorized(
    authority: &PresenceAuthority,
    data_dir: &std::path::Path,
    operation: &crate::esp_binding::EspRequestBinding,
    profile_did: &str,
    scope: &PresenceScope,
    now: u64,
    retire_denied: bool,
) -> bool {
    let principal_id = operation.principal.as_str();
    let Some(grant) = load_file(data_dir, principal_id)
        .ok()
        .and_then(|file| file.grants.into_iter().find(|grant| &grant.scope == scope))
    else {
        return false;
    };
    if !GrantedPresence::from_grant(&grant).authorizes_request(&operation.request_id) {
        return false;
    }
    let token = match CapabilityToken::from_base64(&grant.token) {
        Ok(token) if token.id().to_string() == grant.token_id => token,
        _ => {
            if retire_denied {
                authority.forget(&grant.token_id);
                drop_grant(data_dir, principal_id, &grant.token_id).await;
            }
            return false;
        }
    };
    let allowed = if grant.profile_did != profile_did {
        if retire_denied {
            authority
                .manager
                .revoke(*token.id(), "profile changed")
                .await
                .unwrap_or_else(
                    |error| tracing::error!(%error, "Presence revocation persistence failed"),
                );
        }
        false
    } else if is_earlier_grant(authority, principal_id, &grant, &token).await {
        // This work was prepared under the earlier token, so it is not sent.
        // The answer stays, and the next announcement renews its token.
        return false;
    } else {
        validate_presence_grant(authority, principal_id, scope, &grant, &token, now).await
    };
    if !allowed && retire_denied {
        authority.forget(&grant.token_id);
        drop_grant(data_dir, principal_id, &grant.token_id).await;
    }
    allowed
}

/// Answers come one after the other: the later press counts, also while the
/// earlier one still waits for its revocation. Whatever else changes the file
/// takes its turn too, so that it does not save over an answer.
static ANSWERS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Records the person's own answer, from Inbox or System → Security (Community section) only.
/// Always and Only-while-open mint a token for `principal_id`; any change
/// revokes the token it replaces (persisted before this returns).
pub(crate) async fn set_presence_grant(
    authority: &PresenceAuthority,
    data_dir: &std::path::Path,
    principal_id: &str,
    profile_did: &str,
    scope: &PresenceScope,
    decision: PresenceDecision,
    now: u64,
) -> anyhow::Result<()> {
    let _turn = ANSWERS.lock().await;
    let mut file = load_file(data_dir, principal_id)?;
    let mode = match decision {
        PresenceDecision::Always => Some(PresenceMode::Always),
        PresenceDecision::WhileOpen => Some(PresenceMode::WhileOpen),
        PresenceDecision::Later | PresenceDecision::Never | PresenceDecision::Hidden => None,
    };
    let as_now = file.grants.iter().any(|grant| {
        &grant.scope == scope && Some(grant.mode) == mode && grant.profile_did == profile_did
    });
    if as_now {
        return Ok(());
    }
    // The new permission first: when nobody can sign it, the earlier answer stays whole.
    let token = mode.map(|mode| {
        authority.manager.issue(
            principal_id,
            presence_resource(scope, mode),
            Action::Message,
            TokenConstraints::default(),
            None,
        )
    });
    let token = token.transpose()?;
    if let Some(current) = file.grants.iter().find(|grant| &grant.scope == scope) {
        let token_id = TokenId::from_hex(&current.token_id)
            .map_err(|error| anyhow::anyhow!("invalid Community presence token id: {error}"))?;
        authority
            .manager
            .revoke(token_id, "community presence changed")
            .await?;
        authority.forget(&current.token_id);
    }
    file.grants.retain(|grant| &grant.scope != scope);
    file.requests.retain(|request| &request.scope != scope);
    match mode.zip(token) {
        Some((mode, token)) => {
            file.grants.push(PresenceGrant {
                scope: scope.clone(),
                mode,
                token: token
                    .to_base64()
                    .map_err(|error| anyhow::anyhow!("could not encode presence token: {error}"))?,
                token_id: token.id().to_string(),
                profile_did: profile_did.to_string(),
                issued_at: now,
            });
        }
        None => file.requests.push(PresenceRequest {
            scope: scope.clone(),
            status: match decision {
                PresenceDecision::Later => PresenceStatus::Deferred,
                PresenceDecision::Never => PresenceStatus::Refused,
                _ => PresenceStatus::Hidden,
            },
            at: now,
        }),
    }
    save_file(data_dir, principal_id, &file)
}

/// Store an isolated fixture's actual signed Profile through the protected
/// principal-root path used by the production reader.
#[cfg(unix)]
#[cfg(test)]
pub(crate) fn store_test_profile(
    data_dir: &std::path::Path,
    principal_id: &str,
    key: &elastos_runtime::signature::SigningKey,
    profile: &crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
) {
    let root = crate::auth::principal_localhost_root(principal_id);
    let path =
        crate::collaboration_profile_authority::profile_authority_path(data_dir, &root).unwrap();
    crate::auth::create_owner_only_dir_all(data_dir, path.parent().unwrap()).unwrap();
    let bundle = serde_json::json!({
        "schema": crate::collaboration_profile_authority::COLLABORATION_PROFILE_AUTHORITY_BUNDLE_SCHEMA_V1,
        "profile_signing_seed_hex": hex::encode(key.to_bytes()),
        "previous_profiles": [],
        "signed_profile": profile.signed_envelope(),
    });
    crate::auth::write_protected_principal_root_object(
        data_dir,
        principal_id,
        &root,
        &crate::collaboration_profile_authority::profile_authority_object_uri(&root),
        &path,
        &serde_json::to_vec(&bundle).unwrap(),
    )
    .unwrap();
}

#[cfg(test)]
pub(crate) fn test_authority() -> Arc<PresenceAuthority> {
    Arc::new(PresenceAuthority::new(Arc::new(CapabilityManager::new(
        Arc::new(elastos_runtime::capability::CapabilityStore::new()),
        Arc::new(elastos_runtime::primitives::audit::AuditLog::new()),
        Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
    ))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_runtime::primitives::audit::AuditEvent;

    /// A5-S3c-0b: the presence grant file names the stored Agent root.
    #[cfg(unix)]
    #[test]
    fn a_stored_agents_presence_grant_file_is_under_its_usersai_root() {
        use crate::auth::r4_fixture::{AGENT_ID, AGENT_ROOT};
        let data_dir = r6_grant_home(crate::auth::PrincipalKind::Agent, false);
        let file = load_file(data_dir.path(), AGENT_ID).unwrap();
        assert_eq!(file.localhost_root, AGENT_ROOT);
        assert_eq!(
            object_uri(data_dir.path(), AGENT_ID).unwrap(),
            format!("{AGENT_ROOT}/{PRESENCE_GRANT_OBJECT}")
        );
    }

    #[cfg(unix)]
    fn r6_grant_home(kind: crate::auth::PrincipalKind, existing: bool) -> tempfile::TempDir {
        use crate::auth::r4_fixture::{store, AGENT_ROOT, HUMAN_ROOT};
        let dir = tempfile::tempdir().unwrap();
        store(dir.path(), kind);
        let root = if kind == crate::auth::PrincipalKind::Agent {
            AGENT_ROOT
        } else {
            HUMAN_ROOT
        };
        let id = crate::auth::r4_fixture::principal_id(kind);
        crate::auth::store_test_principal_root_protection_for(dir.path(), id, root);
        if existing {
            let path = elastos_common::localhost::rooted_localhost_fs_path(
                dir.path(),
                &format!("{root}/{PRESENCE_GRANT_OBJECT}"),
            )
            .unwrap();
            crate::auth::create_owner_only_dir_all(dir.path(), path.parent().unwrap()).unwrap();
            let file = PresenceGrantFile {
                schema: PRESENCE_GRANT_SCHEMA.into(),
                principal_id: id.into(),
                localhost_root: root.into(),
                grants: vec![],
                requests: vec![PresenceRequest {
                    scope: scope(),
                    status: PresenceStatus::Requested,
                    at: 7,
                }],
            };
            let uri = format!("{root}/{PRESENCE_GRANT_OBJECT}");
            crate::auth::write_principal_root_object(
                dir.path(),
                id,
                root,
                &uri,
                &path,
                &serde_json::to_vec(&file).unwrap(),
            )
            .unwrap();
        }
        dir
    }

    #[cfg(unix)]
    #[test]
    fn r6_grant_object_uri_uses_stored_kind() {
        use crate::auth::r4_fixture::{AGENT_ROOT, HUMAN_ROOT, ID};
        for (kind, root) in [
            (crate::auth::PrincipalKind::Agent, AGENT_ROOT),
            (crate::auth::PrincipalKind::Human, HUMAN_ROOT),
        ] {
            let dir = r6_grant_home(kind, false);
            assert_eq!(
                object_uri(dir.path(), crate::auth::r4_fixture::principal_id(kind)).unwrap(),
                format!("{root}/{PRESENCE_GRANT_OBJECT}")
            );
        }
        let missing = r6_grant_home(crate::auth::PrincipalKind::Human, false);
        crate::auth::r4_fixture::remove(missing.path(), ID);
        assert!(object_uri(missing.path(), ID)
            .unwrap_err()
            .to_string()
            .contains("has no stored record"));
    }
    #[cfg(unix)]
    #[test]
    fn r6_grant_empty_file_uses_stored_kind() {
        use crate::auth::r4_fixture::{AGENT_ROOT, HUMAN_ROOT, ID};
        for (kind, root) in [
            (crate::auth::PrincipalKind::Agent, AGENT_ROOT),
            (crate::auth::PrincipalKind::Human, HUMAN_ROOT),
        ] {
            let dir = r6_grant_home(kind, false);
            let file = empty_file(dir.path(), crate::auth::r4_fixture::principal_id(kind)).unwrap();
            assert_eq!(file.localhost_root, root);
            assert!(file.grants.is_empty() && file.requests.is_empty());
        }
        let missing = r6_grant_home(crate::auth::PrincipalKind::Human, false);
        crate::auth::r4_fixture::remove(missing.path(), ID);
        assert!(empty_file(missing.path(), ID)
            .unwrap_err()
            .to_string()
            .contains("has no stored record"));
    }
    #[cfg(unix)]
    #[test]
    fn r6_grant_load_file_uses_stored_kind() {
        use crate::auth::r4_fixture::{AGENT_ROOT, HUMAN_ROOT, ID};
        for (kind, root) in [
            (crate::auth::PrincipalKind::Agent, AGENT_ROOT),
            (crate::auth::PrincipalKind::Human, HUMAN_ROOT),
        ] {
            let dir = r6_grant_home(kind, true);
            let file = load_file(dir.path(), crate::auth::r4_fixture::principal_id(kind)).unwrap();
            assert_eq!(file.localhost_root, root);
            assert!(matches!(file.requests[0].status, PresenceStatus::Requested));
        }
        let missing = r6_grant_home(crate::auth::PrincipalKind::Human, true);
        crate::auth::r4_fixture::remove(missing.path(), ID);
        assert!(load_file(missing.path(), ID)
            .unwrap_err()
            .to_string()
            .contains("has no stored record"));
    }
    #[cfg(unix)]
    #[test]
    fn r6_grant_save_file_uses_stored_kind() {
        use crate::auth::r4_fixture::{AGENT_ROOT, HUMAN_ROOT, ID};
        for (kind, root) in [
            (crate::auth::PrincipalKind::Agent, AGENT_ROOT),
            (crate::auth::PrincipalKind::Human, HUMAN_ROOT),
        ] {
            let dir = r6_grant_home(kind, false);
            let mut file =
                empty_file(dir.path(), crate::auth::r4_fixture::principal_id(kind)).unwrap();
            file.requests.push(PresenceRequest {
                scope: scope(),
                status: PresenceStatus::Requested,
                at: 7,
            });
            save_file(
                dir.path(),
                crate::auth::r4_fixture::principal_id(kind),
                &file,
            )
            .unwrap();
            assert_eq!(
                load_file(dir.path(), crate::auth::r4_fixture::principal_id(kind))
                    .unwrap()
                    .localhost_root,
                root
            );
            assert!(
                object_path(dir.path(), crate::auth::r4_fixture::principal_id(kind))
                    .unwrap()
                    .starts_with(dir.path().join(root.strip_prefix("localhost://").unwrap()))
            );
        }
        let missing = r6_grant_home(crate::auth::PrincipalKind::Human, false);
        let file = empty_file(missing.path(), ID).unwrap();
        crate::auth::r4_fixture::remove(missing.path(), ID);
        assert!(save_file(missing.path(), ID, &file)
            .unwrap_err()
            .to_string()
            .contains("has no stored record"));
    }

    #[cfg(unix)]
    const ME: &str = "did:key:zMe";

    #[cfg(unix)]
    fn home() -> (tempfile::TempDir, String) {
        let temp = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let principal = "person:local:presence-grant-test".to_string();
        for person in [principal.as_str(), SECOND, OTHER] {
            crate::auth::store_test_human_principal(temp.path(), person);
            crate::auth::store_test_principal_root_protection(temp.path(), person);
        }
        (temp, principal)
    }

    #[cfg(unix)]
    const SECOND: &str = "person:local:presence-grant-second";
    #[cfg(unix)]
    const OTHER: &str = "person:local:someone-else";

    #[cfg(unix)]
    fn files(root: &std::path::Path) -> std::collections::BTreeSet<std::path::PathBuf> {
        let mut written = std::collections::BTreeSet::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    written.insert(path);
                }
            }
        }
        written
    }

    #[cfg(unix)]
    fn scope() -> PresenceScope {
        PresenceScope {
            network_id: "elastos.community".to_string(),
            conversation_id: "community".to_string(),
        }
    }

    #[cfg(unix)]
    fn successes(authority: &PresenceAuthority) -> usize {
        authority
            .manager()
            .audit_log()
            .recent_events(100_000)
            .into_iter()
            .filter(|event| matches!(event, AuditEvent::CapabilityUse { success: true, .. }))
            .count()
    }

    #[cfg(unix)]
    async fn gate(
        authority: &PresenceAuthority,
        data: &std::path::Path,
        principal: &str,
        profile: &str,
        publisher: PresencePublisher,
        now: u64,
    ) -> Option<PresenceMode> {
        presence_grant(
            authority,
            data,
            principal,
            profile,
            &scope(),
            publisher,
            now,
        )
        .await
        .map(|grant| grant.mode)
    }

    #[cfg(unix)]
    fn held_token(data: &std::path::Path, principal: &str) -> CapabilityToken {
        let file = load_file(data, principal).unwrap();
        CapabilityToken::from_base64(&file.grants[0].token).unwrap()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn requests_and_answers_follow_the_contract() {
        let (temp, principal) = home();
        let data = temp.path();
        let authority = test_authority();
        assert_eq!(state(data, &principal, &scope()).unwrap(), None);

        // Chat asks once; asking again keeps the open request.
        request(data, &principal, &scope(), false, 10)
            .await
            .unwrap();
        request(data, &principal, &scope(), false, 11)
            .await
            .unwrap();
        assert_eq!(
            state(data, &principal, &scope()).unwrap(),
            Some("requested")
        );
        assert_eq!(
            open_request_at(data, &principal, &scope()).unwrap(),
            Some(10)
        );

        // Later: no new card on open, but the person's own line asks again.
        set_presence_grant(
            &authority,
            data,
            &principal,
            ME,
            &scope(),
            PresenceDecision::Later,
            12,
        )
        .await
        .unwrap();
        request(data, &principal, &scope(), false, 13)
            .await
            .unwrap();
        assert_eq!(state(data, &principal, &scope()).unwrap(), Some("deferred"));
        request(data, &principal, &scope(), true, 14).await.unwrap();
        assert_eq!(
            open_request_at(data, &principal, &scope()).unwrap(),
            Some(14)
        );

        // Never: no card, no line; only System changes it.
        set_presence_grant(
            &authority,
            data,
            &principal,
            ME,
            &scope(),
            PresenceDecision::Never,
            15,
        )
        .await
        .unwrap();
        for asked_by_person in [false, true] {
            request(data, &principal, &scope(), asked_by_person, 16)
                .await
                .unwrap();
            assert_eq!(state(data, &principal, &scope()).unwrap(), Some("refused"));
        }

        // Granting mints a token whose subject is the principal and whose
        // resource carries the mode.
        set_presence_grant(
            &authority,
            data,
            &principal,
            ME,
            &scope(),
            PresenceDecision::Always,
            17,
        )
        .await
        .unwrap();
        assert_eq!(state(data, &principal, &scope()).unwrap(), Some("always"));
        let token = held_token(data, &principal);
        assert_eq!(token.capsule(), principal);
        assert_eq!(token.action(), Action::Message);
        assert_eq!(
            token.resource().to_string(),
            "elastos://chat/presence/elastos.community/community/always"
        );
        assert!(token.expiry().is_none());
        request(data, &principal, &scope(), true, 18).await.unwrap();
        assert_eq!(state(data, &principal, &scope()).unwrap(), Some("always"));

        // Hidden revokes the token and is kept as an answer.
        set_presence_grant(
            &authority,
            data,
            &principal,
            ME,
            &scope(),
            PresenceDecision::Hidden,
            19,
        )
        .await
        .unwrap();
        assert_eq!(state(data, &principal, &scope()).unwrap(), Some("hidden"));
        assert!(authority
            .manager()
            .validate(
                &token,
                &principal,
                Action::Message,
                &presence_resource(&scope(), PresenceMode::Always),
                None
            )
            .await
            .is_err());
        request(data, &principal, &scope(), true, 20).await.unwrap();
        assert_eq!(state(data, &principal, &scope()).unwrap(), Some("hidden"));
    }

    /// The program that signs is away while the person changes their answer. The answer
    /// they gave before stays, and still works.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_answer_that_nobody_could_sign_leaves_the_earlier_one() {
        let (temp, principal) = home();
        let (data, scope) = (temp.path(), scope());
        let signer = crate::saved_permission::SignerThatLeaves::here([4; 32]);
        let authority = Arc::new(PresenceAuthority::new(Arc::new(signer.manager())));
        let answer = async |decision, at| {
            set_presence_grant(&authority, data, &principal, ME, &scope, decision, at).await
        };
        answer(PresenceDecision::Always, 1).await.unwrap();
        signer.leaves(true);
        assert!(answer(PresenceDecision::WhileOpen, 2).await.is_err());
        assert_eq!(state(data, &principal, &scope).unwrap(), Some("always"));
        let resource = presence_resource(&scope, PresenceMode::Always);
        let token = held_token(data, &principal);
        let works = authority
            .manager()
            .validate(&token, &principal, Action::Message, &resource, None)
            .await;
        assert!(works.is_ok(), "{works:?}");
        // To take an answer back needs no signature.
        answer(PresenceDecision::Hidden, 3).await.unwrap();
        assert_eq!(state(data, &principal, &scope).unwrap(), Some("hidden"));
    }

    /// "Always" in one window has read the file and not saved yet when "Hidden"
    /// is pressed in another. Hidden was the later answer, so it stays.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_answer_on_its_way_does_not_undo_a_later_hidden() {
        use std::future::Future;
        let (temp, principal) = home();
        let (data, scope, authority) = (temp.path(), scope(), test_authority());
        let runtime = PresencePublisher::Runtime;
        let always = PresenceDecision::Always;
        set_presence_grant(&authority, data, &principal, ME, &scope, always, 1)
            .await
            .unwrap();
        let earlier = ANSWERS.lock().await;
        let on_its_way = load_file(data, &principal).unwrap();
        let hidden = PresenceDecision::Hidden;
        let mut later = Box::pin(set_presence_grant(
            &authority, data, &principal, ME, &scope, hidden, 2,
        ));
        let done = std::future::poll_fn(|task| {
            std::task::Poll::Ready(later.as_mut().poll(task).is_ready())
        });
        let done = done.await;
        save_file(data, &principal, &on_its_way).unwrap();
        drop(earlier);
        if !done {
            later.await.unwrap();
        }
        assert_eq!(state(data, &principal, &scope).unwrap(), Some("hidden"));
        let shown = gate(&authority, data, &principal, ME, runtime, 3).await;
        assert_eq!(shown, None);
    }

    /// Chat's question, a token that is renewed and one that has ended save the
    /// same file. An answer that is on its way comes first, and stays.
    #[cfg(unix)]
    #[tokio::test]
    async fn nothing_that_home_saves_by_itself_undoes_an_answer() {
        let always = PresenceDecision::Always;
        for (what, answer) in [
            ("question", "always"),
            ("renewal", "hidden"),
            ("end", "always"),
        ] {
            let (temp, principal) = home();
            let (data, scope) = (temp.path(), scope());
            let authority = PresenceAuthority::new(crate::saved_permission::fixture::manager(data));
            set_presence_grant(&authority, data, &principal, ME, &scope, always, 1)
                .await
                .unwrap();
            let mut answered = load_file(data, &principal).unwrap();
            if answer == "hidden" {
                answered.grants.clear();
                answered.requests.push(PresenceRequest {
                    scope: scope.clone(),
                    status: PresenceStatus::Hidden,
                    at: 2,
                });
            }
            let mut before =
                save_earlier_answer(data, &principal, PresenceMode::Always, "presence_always");
            let ended = before.grants[0].token_id.clone();
            if what == "question" {
                before.grants.clear();
                save_file(data, &principal, &before).unwrap();
            }
            let on_its_way = ANSWERS.lock().await;
            let mut other = Box::pin(async {
                match what {
                    "question" => request(data, &principal, &scope, false, 3).await.unwrap(),
                    "renewal" => {
                        let runtime = PresencePublisher::Runtime;
                        gate(&authority, data, &principal, ME, runtime, 3).await;
                    }
                    _ => drop_grant(data, &principal, &ended).await,
                }
            });
            let soon = std::time::Duration::from_millis(500);
            let waits = tokio::time::timeout(soon, &mut other).await.is_err();
            assert!(waits, "{what} saved while an answer was on its way");
            save_file(data, &principal, &answered).unwrap();
            drop(on_its_way);
            other.await;
            assert_eq!(
                state(data, &principal, &scope).unwrap(),
                Some(answer),
                "{what}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn mode_is_in_the_resource_and_each_publisher_asks_for_its_own() {
        let (temp, principal) = home();
        let data = temp.path();
        let authority = test_authority();
        let runtime = PresencePublisher::Runtime;
        let chat = PresencePublisher::CommunityOpen;

        set_presence_grant(
            &authority,
            data,
            &principal,
            ME,
            &scope(),
            PresenceDecision::WhileOpen,
            1,
        )
        .await
        .unwrap();
        assert_eq!(
            gate(&authority, data, &principal, ME, runtime, 2).await,
            None
        );
        assert_eq!(
            gate(&authority, data, &principal, ME, chat, 2).await,
            Some(PresenceMode::WhileOpen)
        );
        // The /while-open token cannot drive the timer even if presented.
        let open = held_token(data, &principal);
        assert!(matches!(
            authority
                .manager()
                .validate(
                    &open,
                    &principal,
                    Action::Message,
                    &presence_resource(&scope(), PresenceMode::Always),
                    None
                )
                .await,
            Err(elastos_runtime::capability::manager::ValidationError::WrongResource { .. })
        ));

        // A mode change revokes the old token and mints a new one.
        set_presence_grant(
            &authority,
            data,
            &principal,
            ME,
            &scope(),
            PresenceDecision::Always,
            3,
        )
        .await
        .unwrap();
        assert_eq!(
            gate(&authority, data, &principal, ME, runtime, 4).await,
            Some(PresenceMode::Always)
        );
        assert_eq!(gate(&authority, data, &principal, ME, chat, 4).await, None);
        assert!(authority
            .manager()
            .validate(
                &open,
                &principal,
                Action::Message,
                &presence_resource(&scope(), PresenceMode::WhileOpen),
                None
            )
            .await
            .is_err());

        // Another person's token is refused for this person.
        let file = load_file(data, &principal).unwrap();
        let other = OTHER;
        let mut forged = empty_file(data, other).unwrap();
        forged.grants = file.grants.clone();
        save_file(data, other, &forged).unwrap();
        assert_eq!(gate(&authority, data, other, ME, runtime, 5).await, None);
        assert!(load_file(data, other).unwrap().grants.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn undecided_and_refused_are_silent() {
        let (temp, principal) = home();
        let data = temp.path();
        let authority = test_authority();
        for publisher in [PresencePublisher::Runtime, PresencePublisher::CommunityOpen] {
            assert_eq!(
                gate(&authority, data, &principal, ME, publisher, 1).await,
                None
            );
        }
        for decision in [
            PresenceDecision::Later,
            PresenceDecision::Never,
            PresenceDecision::Hidden,
        ] {
            request(data, &principal, &scope(), true, 1).await.unwrap();
            set_presence_grant(&authority, data, &principal, ME, &scope(), decision, 2)
                .await
                .unwrap();
            for publisher in [PresencePublisher::Runtime, PresencePublisher::CommunityOpen] {
                assert_eq!(
                    gate(&authority, data, &principal, ME, publisher, 3).await,
                    None
                );
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn revoke_and_epoch_are_effective_on_the_next_tick() {
        let (temp, principal) = home();
        let data = temp.path();
        let authority = test_authority();
        let runtime = PresencePublisher::Runtime;
        set_presence_grant(
            &authority,
            data,
            &principal,
            ME,
            &scope(),
            PresenceDecision::Always,
            1,
        )
        .await
        .unwrap();
        assert!(gate(&authority, data, &principal, ME, runtime, 15)
            .await
            .is_some());

        // Revoked directly in the store: the record is untouched, the next
        // tick validates against the live store and stops.
        authority
            .manager()
            .revoke(*held_token(data, &principal).id(), "test")
            .await
            .unwrap();
        assert_eq!(
            gate(&authority, data, &principal, ME, runtime, 30).await,
            None
        );
        // The dead grant is removed so Chat asks again.
        assert_eq!(state(data, &principal, &scope()).unwrap(), None);

        // An epoch bump silences every grant at once.
        let second = SECOND;
        for person in [principal.as_str(), second] {
            set_presence_grant(
                &authority,
                data,
                person,
                ME,
                &scope(),
                PresenceDecision::Always,
                40,
            )
            .await
            .unwrap();
            assert!(gate(&authority, data, person, ME, runtime, 45)
                .await
                .is_some());
        }
        authority.manager().revoke_all("test epoch").unwrap();
        for person in [principal.as_str(), second] {
            assert_eq!(gate(&authority, data, person, ME, runtime, 60).await, None);
            assert_eq!(state(data, person, &scope()).unwrap(), None);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_profile_change_revokes_the_grant() {
        let (temp, principal) = home();
        let data = temp.path();
        let authority = test_authority();
        set_presence_grant(
            &authority,
            data,
            &principal,
            ME,
            &scope(),
            PresenceDecision::Always,
            1,
        )
        .await
        .unwrap();
        let token = held_token(data, &principal);
        assert_eq!(
            gate(
                &authority,
                data,
                &principal,
                "did:key:zNewProfile",
                PresencePublisher::Runtime,
                2
            )
            .await,
            None
        );
        assert_eq!(state(data, &principal, &scope()).unwrap(), None);
        // Revoked in the store, not only forgotten: the old Profile cannot
        // bring it back.
        assert!(authority
            .manager()
            .validate(
                &token,
                &principal,
                Action::Message,
                &presence_resource(&scope(), PresenceMode::Always),
                None
            )
            .await
            .is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn audit_volume_is_bounded_over_an_hour_of_ticks() {
        let (temp, principal) = home();
        let data = temp.path();
        let authority = test_authority();
        set_presence_grant(
            &authority,
            data,
            &principal,
            ME,
            &scope(),
            PresenceDecision::Always,
            0,
        )
        .await
        .unwrap();
        let before = successes(&authority);
        // One hour of 15-second ticks, then the first tick of the next hour.
        for tick in 0..=240u64 {
            assert!(gate(
                &authority,
                data,
                &principal,
                ME,
                PresencePublisher::Runtime,
                tick * 15
            )
            .await
            .is_some());
        }
        assert_eq!(successes(&authority) - before, 2);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_grant_is_one_owner_only_file_that_holds_the_token() {
        // Undo to alpha.22 reads only the files it knows; the grant writes
        // nothing else, so their shapes stay exactly as alpha.22 wrote them.
        let (temp, principal) = home();
        let data = temp.path();
        let authority = test_authority();
        let before = files(data);
        let snapshot = |paths: &std::collections::BTreeSet<std::path::PathBuf>| {
            paths
                .iter()
                .map(|path| (path.clone(), std::fs::read(path).unwrap()))
                .collect::<Vec<_>>()
        };
        let before_bytes = snapshot(&before);
        request(data, &principal, &scope(), false, 1).await.unwrap();
        set_presence_grant(
            &authority,
            data,
            &principal,
            ME,
            &scope(),
            PresenceDecision::Always,
            2,
        )
        .await
        .unwrap();
        let path = object_path(data, &principal).unwrap();
        let after = files(data);
        assert_eq!(
            after.difference(&before).cloned().collect::<Vec<_>>(),
            vec![path.clone()]
        );
        assert_eq!(snapshot(&before), before_bytes);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        let write = |value: serde_json::Value| {
            crate::auth::write_principal_root_object(
                data,
                &principal,
                &crate::auth::principal_localhost_root(&principal),
                &object_uri(data, &principal).unwrap(),
                &path,
                &serde_json::to_vec(&value).unwrap(),
            )
            .unwrap();
        };
        let root = crate::auth::principal_localhost_root(&principal);
        write(serde_json::json!({
            "schema": PRESENCE_GRANT_SCHEMA, "principal_id": principal,
            "localhost_root": root, "grants": [], "requests": [], "extra": 1,
        }));
        assert!(state(data, &principal, &scope()).is_err());
        write(serde_json::json!({
            "schema": PRESENCE_GRANT_SCHEMA, "principal_id": "someone-else",
            "localhost_root": root, "grants": [], "requests": [],
        }));
        assert!(state(data, &principal, &scope()).is_err());
        assert_eq!(
            gate(
                &authority,
                data,
                &principal,
                ME,
                PresencePublisher::Runtime,
                3
            )
            .await,
            None
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn revoked_ids_persist_in_the_store_files_alpha22_reads() {
        // Undo: the capability store gains only revoked ids; the same loader
        // reads it back, with the grant and with a refusal on file.
        let (temp, principal) = home();
        let data = temp.path();
        let store_dir = temp.path().join("capability-store");
        let store = Arc::new(
            elastos_runtime::capability::CapabilityStore::with_persistence(&store_dir)
                .await
                .unwrap(),
        );
        let authority = PresenceAuthority::new(Arc::new(CapabilityManager::new(
            store,
            Arc::new(elastos_runtime::primitives::audit::AuditLog::new()),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        )));
        set_presence_grant(
            &authority,
            data,
            &principal,
            ME,
            &scope(),
            PresenceDecision::Always,
            1,
        )
        .await
        .unwrap();
        let token = held_token(data, &principal);
        set_presence_grant(
            &authority,
            data,
            &principal,
            ME,
            &scope(),
            PresenceDecision::Never,
            2,
        )
        .await
        .unwrap();
        let reloaded = elastos_runtime::capability::CapabilityStore::with_persistence(&store_dir)
            .await
            .unwrap();
        assert!(reloaded.is_token_revoked(token.id()).await);
        assert_eq!(reloaded.current_epoch(), 0);
    }

    /// The answer a person gave before the update, as 2.0.2 saved it.
    #[cfg(unix)]
    fn save_earlier_answer(
        data: &std::path::Path,
        principal: &str,
        mode: PresenceMode,
        name: &str,
    ) -> PresenceGrantFile {
        use crate::saved_permission::fixture;
        let mut file = empty_file(data, principal).unwrap();
        file.grants.push(PresenceGrant {
            scope: scope(),
            mode,
            token: fixture::saved(name),
            token_id: fixture::token(name).id().to_string(),
            profile_did: ME.to_string(),
            issued_at: 1_700_000_000,
        });
        save_file(data, principal, &file).unwrap();
        file
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_answer_given_before_the_update_goes_on() {
        for (mode, publisher, name, shown) in [
            (
                PresenceMode::Always,
                PresencePublisher::Runtime,
                "presence_always",
                "always",
            ),
            (
                PresenceMode::WhileOpen,
                PresencePublisher::CommunityOpen,
                "presence_while_open",
                "while_open",
            ),
        ] {
            let (temp, principal) = home();
            let data = temp.path();
            let authority = PresenceAuthority::new(crate::saved_permission::fixture::manager(data));
            let before = save_earlier_answer(data, &principal, mode, name);
            // Work that was prepared before the update comes first. It is not
            // sent, and the answer stays.
            let prepared = GrantedPresence::from_grant(&before.grants[0]).bind_request_id("old");
            let operation = crate::esp_binding::esp_request_binding(
                &prepared,
                &principal,
                "chat",
                None,
                "message",
                [],
                &serde_json::json!({}),
            );
            assert!(
                !own_presence_operation_authorized(
                    &authority,
                    data,
                    &operation,
                    ME,
                    &scope(),
                    2,
                    true
                )
                .await
            );
            assert_eq!(state(data, &principal, &scope()).unwrap(), Some(shown));
            assert_eq!(
                gate(&authority, data, &principal, ME, publisher, 3).await,
                Some(mode)
            );
            assert_eq!(state(data, &principal, &scope()).unwrap(), Some(shown));

            let after = load_file(data, &principal).unwrap();
            let token = held_token(data, &principal);
            assert_eq!(token.version(), CapabilityToken::CURRENT_VERSION);
            assert_eq!(token.id().to_string(), after.grants[0].token_id);
            let mut same = after.clone();
            same.grants[0].token = before.grants[0].token.clone();
            same.grants[0].token_id = before.grants[0].token_id.clone();
            assert_eq!(same, before, "only the token changes");
            assert!(gate(&authority, data, &principal, ME, publisher, 4)
                .await
                .is_some());
            assert_eq!(load_file(data, &principal).unwrap(), after, "saved once");
        }
    }

    /// "Always" was chosen while the clock was an hour ahead, and the clock is right again.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_answer_from_ahead_of_the_clock_goes_on() {
        use crate::saved_permission::fixture;
        let (temp, principal) = home();
        let data = temp.path();
        let authority = PresenceAuthority::new(fixture::manager(data));
        let mut before =
            save_earlier_answer(data, &principal, PresenceMode::Always, "presence_always");
        let ahead = fixture::from_an_hour_ahead("presence_always");
        before.grants[0].token = ahead.to_base64().unwrap();
        save_file(data, &principal, &before).unwrap();
        // Work that was prepared under that token is not sent, and the answer stays.
        let operation = crate::esp_binding::esp_request_binding(
            &GrantedPresence::from_grant(&before.grants[0]).bind_request_id("old"),
            &principal,
            "chat",
            None,
            "message",
            [],
            &serde_json::json!({}),
        );
        assert!(
            !own_presence_operation_authorized(&authority, data, &operation, ME, &scope(), 2, true)
                .await
        );
        assert_eq!(state(data, &principal, &scope()).unwrap(), Some("always"));
        let runtime = PresencePublisher::Runtime;
        for now in [3, 4] {
            assert_eq!(
                gate(&authority, data, &principal, ME, runtime, now).await,
                Some(PresenceMode::Always)
            );
            assert_eq!(state(data, &principal, &scope()).unwrap(), Some("always"));
        }
        assert!(!held_token(data, &principal).issued_at().is_future());
        assert!(
            !authority.manager().can_still_validate(&ahead).await,
            "the replaced token has ended"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_earlier_answer_waits_while_an_update_can_go_back() {
        let (temp, principal) = home();
        let data = temp.path();
        let authority = PresenceAuthority::new(crate::saved_permission::fixture::manager(data));
        let before = save_earlier_answer(data, &principal, PresenceMode::Always, "presence_always");
        let update = crate::saved_permission::fixture::update_in_progress(data);
        let runtime = PresencePublisher::Runtime;
        assert_eq!(
            gate(&authority, data, &principal, ME, runtime, 2).await,
            None
        );
        assert_eq!(load_file(data, &principal).unwrap(), before);
        drop(update);
        assert!(gate(&authority, data, &principal, ME, runtime, 3)
            .await
            .is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_earlier_answer_that_fails_a_check_is_not_renewed() {
        use crate::saved_permission::fixture;
        for case in ["revoked", "epoch", "mode", "person", "profile"] {
            let (temp, principal) = home();
            let data = temp.path();
            let authority = PresenceAuthority::new(fixture::manager(data));
            let person = if case == "person" { SECOND } else { &principal };
            let name = match case {
                "mode" => "presence_while_open",
                _ => "presence_always",
            };
            save_earlier_answer(data, person, PresenceMode::Always, name);
            match case {
                "revoked" => authority
                    .manager()
                    .revoke(*fixture::token(name).id(), "test")
                    .await
                    .unwrap(),
                "epoch" => drop(authority.manager().revoke_all("test").unwrap()),
                _ => {}
            }
            let profile = if case == "profile" { "other" } else { ME };
            let runtime = PresencePublisher::Runtime;
            assert_eq!(
                gate(&authority, data, person, profile, runtime, 2).await,
                None,
                "{case}"
            );
            assert!(load_file(data, person).unwrap().grants.is_empty(), "{case}");
        }
    }
}
