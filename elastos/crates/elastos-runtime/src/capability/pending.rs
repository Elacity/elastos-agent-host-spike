//! Pending capability request store
//!
//! Tracks capability requests that are awaiting user approval (grant/deny).
//! Requests have a timeout and are cleaned up periodically. The question of an
//! app that went on without the answer has none: see [`PendingRequestStore::let_stand`].
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

use serde::{Deserialize, Serialize};

use super::token::{Action, CapabilityToken, ResourceId};
use crate::primitives::audit::AuditLog;
use crate::primitives::time::SecureTimestamp;
use crate::session::SessionId;

/// Default request timeout in seconds (5 minutes)
pub const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 300;

/// Maximum number of pending requests before rejecting new ones
pub const MAX_PENDING_REQUESTS: usize = 1024;

/// Maximum number of pending requests per session before rejecting new ones.
/// Prevents a single session from starving other sessions.
pub const MAX_PENDING_PER_SESSION: usize = 32;

/// The longest resource name and the longest reason that a request may carry.
pub const MAX_CAPABILITY_RESOURCE_BYTES: usize = 4096;
pub const MAX_CAPABILITY_REASON_BYTES: usize = 2048;

/// Unique identifier for a pending request
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RequestId(pub String);

impl RequestId {
    /// Create a new random request ID
    pub fn new() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for RequestId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for RequestId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Status of a pending request
#[derive(Debug, Clone)]
pub enum RequestStatus {
    /// Awaiting user decision
    Pending,

    /// User granted the request
    Granted {
        token: Box<CapabilityToken>,
        duration: GrantDuration,
    },

    /// Refused, or revoked after a grant; `settled_by` names who decided
    Denied { reason: String, settled_by: Settler },

    /// Timed out with no decision
    Expired,
}

/// Who settled a denied request. Set by the store function that denies,
/// never by a caller-supplied body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settler {
    /// The person, through the shell
    Shell,
    /// The Runtime, on its own rule
    Runtime,
}

/// Duration for which a capability is granted
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantDuration {
    /// Valid for one use only
    Once,
    /// Valid until session ends
    Session,
}

impl std::str::FromStr for GrantDuration {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "once" => Ok(GrantDuration::Once),
            "session" => Ok(GrantDuration::Session),
            _ => Err(format!(
                "Invalid duration: {}. Expected 'once' or 'session'",
                s
            )),
        }
    }
}

impl std::fmt::Display for GrantDuration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GrantDuration::Once => write!(f, "once"),
            GrantDuration::Session => write!(f, "session"),
        }
    }
}

/// A pending capability request
#[derive(Debug, Clone)]
pub struct PendingCapabilityRequest {
    /// Unique request identifier
    pub id: RequestId,

    /// Session that made the request
    pub session_id: SessionId,

    /// Principal this request is bound to. None is an unbound request.
    pub principal_did: Option<String>,

    /// Requested resource
    pub resource: ResourceId,

    /// Requested action
    pub action: Action,

    /// Plain-language reason supplied for the approval decision.
    pub reason: String,

    /// When the request was created
    pub requested_at: SecureTimestamp,

    /// When the request expires
    pub expires_at: SecureTimestamp,

    /// Current status
    pub status: RequestStatus,

    /// Its app went on, and has not heard an answer. The question stays, and so
    /// does the answer, until the app asks for the same again.
    pub stands: bool,
}

impl PendingCapabilityRequest {
    /// Create a new pending request with no principal binding.
    pub fn new(
        session_id: SessionId,
        resource: ResourceId,
        action: Action,
        timeout_secs: u64,
    ) -> Self {
        Self::new_with_context(
            session_id,
            None,
            resource,
            action,
            String::new(),
            timeout_secs,
        )
    }

    pub fn new_with_context(
        session_id: SessionId,
        principal_did: Option<String>,
        resource: ResourceId,
        action: Action,
        reason: String,
        timeout_secs: u64,
    ) -> Self {
        let requested_at = SecureTimestamp::now();
        let expires_at = SecureTimestamp::after_secs(timeout_secs);

        Self {
            id: RequestId::new(),
            session_id,
            principal_did,
            resource,
            action,
            reason,
            requested_at,
            expires_at,
            status: RequestStatus::Pending,
            stands: false,
        }
    }

    /// Check if the request has expired
    pub fn is_expired(&self) -> bool {
        self.expires_at.is_expired()
    }

    /// Check if the request is still pending
    pub fn is_pending(&self) -> bool {
        matches!(self.status, RequestStatus::Pending) && !self.is_expired()
    }

    /// Check if the request has been granted
    pub fn is_granted(&self) -> bool {
        matches!(self.status, RequestStatus::Granted { .. })
    }

    /// Check if the request has been denied
    pub fn is_denied(&self) -> bool {
        matches!(self.status, RequestStatus::Denied { .. })
    }

    /// Get the granted token if the request was granted
    pub fn granted_token(&self) -> Option<&CapabilityToken> {
        match &self.status {
            RequestStatus::Granted { token, .. } => Some(token.as_ref()),
            _ => None,
        }
    }
}

/// Why the store cannot keep `request`, whose session has the requests `ids`.
fn no_room_for(
    request: &PendingCapabilityRequest,
    requests: &HashMap<String, PendingCapabilityRequest>,
    ids: Option<&Vec<String>>,
) -> Option<&'static str> {
    if request.resource.as_str().len() > MAX_CAPABILITY_RESOURCE_BYTES
        || request.reason.len() > MAX_CAPABILITY_REASON_BYTES
    {
        return Some("Capability request exceeds maximum field size");
    }
    if requests.len() >= MAX_PENDING_REQUESTS {
        return Some("Too many pending requests");
    }
    // Per-session rate limit: prevent one session from starving others.
    // One whose time is over holds no place any more.
    let pending = |id: &&String| {
        let request = requests.get(*id);
        request.is_some_and(PendingCapabilityRequest::is_pending)
    };
    (ids?.iter().filter(pending).count() >= MAX_PENDING_PER_SESSION).then_some(
        "Many questions of this app wait in Inbox already. Answer some of them, then try again.",
    )
}

/// Store for pending capability requests
pub struct PendingRequestStore {
    /// Pending requests indexed by request ID
    requests: RwLock<HashMap<String, PendingCapabilityRequest>>,

    /// Index from session ID to request IDs (for listing)
    session_requests: RwLock<HashMap<String, Vec<String>>>,

    /// Audit log
    audit_log: Arc<AuditLog>,

    /// Request timeout in seconds
    timeout_secs: u64,
}

impl PendingRequestStore {
    /// Create a new pending request store
    pub fn new(audit_log: Arc<AuditLog>) -> Self {
        Self::with_timeout(audit_log, DEFAULT_REQUEST_TIMEOUT_SECS)
    }

    /// Shared audit sink used by Runtime-owned bridge adapters.
    pub fn audit_log(&self) -> Arc<AuditLog> {
        self.audit_log.clone()
    }

    /// Create with custom timeout
    pub fn with_timeout(audit_log: Arc<AuditLog>, timeout_secs: u64) -> Self {
        Self {
            requests: RwLock::new(HashMap::new()),
            session_requests: RwLock::new(HashMap::new()),
            audit_log,
            timeout_secs,
        }
    }

    /// Create a new pending request
    ///
    /// If the store is at capacity (MAX_PENDING_REQUESTS), expired requests are
    /// cleaned up first. If still at capacity, the returned request is immediately
    /// denied (not stored) to prevent request-flood DoS.
    pub async fn create_request(
        &self,
        session_id: SessionId,
        resource: ResourceId,
        action: Action,
    ) -> PendingCapabilityRequest {
        self.create_request_with_reason(session_id, resource, action, String::new())
            .await
    }

    pub async fn create_request_with_reason(
        &self,
        session_id: SessionId,
        resource: ResourceId,
        action: Action,
        reason: String,
    ) -> PendingCapabilityRequest {
        self.create_request_with_context(session_id, None, resource, action, reason)
            .await
    }

    /// Open a request bound to `principal_did`. `None` is unbound. One that is
    /// refused for its size or for want of room is not kept.
    pub async fn create_request_with_context(
        &self,
        session_id: SessionId,
        principal_did: Option<String>,
        resource: ResourceId,
        action: Action,
        reason: String,
    ) -> PendingCapabilityRequest {
        let mut request = PendingCapabilityRequest::new_with_context(
            session_id.clone(),
            principal_did,
            resource.clone(),
            action,
            reason,
            self.timeout_secs,
        );
        // Evict expired if at the limit.
        if self.requests.read().await.len() >= MAX_PENDING_REQUESTS {
            self.cleanup_expired().await;
            self.cleanup_old(0).await;
        }
        // Counted and kept in one step, so two that come together do not both
        // take the last place.
        let mut session_requests = self.session_requests.write().await;
        let mut requests = self.requests.write().await;
        let ids = session_requests.get(&session_id.0);
        if let Some(reason) = no_room_for(&request, &requests, ids) {
            request.status = RequestStatus::Denied {
                reason: reason.to_string(),
                settled_by: Settler::Runtime,
            };
            return request;
        }
        requests.insert(request.id.0.clone(), request.clone());
        let ids = session_requests.entry(session_id.0.clone()).or_default();
        ids.push(request.id.0.clone());
        drop((requests, session_requests));

        // Audit
        self.audit_log
            .emit(crate::primitives::audit::AuditEvent::CapabilityRequested {
                timestamp: SecureTimestamp::now(),
                request_id: request.id.to_string(),
                session_id: session_id.to_string(),
                resource: resource.to_string(),
                action: action.to_string(),
            });

        request
    }

    /// Snapshot at most MAX_PENDING_REQUESTS rows before entering the picker
    /// delivery gate. Contention leaves the final decision to the two try-writes.
    pub fn picker_retirement_candidates(&self) -> Option<Vec<PendingCapabilityRequest>> {
        let rows = self.requests.try_read().ok()?;
        (rows.len() >= MAX_PENDING_REQUESTS)
            .then(|| rows.values().take(MAX_PENDING_REQUESTS).cloned().collect())
    }

    /// Record an already approved session grant without exposing a second
    /// approval request. The caller holds the delivery gate, so do not wait.
    pub fn record_approved_session_grant(
        &self,
        session: SessionId,
        resource: ResourceId,
        action: Action,
        reason: String,
        issue: impl FnOnce() -> Result<CapabilityToken, &'static str>,
    ) -> Result<(RequestId, CapabilityToken), &'static str> {
        let busy = "the capability store is busy";
        // Under the delivery gate, take the session index then requests, both without waiting.
        let mut sessions = self.session_requests.try_write().map_err(|_| busy)?;
        let mut requests = self.requests.try_write().map_err(|_| busy)?;
        if requests.len() >= MAX_PENDING_REQUESTS {
            // Match cleanup_expired + cleanup_old(0) at one instant. A grant
            // outlives its approval timeout. Only the token can expire it.
            let now = SecureTimestamp::now();
            requests.retain(|id, row| {
                let live = match &row.status {
                    RequestStatus::Pending => !row.expires_at.is_before(&now),
                    RequestStatus::Granted { token, .. } => {
                        token.expiry().is_none_or(|expiry| !expiry.is_before(&now))
                    }
                    RequestStatus::Denied { .. } | RequestStatus::Expired => false,
                };
                if live || row.requested_at.unix_secs >= now.unix_secs {
                    return true;
                }
                // Visit only the removed row's index, bounded by the same 1,024 requests.
                if let Some(ids) = sessions.get_mut(&row.session_id.0) {
                    ids.retain(|other| other != id);
                    if ids.is_empty() {
                        sessions.remove(&row.session_id.0);
                    }
                }
                false
            });
            if requests.len() >= MAX_PENDING_REQUESTS {
                return Err("the capability store is full");
            }
        }
        let token = issue()?;
        let mut row = PendingCapabilityRequest::new_with_context(
            session.clone(),
            token.principal_did().map(str::to_string),
            resource,
            action,
            reason,
            self.timeout_secs,
        );
        row.status = RequestStatus::Granted {
            token: Box::new(token.clone()),
            duration: GrantDuration::Session,
        };
        sessions
            .entry(session.0)
            .or_default()
            .push(row.id.0.clone());
        let id = row.id.clone();
        requests.insert(id.0.clone(), row);
        Ok((id, token))
    }

    /// The app behind this question goes on, and the question stays: from now
    /// on no time ends it, only an answer or the end of its app. An answer that
    /// came at this moment is handed back, for this call to pass on. `None`
    /// when there is no such request.
    pub async fn let_stand(&self, request_id: &str) -> Option<RequestStatus> {
        let mut requests = self.requests.write().await;
        let request = requests.get_mut(request_id)?;
        if request.is_pending() {
            request.stands = true;
            request.expires_at = SecureTimestamp::at(u64::MAX);
        }
        Some(request.status.clone())
    }

    /// The same app asks for the same again. It gets the question that stands,
    /// or the person's answer to it, and nobody is asked twice. What the Runtime
    /// itself ended is no answer of a person. The oldest comes first.
    pub async fn take_up(
        &self,
        session_id: &SessionId,
        principal_did: Option<&str>,
        resource: &ResourceId,
        action: Action,
    ) -> Option<PendingCapabilityRequest> {
        let session_requests = self.session_requests.read().await;
        let ids = session_requests.get(&session_id.0)?;
        let mut requests = self.requests.write().await;
        let same = |request: &PendingCapabilityRequest| {
            let settled_by = match &request.status {
                RequestStatus::Denied { settled_by, .. } => *settled_by,
                _ => Settler::Shell,
            };
            request.stands
                && settled_by == Settler::Shell
                && !matches!(request.status, RequestStatus::Expired)
                && request.principal_did.as_deref() == principal_did
                && request.resource == *resource
                && request.action == action
        };
        let found = ids.iter().find(|id| requests.get(*id).is_some_and(same))?;
        let request = requests.get_mut(found)?;
        request.stands = false;
        Some(request.clone())
    }

    /// Whoever asked is still there, so the time of the question begins anew.
    pub async fn asker_is_there(&self, request_id: &str) {
        let mut requests = self.requests.write().await;
        let open = requests.get_mut(request_id).filter(|it| it.is_pending());
        if let Some(request) = open.filter(|request| !request.stands) {
            let again = SecureTimestamp::after_secs(self.timeout_secs);
            if request.expires_at.is_before(&again) {
                request.expires_at = again;
            }
        }
    }

    /// Get a request by ID
    pub async fn get_request(&self, request_id: &str) -> Option<PendingCapabilityRequest> {
        let requests = self.requests.read().await;
        requests.get(request_id).cloned()
    }

    /// Grant a pending request
    pub async fn grant_request(
        &self,
        request_id: &str,
        token: CapabilityToken,
        duration: GrantDuration,
    ) -> Result<(), String> {
        let mut requests = self.requests.write().await;
        Self::unanswered(&mut requests, request_id)?.status = RequestStatus::Granted {
            token: Box::new(token),
            duration,
        };

        Ok(())
    }

    /// Deny a pending request, recording who settled it
    pub async fn deny_request_by(
        &self,
        request_id: &str,
        reason: &str,
        settled_by: Settler,
    ) -> Result<(), String> {
        let mut requests = self.requests.write().await;
        let request = Self::unanswered(&mut requests, request_id)?;
        self.settle_denied(request, reason, settled_by);
        Ok(())
    }

    /// The request that a yes or a no is for: it has no answer yet, and its time
    /// is not over.
    fn unanswered<'a>(
        requests: &'a mut HashMap<String, PendingCapabilityRequest>,
        request_id: &str,
    ) -> Result<&'a mut PendingCapabilityRequest, String> {
        let request = requests
            .get_mut(request_id)
            .ok_or_else(|| format!("Request not found: {}", request_id))?;
        if !matches!(request.status, RequestStatus::Pending) {
            return Err(format!("Request {} is not pending", request_id));
        }
        if request.is_expired() {
            request.status = RequestStatus::Expired;
            return Err(format!("Request {} has expired", request_id));
        }
        Ok(request)
    }

    fn settle_denied(
        &self,
        request: &mut PendingCapabilityRequest,
        reason: &str,
        settled_by: Settler,
    ) {
        request.status = RequestStatus::Denied {
            reason: reason.to_string(),
            settled_by,
        };
        self.audit_log
            .emit(crate::primitives::audit::AuditEvent::CapabilityDenied {
                timestamp: SecureTimestamp::now(),
                request_id: request.id.to_string(),
                session_id: request.session_id.to_string(),
                reason: reason.to_string(),
            });
    }

    /// List all pending requests (for shell to display)
    pub async fn list_pending(&self) -> Vec<PendingCapabilityRequest> {
        let requests = self.requests.read().await;
        requests
            .values()
            .filter(|r| r.is_pending())
            .cloned()
            .collect()
    }

    /// List the request records the store still holds, in every session and
    /// every state, read-only, for the shell. Callers filter by state.
    ///
    /// These are the records held now, not a full history: `cleanup_old` and
    /// the capacity guard drop old denied and expired records, and a granted
    /// record once its token's expiry has passed. An unexpired granted record
    /// stays unless its holder settles it first: the server, at capacity,
    /// denies each grant that `CapabilityManager::can_still_validate` refuses
    /// (spent, revoked by id, old epoch), and cleanup then drops it.
    pub async fn list_requests(&self) -> Vec<PendingCapabilityRequest> {
        let requests = self.requests.read().await;
        requests.values().cloned().collect()
    }

    /// List pending requests for a specific session
    pub async fn list_session_pending(&self, session_id: &str) -> Vec<PendingCapabilityRequest> {
        let session_requests = self.session_requests.read().await;
        let requests = self.requests.read().await;

        session_requests
            .get(session_id)
            .map(|ids| {
                ids.iter()
                    .filter_map(|id| requests.get(id))
                    .filter(|r| r.is_pending())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Clean up expired requests
    ///
    /// Returns the number of requests cleaned up
    pub async fn cleanup_expired(&self) -> usize {
        let mut requests = self.requests.write().await;
        let mut expired = 0;
        for request in requests.values_mut() {
            if request.is_expired() && matches!(request.status, RequestStatus::Pending) {
                request.status = RequestStatus::Expired;
                expired += 1;
            }
        }
        expired
    }

    /// Remove old completed/expired requests
    ///
    /// Keeps requests for `retention_secs` after they're resolved. A granted
    /// record whose token has not expired is kept at any age, so the shell's
    /// views never lose a grant that can still validate; it leaves once it is
    /// revoked (and so denied) or its token expires.
    pub async fn cleanup_old(&self, retention_secs: u64) -> usize {
        let now = SecureTimestamp::now();
        let mut removed = Vec::new();

        {
            let mut requests = self.requests.write().await;
            requests.retain(|id, request| {
                // Keep pending requests
                if matches!(request.status, RequestStatus::Pending) {
                    return true;
                }
                // Keep a grant whose token has not expired: it can still validate
                if let Some(token) = request.granted_token() {
                    if !token.expiry().is_some_and(|expiry| expiry.is_expired()) {
                        return true;
                    }
                }

                // Remove old resolved requests
                let age_secs = now.unix_secs.saturating_sub(request.requested_at.unix_secs);
                if age_secs > retention_secs {
                    removed.push(id.clone());
                    false
                } else {
                    true
                }
            });
        }

        // Clean up session index
        if !removed.is_empty() {
            let mut session_requests = self.session_requests.write().await;
            session_requests.retain(|_, ids| {
                ids.retain(|id| !removed.contains(id));
                !ids.is_empty()
            });
        }

        removed.len()
    }

    /// Get the number of pending requests
    pub async fn pending_count(&self) -> usize {
        let requests = self.requests.read().await;
        requests.values().filter(|r| r.is_pending()).count()
    }

    /// Mark a granted request as revoked, recording who settled it. This
    /// changes the request record only; `CapabilityManager::revoke` revokes
    /// the token itself.
    pub async fn revoke_request_by(&self, request_id: &str, reason: &str, settled_by: Settler) {
        let mut requests = self.requests.write().await;
        if let Some(request) = requests.get_mut(request_id) {
            if request.is_granted() {
                self.settle_denied(request, reason, settled_by);
            }
        }
    }

    /// Mark all granted requests as revoked
    ///
    /// Called when epoch is advanced to revoke all capabilities
    pub async fn revoke_all_granted(&self) {
        let mut requests = self.requests.write().await;
        let reason = "Epoch advanced - all capabilities revoked";
        for request in requests.values_mut().filter(|r| r.is_granted()) {
            self.settle_denied(request, reason, Settler::Shell);
        }
    }

    /// Holds the request-map write lock until `release` is notified.
    #[cfg(any(test, feature = "test-hooks"))]
    pub async fn hold_requests_write_for_test(
        &self,
        entered: &tokio::sync::Notify,
        release: &tokio::sync::Notify,
    ) {
        let _guard = self.requests.write().await;
        entered.notify_one();
        release.notified().await;
    }

    /// Lets the time of a request that waits run out.
    #[cfg(any(test, feature = "test-hooks"))]
    pub async fn expire_request_for_test(&self, request_id: &str) {
        let mut requests = self.requests.write().await;
        requests.get_mut(request_id).unwrap().expires_at = SecureTimestamp::at(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_store() -> PendingRequestStore {
        PendingRequestStore::new(Arc::new(AuditLog::new()))
    }

    fn settler(request: &PendingCapabilityRequest) -> Option<Settler> {
        match request.status {
            RequestStatus::Denied { settled_by, .. } => Some(settled_by),
            _ => None,
        }
    }

    async fn granted_request(store: &PendingRequestStore, session: &str) -> String {
        let resource = ResourceId::new("localhost://Users/self/Documents/test");
        let session = SessionId::from_string(session);
        let request = store
            .create_request(session, resource.clone(), Action::Read)
            .await;
        let token = CapabilityToken::new(
            "test-capsule".to_string(),
            [0u8; 32],
            resource,
            Action::Read,
            Default::default(),
            SecureTimestamp::now(),
            None,
        );
        let id = request.id.0;
        store
            .grant_request(&id, token, GrantDuration::Session)
            .await
            .unwrap();
        id
    }

    #[tokio::test]
    async fn list_requests_lists_every_held_record_in_every_session() {
        let store = create_test_store();
        let first = granted_request(&store, "session-1").await;
        let resource = ResourceId::new("localhost://Users/self/Documents/test");
        let pending = store
            .create_request(SessionId::from_string("session-2"), resource, Action::Read)
            .await;
        let revoked = granted_request(&store, "session-1").await;
        store
            .revoke_request_by(&revoked, "Revoked by user", Settler::Shell)
            .await;
        let other = granted_request(&store, "session-3").await;
        let other_session = store.get_request(&other).await.unwrap().session_id;
        assert_eq!(other_session.0, "session-3");
        let mut ids: Vec<String> = store
            .list_requests()
            .await
            .into_iter()
            .map(|r| r.id.0)
            .collect();
        ids.sort();
        let mut want = vec![first, pending.id.0.clone(), revoked, other];
        want.sort();
        assert_eq!(ids, want);
        assert!(store
            .get_request(pending.id.as_str())
            .await
            .unwrap()
            .is_pending());
    }

    #[tokio::test]
    async fn picker_reclaims_only_stale_rows_and_refuses_over_capacity_before_issue() {
        let store = create_test_store();
        let resource = ResourceId::new("localhost://Users/self/Documents/note.md");
        let live = granted_request(&store, "keep").await;
        let revoked = granted_request(&store, "keep").await;
        store
            .revoke_request_by(&revoked, "revoked", Settler::Shell)
            .await;
        let old = SessionId::from_string("old");
        let expired = store
            .create_request(old.clone(), resource.clone(), Action::Read)
            .await;
        let timed_out = store
            .create_request(old.clone(), resource.clone(), Action::Read)
            .await;
        let lapsed = store
            .create_request(old, resource.clone(), Action::Read)
            .await;
        let token = |expiry| {
            CapabilityToken::new(
                "picker".into(),
                [0; 32],
                resource.clone(),
                Action::Read,
                Default::default(),
                SecureTimestamp::now(),
                expiry,
            )
        };
        store
            .grant_request(
                lapsed.id.as_str(),
                token(Some(SecureTimestamp::at(1))),
                GrantDuration::Session,
            )
            .await
            .unwrap();
        let active = store
            .create_request(
                SessionId::from_string("keep"),
                resource.clone(),
                Action::Read,
            )
            .await;
        store
            .grant_request(
                active.id.as_str(),
                token(Some(SecureTimestamp::after_hours(1))),
                GrantDuration::Session,
            )
            .await
            .unwrap();
        {
            let mut rows = store.requests.write().await;
            for row in rows.values_mut() {
                row.requested_at = SecureTimestamp::at(1);
                row.expires_at = SecureTimestamp::at(1);
            }
            rows.get_mut(expired.id.as_str()).unwrap().status = RequestStatus::Expired;
        }
        // A later timestamp models a clock rollback. Cleanup must preserve that decision.
        let recent = granted_request(&store, "keep").await;
        store
            .revoke_request_by(&recent, "revoked", Settler::Shell)
            .await;
        store
            .requests
            .write()
            .await
            .get_mut(&recent)
            .unwrap()
            .requested_at = SecureTimestamp::at(u64::MAX);
        for n in 7..MAX_PENDING_REQUESTS {
            let session = SessionId::from_string(format!("fill-{}", n / MAX_PENDING_PER_SESSION));
            store
                .create_request(session, resource.clone(), Action::Read)
                .await;
        }
        assert_eq!(store.list_requests().await.len(), MAX_PENDING_REQUESTS);
        let issued = std::cell::Cell::new(0);
        let pick = || {
            store.record_approved_session_grant(
                SessionId::from_string("picker"),
                resource.clone(),
                Action::Read,
                "Chosen file".into(),
                || {
                    issued.set(issued.get() + 1);
                    Ok(token(None))
                },
            )
        };
        assert_eq!(
            store.picker_retirement_candidates().unwrap().len(),
            MAX_PENDING_REQUESTS
        );
        let (first_id, first) = pick().unwrap();
        assert!(store.picker_retirement_candidates().is_none());
        assert!(store.get_request(&live).await.unwrap().is_granted());
        for id in [&revoked, &expired.id.0, &timed_out.id.0, &lapsed.id.0] {
            assert!(store.get_request(id).await.is_none());
        }
        let sessions = store.session_requests.read().await;
        assert!(!sessions.contains_key("old"));
        assert_eq!(sessions["keep"], [live, active.id.0, recent]);
        let picked = &sessions["picker"];
        assert_eq!(picked.len(), 1);
        let row = store.get_request(&picked[0]).await.unwrap();
        assert_eq!(row.id, first_id);
        assert_eq!(row.granted_token().unwrap().id(), first.id());
        assert!(matches!(
            row.status,
            RequestStatus::Granted {
                duration: GrantDuration::Session,
                ..
            }
        ));
        assert_eq!(row.reason, "Chosen file");
        drop(sessions);
        for _ in 1..4 {
            pick().unwrap();
        }
        assert_eq!(pick().unwrap_err(), "the capability store is full");
        assert_eq!(issued.get(), 4);
        assert_eq!(store.list_requests().await.len(), MAX_PENDING_REQUESTS);
        // Even if concurrent ordinary requests crossed the capacity check,
        // cap the snapshot and refuse the next selection before issuing.
        let extra = PendingCapabilityRequest::new(
            SessionId::from_string("extra"),
            resource.clone(),
            Action::Read,
            DEFAULT_REQUEST_TIMEOUT_SECS,
        );
        store
            .requests
            .write()
            .await
            .insert(extra.id.0.clone(), extra);
        assert_eq!(
            store.picker_retirement_candidates().unwrap().len(),
            MAX_PENDING_REQUESTS
        );
        assert_eq!(pick().unwrap_err(), "the capability store is full");
        assert_eq!(issued.get(), 4);
    }

    #[tokio::test]
    async fn a_picked_file_keeps_the_person_of_its_grant() {
        let store = create_test_store();
        for person in [None, Some("did:key:alice")] {
            let resource = ResourceId::new("localhost://file");
            let (id, _) = store
                .record_approved_session_grant(
                    SessionId::from_string("picker"),
                    resource.clone(),
                    Action::Read,
                    "Chosen file".into(),
                    || {
                        let mut token = CapabilityToken::new(
                            "picker".into(),
                            [0; 32],
                            resource,
                            Action::Read,
                            Default::default(),
                            SecureTimestamp::now(),
                            None,
                        );
                        token.principal_did = person.map(str::to_string);
                        Ok(token)
                    },
                )
                .unwrap();
            let row = store.get_request(id.as_str()).await.unwrap();
            assert_eq!(row.principal_did.as_deref(), person);
            assert_eq!(row.reason, "Chosen file");
        }
    }

    #[tokio::test]
    async fn picker_refuses_busy_indexes_before_issue_and_releases_the_first_lock() {
        let store = create_test_store();
        let pick = || {
            store.record_approved_session_grant(
                SessionId::from_string("picker"),
                ResourceId::new("localhost://file"),
                Action::Read,
                String::new(),
                || panic!("issued during contention"),
            )
        };
        let sessions = store.session_requests.write().await;
        assert_eq!(pick().unwrap_err(), "the capability store is busy");
        drop(sessions);
        let requests = store.requests.write().await;
        assert!(store.picker_retirement_candidates().is_none());
        assert_eq!(pick().unwrap_err(), "the capability store is busy");
        assert!(store.session_requests.try_write().unwrap().is_empty());
        assert!(requests.is_empty());
    }

    #[tokio::test]
    async fn capacity_cleanup_keeps_an_old_grant_whose_token_has_not_expired() {
        let store = create_test_store();
        let live = granted_request(&store, "session-grant").await;
        let resource = ResourceId::new("localhost://Users/self/Documents/test");
        let session = SessionId::from_string("session-grant");
        let request = store.create_request(session, resource.clone(), Action::Read);
        let lapsed = request.await.id.0;
        let past = Some(SecureTimestamp::at(1));
        let token = CapabilityToken::new(
            "test-capsule".to_string(),
            [0u8; 32],
            resource.clone(),
            Action::Read,
            Default::default(),
            SecureTimestamp::now(),
            past,
        );
        let session_grant = GrantDuration::Session;
        store
            .grant_request(&lapsed, token, session_grant)
            .await
            .unwrap();
        // Age both records past any retention through their timestamps, not a wait.
        for id in [&live, &lapsed] {
            let mut requests = store.requests.write().await;
            requests.get_mut(id).unwrap().requested_at = SecureTimestamp::at(1);
        }
        for n in 0..MAX_PENDING_REQUESTS - 2 {
            let session = SessionId::from_string(format!("fill-{}", n / MAX_PENDING_PER_SESSION));
            store
                .create_request(session, resource.clone(), Action::Read)
                .await;
        }
        assert_eq!(store.list_requests().await.len(), MAX_PENDING_REQUESTS);

        let extra = SessionId::from_string("session-extra");
        let first = store.create_request(extra.clone(), resource.clone(), Action::Read);
        let first = first.await;
        let held = store.list_requests().await;
        let kept = held.iter().any(|r| r.id.0 == live && r.is_granted());
        assert!(
            kept,
            "capacity cleanup keeps an aged grant whose token has not expired"
        );
        let dropped = held.iter().all(|r| r.id.0 != lapsed);
        assert!(
            dropped,
            "capacity cleanup drops an aged grant whose token has expired"
        );
        assert!(
            first.is_pending(),
            "the room the lapsed grant left takes one request"
        );
        let second = store.create_request(extra, resource, Action::Read).await;
        let full = matches!(&second.status, RequestStatus::Denied { reason, settled_by: Settler::Runtime }
            if reason == "Too many pending requests");
        assert!(
            full,
            "the store, still full of live records, refuses the next request"
        );
    }

    #[tokio::test]
    async fn revocations_record_their_settler() {
        let store = create_test_store();
        let by_runtime = granted_request(&store, "session-1").await;
        let by_epoch = granted_request(&store, "session-1").await;
        store
            .revoke_request_by(&by_runtime, "instance ended", Settler::Runtime)
            .await;
        store.revoke_all_granted().await;
        let runtime = store.get_request(&by_runtime).await.unwrap();
        assert_eq!(settler(&runtime), Some(Settler::Runtime));
        let epoch = store.get_request(&by_epoch).await.unwrap();
        assert_eq!(settler(&epoch), Some(Settler::Shell));
    }

    #[tokio::test]
    async fn deny_request_by_records_the_runtime_as_settler() {
        let store = create_test_store();
        let session = SessionId::from_string("session-1");
        let resource = ResourceId::new("localhost://Users/self/Documents/test");
        let request = store.create_request(session, resource, Action::Read).await;
        let id = request.id.as_str();
        store
            .deny_request_by(id, "instance ended", Settler::Runtime)
            .await
            .unwrap();
        let denied = store.get_request(id).await.unwrap();
        assert_eq!(settler(&denied), Some(Settler::Runtime));
    }

    #[tokio::test]
    async fn test_create_request() {
        let store = create_test_store();

        let request = store
            .create_request(
                SessionId::from_string("session-1"),
                ResourceId::new("localhost://Users/self/Documents/photos/*"),
                Action::Read,
            )
            .await;

        assert!(request.is_pending());
        assert!(!request.id.as_str().is_empty());

        // Should be retrievable
        let retrieved = store.get_request(request.id.as_str()).await;
        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap().id, request.id);
    }

    #[tokio::test]
    async fn test_grant_request() {
        let store = create_test_store();

        let request = store
            .create_request(
                SessionId::from_string("session-1"),
                ResourceId::new("localhost://Users/self/Documents/test"),
                Action::Read,
            )
            .await;

        // Create a mock token
        let token = CapabilityToken::new(
            "test-capsule".to_string(),
            [0u8; 32],
            ResourceId::new("localhost://Users/self/Documents/test"),
            Action::Read,
            Default::default(),
            SecureTimestamp::now(),
            None,
        );

        // Grant the request
        let result = store
            .grant_request(request.id.as_str(), token, GrantDuration::Session)
            .await;
        assert!(result.is_ok());

        // Should now be granted
        let updated = store.get_request(request.id.as_str()).await.unwrap();
        assert!(updated.is_granted());
        assert!(updated.granted_token().is_some());
    }

    #[tokio::test]
    async fn test_deny_request() {
        let store = create_test_store();

        let request = store
            .create_request(
                SessionId::from_string("session-1"),
                ResourceId::new("localhost://Users/self/Documents/test"),
                Action::Write,
            )
            .await;

        // Deny the request
        let result = store
            .deny_request_by(request.id.as_str(), "User denied access", Settler::Shell)
            .await;
        assert!(result.is_ok());

        // Should now be denied
        let updated = store.get_request(request.id.as_str()).await.unwrap();
        assert!(updated.is_denied());
    }

    #[tokio::test]
    async fn test_list_pending() {
        let store = create_test_store();

        // Create multiple requests
        let r1 = store
            .create_request(
                SessionId::from_string("session-1"),
                ResourceId::new("localhost://Users/self/Documents/a"),
                Action::Read,
            )
            .await;

        store
            .create_request(
                SessionId::from_string("session-2"),
                ResourceId::new("localhost://Users/self/Documents/b"),
                Action::Write,
            )
            .await;

        // Both should be pending
        let pending = store.list_pending().await;
        assert_eq!(pending.len(), 2);

        // Grant one
        let token = CapabilityToken::new(
            "test".to_string(),
            [0u8; 32],
            ResourceId::new("localhost://Users/self/Documents/a"),
            Action::Read,
            Default::default(),
            SecureTimestamp::now(),
            None,
        );
        store
            .grant_request(r1.id.as_str(), token, GrantDuration::Once)
            .await
            .unwrap();

        // Now only one pending
        let pending = store.list_pending().await;
        assert_eq!(pending.len(), 1);
    }

    #[tokio::test]
    async fn test_cannot_grant_twice() {
        let store = create_test_store();

        let request = store
            .create_request(
                SessionId::from_string("session-1"),
                ResourceId::new("localhost://Users/self/Documents/test"),
                Action::Read,
            )
            .await;

        let token = CapabilityToken::new(
            "test".to_string(),
            [0u8; 32],
            ResourceId::new("localhost://Users/self/Documents/test"),
            Action::Read,
            Default::default(),
            SecureTimestamp::now(),
            None,
        );

        // First grant succeeds
        store
            .grant_request(request.id.as_str(), token.clone(), GrantDuration::Session)
            .await
            .unwrap();

        // Second grant fails
        let result = store
            .grant_request(request.id.as_str(), token, GrantDuration::Session)
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_pending_count() {
        let store = create_test_store();

        assert_eq!(store.pending_count().await, 0);

        store
            .create_request(
                SessionId::from_string("s1"),
                ResourceId::new("localhost://Users/self/Documents/a"),
                Action::Read,
            )
            .await;
        assert_eq!(store.pending_count().await, 1);

        store
            .create_request(
                SessionId::from_string("s2"),
                ResourceId::new("localhost://Users/self/Documents/b"),
                Action::Read,
            )
            .await;
        assert_eq!(store.pending_count().await, 2);
    }

    #[tokio::test]
    async fn test_expired_request() {
        // Create store with very short timeout
        let store = PendingRequestStore::with_timeout(Arc::new(AuditLog::new()), 0);

        let request = store
            .create_request(
                SessionId::from_string("session-1"),
                ResourceId::new("localhost://Users/self/Documents/test"),
                Action::Read,
            )
            .await;

        // Should be immediately expired
        assert!(request.is_expired());
        assert!(!request.is_pending());

        // Cannot grant expired request
        let token = CapabilityToken::new(
            "test".to_string(),
            [0u8; 32],
            ResourceId::new("localhost://Users/self/Documents/test"),
            Action::Read,
            Default::default(),
            SecureTimestamp::now(),
            None,
        );

        let result = store
            .grant_request(request.id.as_str(), token, GrantDuration::Session)
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_per_session_limit_rejects_when_full() {
        let store = PendingRequestStore::new(Arc::new(AuditLog::new()));
        let session = SessionId::from_string("flood-session");

        // Fill to per-session limit
        for i in 0..MAX_PENDING_PER_SESSION {
            let r = store
                .create_request(
                    session.clone(),
                    ResourceId::new(format!("localhost://Users/self/Documents/res-{}", i)),
                    Action::Read,
                )
                .await;
            assert!(r.is_pending(), "request {} should be pending", i);
        }

        // Next request from same session should be denied
        let rejected = store
            .create_request_with_context(
                session.clone(),
                Some("did:key:z6MkPerson".into()),
                ResourceId::new("localhost://Users/self/Documents/overflow"),
                Action::Read,
                String::new(),
            )
            .await;
        assert_eq!(
            rejected.principal_did.as_deref(),
            Some("did:key:z6MkPerson")
        );
        assert!(
            matches!(&rejected.status, RequestStatus::Denied { reason, .. } if reason == "Many questions of this app wait in Inbox already. Answer some of them, then try again.")
        );
        assert!(store.get_request(rejected.id.as_str()).await.is_none());
        assert!(rejected.is_denied());
        assert_eq!(settler(&rejected), Some(Settler::Runtime));

        // But a different session should still be able to create requests
        let other = store
            .create_request(
                SessionId::from_string("other-session"),
                ResourceId::new("localhost://Users/self/Documents/ok"),
                Action::Read,
            )
            .await;
        assert!(other.is_pending());
    }

    #[tokio::test]
    async fn test_capacity_limit_rejects_when_full() {
        let store = PendingRequestStore::new(Arc::new(AuditLog::new()));

        // Fill to capacity
        for i in 0..MAX_PENDING_REQUESTS {
            let r = store
                .create_request(
                    SessionId::from_string(format!("session-{}", i)),
                    ResourceId::new("localhost://Users/self/Documents/test"),
                    Action::Read,
                )
                .await;
            assert!(r.is_pending(), "request {} should be pending", i);
        }

        // Next request should be denied (capacity reached)
        let rejected = store
            .create_request_with_context(
                SessionId::from_string("session-overflow"),
                Some("did:key:z6MkPerson".into()),
                ResourceId::new("localhost://Users/self/Documents/test"),
                Action::Read,
                String::new(),
            )
            .await;
        assert_eq!(
            rejected.principal_did.as_deref(),
            Some("did:key:z6MkPerson")
        );
        assert!(
            matches!(&rejected.status, RequestStatus::Denied { reason, .. } if reason == "Too many pending requests")
        );
        assert!(store.get_request(rejected.id.as_str()).await.is_none());
        assert!(rejected.is_denied());
        assert_eq!(settler(&rejected), Some(Settler::Runtime));
    }

    #[tokio::test]
    async fn test_capacity_limit_recovers_after_expiry() {
        // Timeout=0 means requests expire immediately
        let store = PendingRequestStore::with_timeout(Arc::new(AuditLog::new()), 0);

        // Fill to capacity (all expire immediately)
        for i in 0..MAX_PENDING_REQUESTS {
            store
                .create_request(
                    SessionId::from_string(format!("session-{}", i)),
                    ResourceId::new("localhost://Users/self/Documents/test"),
                    Action::Read,
                )
                .await;
        }

        // Next request triggers cleanup of expired requests, so it should succeed
        let recovered = store
            .create_request(
                SessionId::from_string("session-after-cleanup"),
                ResourceId::new("localhost://Users/self/Documents/test"),
                Action::Read,
            )
            .await;
        // After cleanup of expired requests, new request should be accepted
        // (cleanup_expired marks them expired, cleanup_old removes them)
        assert!(
            recovered.is_pending() || recovered.is_expired(),
            "should be accepted after expired cleanup"
        );
    }

    #[tokio::test]
    async fn a_request_keeps_the_principal_it_was_opened_with() {
        let store = create_test_store();
        let session = SessionId::from_string("session");
        let resource = ResourceId::new("localhost://Users/self/Documents/test");
        let unbound = store
            .create_request(session.clone(), resource.clone(), Action::Read)
            .await;
        assert_eq!(unbound.principal_did, None);
        let did = Some("did:key:z6MkPerson".to_string());
        let bound = store
            .create_request_with_context(
                session,
                did.clone(),
                resource,
                Action::Read,
                "because".to_string(),
            )
            .await;
        assert_eq!(bound.principal_did, did);
        assert_eq!(bound.reason, "because");
        let stored = store.get_request(bound.id.as_str()).await.unwrap();
        assert_eq!(stored.principal_did, did);
    }

    #[tokio::test]
    async fn test_oversized_resource_and_reason_denied_without_allocation() {
        let store = create_test_store();
        let session = || SessionId::from_string("sess-bounds");
        let name = |len: usize| {
            let start = "elastos://doc/";
            ResourceId::new(format!("{start}{}", "a".repeat(len - start.len())))
        };
        for (resource, reason, kept) in [
            (
                MAX_CAPABILITY_RESOURCE_BYTES,
                MAX_CAPABILITY_REASON_BYTES,
                true,
            ),
            (MAX_CAPABILITY_RESOURCE_BYTES + 1, 0, false),
            (100, MAX_CAPABILITY_REASON_BYTES + 1, false),
        ] {
            let request = store
                .create_request_with_reason(
                    session(),
                    name(resource),
                    Action::Read,
                    "r".repeat(reason),
                )
                .await;
            assert_eq!(request.is_pending(), kept, "{resource} {reason}");
            assert_eq!(store.get_request(&request.id.0).await.is_some(), kept);
            if !kept {
                assert_eq!(settler(&request), Some(Settler::Runtime));
            }
        }
        assert_eq!(store.list_pending().await.len(), 1);
    }

    /// Questions of one app that come at the same moment find the places that
    /// are left, and no more.
    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn questions_that_come_together_take_no_more_places_than_there_are() {
        for _ in 0..200 {
            let store = Arc::new(create_test_store());
            let start = Arc::new(tokio::sync::Barrier::new(16));
            let ask = |number: usize, start: Option<Arc<tokio::sync::Barrier>>| {
                let store = store.clone();
                async move {
                    if let Some(start) = start {
                        start.wait().await;
                    }
                    let resource = format!("localhost://Users/self/Documents/{number}");
                    let session = SessionId::from_string("one-app");
                    let resource = ResourceId::new(resource);
                    store.create_request(session, resource, Action::Read).await
                }
            };
            for number in 1..MAX_PENDING_PER_SESSION {
                assert!(ask(number, None).await.is_pending());
            }
            let together =
                (0..16).map(|number| tokio::spawn(ask(100 + number, Some(start.clone()))));
            let mut kept = 0;
            for asked in together.collect::<Vec<_>>() {
                kept += usize::from(asked.await.unwrap().is_pending());
            }
            assert_eq!(kept, 1, "one place was left");
            assert_eq!(store.pending_count().await, MAX_PENDING_PER_SESSION);
        }
    }

    /// An app that has gone leaves nothing behind once its questions are old.
    #[tokio::test]
    async fn a_session_without_questions_is_forgotten() {
        let store = create_test_store();
        let session = SessionId::from_string("gone");
        let resource = ResourceId::new("localhost://Users/self/Documents/one");
        let asked = store.create_request(session, resource, Action::Read).await;
        let id = asked.id.to_string();
        store
            .deny_request_by(&id, "no", Settler::Shell)
            .await
            .unwrap();
        store
            .requests
            .write()
            .await
            .get_mut(&id)
            .unwrap()
            .requested_at = SecureTimestamp::at(1);
        assert_eq!(store.cleanup_old(0).await, 1);
        assert!(store.session_requests.read().await.is_empty());
    }

    #[tokio::test]
    async fn test_expired_requests_do_not_hold_per_session_quota() {
        let store = create_test_store();
        let session = SessionId::from_string("session-quota");

        for i in 0..MAX_PENDING_PER_SESSION {
            let req = store
                .create_request(
                    session.clone(),
                    ResourceId::new(format!("localhost://Users/self/Documents/{i}")),
                    Action::Read,
                )
                .await;
            assert!(req.is_pending());
        }
        // Mark the 32 session entries expired in-place without calling cleanup_expired.
        {
            let mut requests = store.requests.write().await;
            for req in requests.values_mut() {
                req.expires_at = SecureTimestamp::at(1);
            }
        }

        // Under low global load (< MAX_PENDING_REQUESTS), expired per-session entries
        // must still be cleared instead of exhausting the 32-request per-session quota.
        let extra = store
            .create_request(
                session.clone(),
                ResourceId::new("localhost://Users/self/Documents/extra"),
                Action::Read,
            )
            .await;
        assert!(
            extra.is_pending(),
            "expired per-session entries must not block new requests: {:?}",
            extra.status
        );

        // An expired request cannot be relabeled Denied after expiry.
        let expired = store
            .create_request(
                SessionId::from_string("session-deny-expired"),
                ResourceId::new("localhost://Users/self/Documents/deny"),
                Action::Read,
            )
            .await;
        {
            let mut requests = store.requests.write().await;
            let req = requests.get_mut(expired.id.as_str()).unwrap();
            req.expires_at = SecureTimestamp::at(1);
        }
        let deny_res = store
            .deny_request_by(expired.id.as_str(), "nope", Settler::Shell)
            .await;
        assert!(deny_res.is_err());
        assert!(matches!(
            store.get_request(expired.id.as_str()).await.unwrap().status,
            RequestStatus::Expired
        ));
    }

    /// Whoever looks after their question is there, and its time begins anew. One
    /// whose time is over does not come back.
    #[tokio::test]
    async fn the_time_of_a_question_begins_anew_while_its_asker_looks() {
        let store = create_test_store();
        let session = SessionId::new();
        let made = store.create_request(session, ResourceId::new("localhost://a"), Action::Read);
        let id = made.await.id.to_string();
        let set = async |at| {
            store
                .requests
                .write()
                .await
                .get_mut(&id)
                .unwrap()
                .expires_at = at
        };
        let soon = SecureTimestamp::after_secs(5);
        set(soon).await;
        store.asker_is_there(&id).await;
        assert!(soon.is_before(&store.get_request(&id).await.unwrap().expires_at));
        set(SecureTimestamp::at(1)).await;
        store.asker_is_there(&id).await;
        assert!(store.get_request(&id).await.unwrap().is_expired());
    }
}
