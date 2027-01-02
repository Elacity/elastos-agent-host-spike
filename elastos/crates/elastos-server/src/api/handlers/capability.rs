//! Capability request handlers
//!
//! Handles capability request/grant/deny flow.

use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Extension, Json,
};
use serde::{Deserialize, Serialize};

use elastos_common::localhost::{
    canonicalize_resource_uri, is_supported_resource_scheme, is_system_only_backend_resource,
};
use elastos_runtime::capability::{
    pending::{PendingCapabilityRequest, PendingRequestStore, MAX_PENDING_REQUESTS},
    Action, CapabilityManager, CapabilityStore, GrantDuration, PolicyEvaluator, PolicyOutcome,
    RequestStatus, ResourceId, Settler, TokenConstraints, MAX_CAPABILITY_REASON_BYTES,
    MAX_CAPABILITY_RESOURCE_BYTES,
};
use elastos_runtime::session::{Session, SessionId};

use crate::provider_resource::{
    ensure_generic_wallet_capability, request_target, RequestTarget, BROWSER_INTERNET_DENIAL,
    OPENED_ARCHIVE_DENIAL,
};
use crate::resource_bridge::{only_for_homes_own_app, reject_localhost_user_area_root};

/// Shared state for capability handlers
#[derive(Clone)]
pub struct CapabilityState {
    pub pending_store: Arc<PendingRequestStore>,
    pub capability_manager: Arc<CapabilityManager>,
    /// The same store `capability_manager` holds: revocations, use counts, epoch.
    pub capability_store: Arc<CapabilityStore>,
    pub policy_evaluator: Arc<PolicyEvaluator>,
    /// Home's shared grant and frame projection.
    pub host_state: Option<Arc<elastos_compute::providers::HostState>>,
    /// Guest handle used only for best-effort revoke notification.
    pub v2_guests: Option<Arc<elastos_compute::providers::ComponentProvider>>,
}

/// Revokes Home state before telling the guest that `token` is revoked.
/// Home owns the revoke even when worker event delivery is unavailable.
pub(crate) async fn tell_v2_grant_revoked(
    host_state: Option<&elastos_compute::providers::HostState>,
    guests: Option<&elastos_compute::providers::ComponentProvider>,
    session_id: &str,
    token: &elastos_runtime::capability::CapabilityToken,
) {
    let Ok(encoded) = crate::app_grant_id::id_for_app(token) else {
        return;
    };
    let id = elastos_common::CapsuleId::new(session_id);
    if let Some(host_state) = host_state {
        host_state.revoke_grant(&id, &encoded);
    }
    let Some(guests) = guests else {
        return;
    };
    if let Err(error) = guests.notify_grant_revoked(&id, &encoded).await {
        tracing::warn!(%error, session_id, "grant revoke delivery");
    }
}

// === Request Capability ===

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestCapabilityInput {
    /// Resource to request access to (e.g., "localhost://MyWebSite/Pictures/*")
    pub resource: String,
    /// Action to request (e.g., "read", "write")
    pub action: String,
    /// Plain-language reason shown during approval.
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Serialize)]
pub struct RequestCapabilityOutput {
    /// Status: "pending", "granted", "auto_denied", or "unavailable" when there
    /// is no room for another question
    pub status: String,
    /// Request ID (if pending)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Capability token (if auto-granted)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// Reason (if auto-denied)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// POST /api/capability/request
///
/// Request a capability token. Returns immediately with either:
/// - status: "pending" + request_id (needs user approval)
/// - status: "granted" + token (auto-granted)
/// - status: "auto_denied" + reason (policy rejection)
pub async fn request_capability(
    State(state): State<CapabilityState>,
    Extension(session): Extension<Session>,
    Json(input): Json<RequestCapabilityInput>,
) -> Result<Json<RequestCapabilityOutput>, (StatusCode, String)> {
    // Parse action
    let action = match input.action.to_lowercase().as_str() {
        "read" => Action::Read,
        "write" => Action::Write,
        "execute" => Action::Execute,
        "delete" => Action::Delete,
        "message" => Action::Message,
        "admin" => Action::Admin,
        "buy" => Action::Buy,
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                format!(
                    "Invalid action: {}. Expected: read, write, execute, delete, message, admin, buy",
                    input.action
                ),
            ));
        }
    };

    if exceeds_field_size(&input.resource, &input.reason) {
        return Err((
            StatusCode::BAD_REQUEST,
            "Capability request exceeds maximum field size".to_string(),
        ));
    }

    if !is_supported_resource_scheme(&input.resource) {
        return Err((
            StatusCode::BAD_REQUEST,
            "Unsupported resource scheme. Allowed: elastos://, localhost://".to_string(),
        ));
    }
    reject_localhost_user_area_root(&input.resource)
        .map_err(|message| (StatusCode::FORBIDDEN, message))?;

    // A launch name is the Runtime's own to answer, at once, for the program
    // of a content launch. It is never a request for the shell, from anyone.
    let resource = canonicalize_resource_uri(&input.resource);
    let target = request_target(&resource);
    if target == RequestTarget::Launch {
        return Err((
            StatusCode::NOT_FOUND,
            "no content launch binds this name".to_string(),
        ));
    }

    let denial = match target {
        RequestTarget::BrowserInternet => Some(BROWSER_INTERNET_DENIAL),
        RequestTarget::OpenedArchive => Some(OPENED_ARCHIVE_DENIAL),
        _ => None,
    };
    if let Some(denial) = denial {
        return Ok(Json(RequestCapabilityOutput {
            status: "denied".into(),
            request_id: None,
            token: None,
            reason: Some(denial.into()),
        }));
    }
    if is_system_only_backend_resource(&resource) {
        return Ok(Json(RequestCapabilityOutput {
            status: "denied".to_string(),
            request_id: None,
            token: None,
            reason: Some(
                "system backends are not app capabilities; use elastos://content".to_string(),
            ),
        }));
    }

    if let Err(reason) = ensure_generic_wallet_capability(&resource, action) {
        return Ok(Json(RequestCapabilityOutput {
            status: "denied".to_string(),
            request_id: None,
            token: None,
            reason: Some(reason),
        }));
    }

    let resource = match elastos_common::localhost::canonical_resource_name(&input.resource) {
        Ok(resource) => ResourceId::new(resource),
        Err(reason) => {
            return Ok(Json(RequestCapabilityOutput {
                status: "denied".to_string(),
                request_id: None,
                token: None,
                reason: Some(reason.to_string()),
            }));
        }
    };
    // This session is not a person's app, nor one of Home's own.
    if let Some(reason) = crate::principal_did::why_it_cannot_ask(resource.as_str(), action, None)
        .or_else(|| only_for_homes_own_app(resource.as_str()))
    {
        return Ok(Json(RequestCapabilityOutput {
            status: "denied".to_string(),
            request_id: None,
            token: None,
            reason: Some(reason.to_string()),
        }));
    }

    // For now, all requests go to pending (no auto-grant policy yet)
    // Future: check if session already has this capability, or if policy allows auto-grant

    let request = create_request_retiring(
        &state.pending_store,
        &state.capability_manager,
        state.host_state.as_deref(),
        session.id.clone(),
        resource,
        action,
        input.reason,
    )
    .await;

    // The store says why it has no room for a request. No person said no to it.
    if let RequestStatus::Denied { reason, .. } = request.status {
        return Ok(Json(RequestCapabilityOutput {
            status: "unavailable".to_string(),
            request_id: None,
            token: None,
            reason: Some(reason),
        }));
    }

    Ok(Json(RequestCapabilityOutput {
        status: "pending".to_string(),
        request_id: Some(request.id.to_string()),
        token: None,
        reason: None,
    }))
}

/// Whether a request names more than the store keeps for one. The store keeps
/// Home's own spelling of the name, which can be the longer one.
pub(crate) fn exceeds_field_size(resource: &str, reason: &str) -> bool {
    canonicalize_resource_uri(resource).len() > MAX_CAPABILITY_RESOURCE_BYTES
        || reason.len() > MAX_CAPABILITY_REASON_BYTES
}

/// The recorded reason of a request that is taken back while its app goes on.
pub(crate) const NO_LONGER_WAITING: &str = "the app no longer waits for an answer";

/// What became of a request that its asker takes back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CancelPendingOutcome {
    Cancelled,
    /// The owner said yes at that moment. The right is revoked.
    RevokedGrant,
    AlreadyTerminal,
    NotFound,
}

/// Takes one request back for `reason`. Nobody receives an answer to it any
/// more, so a right that was given meanwhile is revoked. When that cannot be
/// saved, this process still refuses the right, and its record stays, so the
/// owner sees it and can take it back again.
pub(crate) async fn cancel_pending_request(
    store: &PendingRequestStore,
    manager: &CapabilityManager,
    request_id: &str,
    reason: &str,
) -> std::io::Result<CancelPendingOutcome> {
    let denied = store.deny_request_by(request_id, reason, Settler::Runtime);
    if denied.await.is_ok() {
        return Ok(CancelPendingOutcome::Cancelled);
    }
    let Some(request) = store.get_request(request_id).await else {
        return Ok(CancelPendingOutcome::NotFound);
    };
    let Some(token) = request.granted_token() else {
        return Ok(CancelPendingOutcome::AlreadyTerminal);
    };
    manager.revoke(*token.id(), reason).await?;
    let revoked = store.revoke_request_by(request_id, reason, Settler::Runtime);
    revoked.await;
    Ok(CancelPendingOutcome::RevokedGrant)
}

/// DELETE /api/capability/request/:id
///
/// The program behind this session no longer waits for this request. A locked
/// Home does this too: it gives nothing away.
pub async fn cancel_request(
    State(state): State<CapabilityState>,
    Extension(session): Extension<Session>,
    Path(request_id): Path<String>,
) -> Result<StatusCode, (StatusCode, String)> {
    let (store, manager) = (&state.pending_store, &state.capability_manager);
    if let Some(request) = store.get_request(&request_id).await {
        if request.session_id != session.id {
            return Err((
                StatusCode::FORBIDDEN,
                "Cannot cancel another session's request".to_string(),
            ));
        }
    }
    match cancel_pending_request(store, manager, &request_id, NO_LONGER_WAITING).await {
        Ok(CancelPendingOutcome::Cancelled | CancelPendingOutcome::RevokedGrant) => {
            Ok(StatusCode::NO_CONTENT)
        }
        Ok(CancelPendingOutcome::AlreadyTerminal) => Err((
            StatusCode::CONFLICT,
            "Capability request is no longer pending".to_string(),
        )),
        Ok(CancelPendingOutcome::NotFound) => Err((
            StatusCode::NOT_FOUND,
            "Capability request not found".to_string(),
        )),
        Err(error) => Err(not_saved(error)),
    }
}

/// The answer to a program whose request was taken back when a yes to it is
/// revoked, but not saved. The record of it stays, so another try saves it.
fn not_saved(error: std::io::Error) -> (StatusCode, String) {
    tracing::error!(%error, "a permission that was taken back is revoked, but not saved");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Revocation could not be saved".to_string(),
    )
}

/// DELETE /api/capability/request
///
/// The program behind this session ends, so nobody waits for its open
/// questions any more. They leave the owner's Inbox as refused. One that the
/// owner answers at this moment gives nothing. Those answered before stay as
/// they are. A locked Home does this too: it gives nothing away.
///
/// The answer is a failure for as long as one revocation is not saved.
pub async fn take_back_requests(
    State(state): State<CapabilityState>,
    Extension(session): Extension<Session>,
) -> Result<StatusCode, (StatusCode, String)> {
    let (store, manager) = (&state.pending_store, &state.capability_manager);
    let mut answer = Ok(StatusCode::NO_CONTENT);
    for request in store.list_requests().await {
        // A right that is revoked while its record says granted is one that an
        // earlier try could not save.
        let open = match request.granted_token() {
            Some(token) => state.capability_store.is_token_revoked(token.id()).await,
            None => request.is_pending(),
        };
        if request.session_id != session.id || !open {
            continue;
        }
        let id = request.id.as_str();
        let ended = cancel_pending_request(store, manager, id, "the app has ended");
        if let Err(error) = ended.await {
            answer = Err(not_saved(error));
        }
    }
    answer
}

// === Request Status ===

#[derive(Debug, Serialize)]
pub struct RequestStatusOutput {
    /// Status: "pending", "granted", "denied", or "expired"
    pub status: String,
    /// The id of the grant (if granted). It says nothing itself, so what limits
    /// the grant is beside it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_uses: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
    /// Reason (if denied)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// GET /api/capability/request/:id
///
/// Check the status of a capability request. Whoever looks is there and waits,
/// so the time of an open request begins anew with each look.
pub async fn request_status(
    State(state): State<CapabilityState>,
    Extension(session): Extension<Session>,
    Path(request_id): Path<String>,
) -> Result<Json<RequestStatusOutput>, (StatusCode, String)> {
    let request = state
        .pending_store
        .get_request(&request_id)
        .await
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                format!("Request not found: {}", request_id),
            )
        })?;

    // Verify the request belongs to this session
    if request.session_id != session.id {
        return Err((
            StatusCode::FORBIDDEN,
            "Cannot access another session's request".to_string(),
        ));
    }

    // Only a request that nobody answered expires. An answer stays the answer.
    let status = match &request.status {
        RequestStatus::Pending if request.is_expired() => &RequestStatus::Expired,
        status => status,
    };
    match status {
        RequestStatus::Pending => {
            state.pending_store.asker_is_there(&request_id).await;
            Ok(Json(RequestStatusOutput {
                status: "pending".to_string(),
                token: None,
                max_uses: None,
                expires_at_ms: None,
                reason: None,
            }))
        }
        RequestStatus::Granted { token, .. } => Ok(Json(RequestStatusOutput {
            status: "granted".to_string(),
            token: Some(crate::app_grant_id::id_for_app(token).unwrap_or_default()),
            max_uses: token.constraints().max_uses(),
            expires_at_ms: token
                .expiry()
                .map(|expiry| expiry.unix_secs.saturating_mul(1_000)),
            reason: None,
        })),
        RequestStatus::Denied { reason, .. } => Ok(Json(RequestStatusOutput {
            status: "denied".to_string(),
            token: None,
            max_uses: None,
            expires_at_ms: None,
            reason: Some(reason.clone()),
        })),
        RequestStatus::Expired => Ok(Json(RequestStatusOutput {
            status: "expired".to_string(),
            token: None,
            max_uses: None,
            expires_at_ms: None,
            reason: Some(say!("server.request_timed_out").to_string()),
        })),
    }
}

// === List Pending (Shell Only) ===

#[derive(Debug, Serialize)]
pub struct PendingRequestOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub principal_did: Option<String>,
    pub request_id: String,
    pub session_id: String,
    pub resource: String,
    pub action: String,
    pub reason: String,
    pub requested_at: u64,
    pub expires_at: u64,
    /// The app went on. It gets the answer when it asks again.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub stands: bool,
    #[serde(flatten)]
    pub(crate) asking: crate::runtime::AskingApp,
}

#[derive(Debug, Serialize)]
pub struct ListPendingOutput {
    pub requests: Vec<PendingRequestOutput>,
}

/// GET /api/capability/pending
///
/// List all pending capability requests (shell only).
pub async fn list_pending(
    State(state): State<CapabilityState>,
    Extension(_session): Extension<Session>, // Shell check done by middleware
    runtime: Option<Extension<Arc<crate::runtime::Runtime>>>,
) -> Json<ListPendingOutput> {
    let mut requests = Vec::new();
    for r in state.pending_store.list_pending().await {
        let asking = match &runtime {
            Some(runtime) => {
                let (session, resource) = (r.session_id.to_string(), r.resource.to_string());
                runtime.asking_app(&session, &resource).await
            }
            None => Default::default(),
        };
        requests.push(PendingRequestOutput {
            asking,
            principal_did: r.principal_did,
            request_id: r.id.to_string(),
            session_id: r.session_id.to_string(),
            resource: r.resource.to_string(),
            action: r.action.to_string(),
            reason: r.reason,
            requested_at: r.requested_at.unix_secs,
            expires_at: r.expires_at.unix_secs,
            stands: r.stands,
        });
    }

    Json(ListPendingOutput { requests })
}

// === Grant Request (Shell Only) ===

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantRequestInput {
    /// Request ID to grant
    pub request_id: String,
    /// Duration: "once" or "session"
    #[serde(default = "default_duration")]
    pub duration: String,
    /// Shell's rationale for granting (passed to PolicyEvaluator audit)
    #[serde(default)]
    pub rationale: Option<String>,
}

fn default_duration() -> String {
    "session".to_string()
}

#[derive(Debug, Serialize)]
pub struct GrantRequestOutput {
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// POST /api/capability/grant
///
/// Grant a pending capability request (shell only).
pub async fn grant_request(
    State(state): State<CapabilityState>,
    Extension(_session): Extension<Session>, // Shell check done by middleware
    Json(input): Json<GrantRequestInput>,
) -> Result<Json<GrantRequestOutput>, (StatusCode, String)> {
    // Parse duration
    let duration: GrantDuration = input
        .duration
        .parse()
        .map_err(|e: String| (StatusCode::BAD_REQUEST, e))?;

    // Get the pending request
    let request = state
        .pending_store
        .get_request(&input.request_id)
        .await
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                format!("Request not found: {}", input.request_id),
            )
        })?;

    if !request.is_pending() {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("Request {} is not pending", input.request_id),
        ));
    }

    // Policy evaluation (observational)
    let rationale = input.rationale.as_deref().unwrap_or("Shell auto-grant");
    let _decision = state
        .policy_evaluator
        .evaluate(&request, PolicyOutcome::Grant, rationale);

    // Create the capability token
    let constraints = match duration {
        GrantDuration::Once => TokenConstraints::new(0, false, None, Some(1)),
        GrantDuration::Session => TokenConstraints::default(),
    };

    // Use session ID as capsule ID for now
    let token = state
        .capability_manager
        .issue_for_principal_did(
            &request.session_id.to_string(),
            request.principal_did.clone(),
            request.resource.clone(),
            request.action,
            constraints,
            None, // A shell grant has no unix expiry. It stays until revoke.
        )
        // The request still waits, so the person can say yes again.
        .map_err(|_| {
            let why = "nobody could sign the permission; try again".to_string();
            (StatusCode::SERVICE_UNAVAILABLE, why)
        })?;

    // Mark request as granted
    if let Err(error) = state
        .pending_store
        .grant_request(&input.request_id, token.clone(), duration)
        .await
    {
        let _ = state
            .capability_manager
            .revoke(*token.id(), "the grant was not stored")
            .await;
        return Err((StatusCode::INTERNAL_SERVER_ERROR, error));
    }

    Ok(Json(GrantRequestOutput {
        success: true,
        token: Some(crate::app_grant_id::id_for_app(&token).unwrap_or_default()),
        error: None,
    }))
}

// === Deny Request (Shell Only) ===

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DenyRequestInput {
    /// Request ID to deny
    pub request_id: String,
    /// Reason for denial (optional)
    pub reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct DenyRequestOutput {
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// POST /api/capability/deny
///
/// Deny a pending capability request (shell only).
pub async fn deny_request(
    State(state): State<CapabilityState>,
    Extension(_session): Extension<Session>, // Shell check done by middleware
    Json(input): Json<DenyRequestInput>,
) -> Result<Json<DenyRequestOutput>, (StatusCode, String)> {
    let reason = input.reason.unwrap_or_else(|| "Denied by user".to_string());

    // Policy evaluation (observational)
    if let Some(request) = state.pending_store.get_request(&input.request_id).await {
        let _decision = state
            .policy_evaluator
            .evaluate(&request, PolicyOutcome::Deny, &reason);
    }

    state
        .pending_store
        .deny_request_by(&input.request_id, &reason, Settler::Shell)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;

    Ok(Json(DenyRequestOutput {
        success: true,
        error: None,
    }))
}

// === List Capabilities ===

#[derive(Debug, Serialize)]
pub struct CapabilityOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub principal_did: Option<String>,
    pub request_id: String,
    /// The grant's session. Only the `all_sessions_live` view names it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub resource: String,
    pub action: String,
    pub duration: String,
    pub granted_at: u64,
}

#[derive(Debug, Serialize)]
pub struct ListCapabilitiesOutput {
    /// `all_sessions_live` on the scoped view; absent on the default view.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<&'static str>,
    pub capabilities: Vec<CapabilityOutput>,
}

/// The one `?scope=` value: live grants across every session, shell only.
const LIVE_SCOPE: &str = "all_sessions_live";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListCapabilitiesQuery {
    pub scope: Option<String>,
}

fn capability_output(
    r: &PendingCapabilityRequest,
    session_id: Option<String>,
) -> Option<CapabilityOutput> {
    let RequestStatus::Granted { duration, .. } = &r.status else {
        return None;
    };
    Some(CapabilityOutput {
        // Whose grant it is, is for the shell's view only, as the session is.
        principal_did: r.principal_did.clone().filter(|_| session_id.is_some()),
        request_id: r.id.to_string(),
        session_id,
        resource: r.resource.to_string(),
        action: r.action.to_string(),
        duration: duration.to_string(),
        granted_at: r.requested_at.unix_secs, // Use requested_at as proxy for granted_at
    })
}

/// True when a live v2 guest for `session_id` still holds `token` in its
/// GrantBook (spent uses included). Listing and retirement share this helper
/// so a spent once grant that still backs an image or open stream stays live
/// to the person until nothing a live guest holds still uses it.
async fn guest_still_holds(
    guests: Option<&elastos_compute::providers::HostState>,
    session_id: &str,
    token: &elastos_runtime::capability::CapabilityToken,
) -> bool {
    let Some(guests) = guests else {
        return false;
    };
    let Ok(encoded) = crate::app_grant_id::id_for_app(token) else {
        return false;
    };
    guests.guest_holds_grant(&elastos_common::CapsuleId::new(session_id), &encoded)
}

/// A granted record whose token could still validate for this record's
/// session, by the Runtime's read-only rule
/// (`CapabilityManager::can_still_validate_for_principal`), or that a live guest
/// still holds. The record's action and resource are not compared with the
/// token's: a path may mint a token that names a narrower action or resource
/// than its record, as the Browser operator does. A spent grant still grants
/// nothing new.
async fn is_live(
    manager: &CapabilityManager,
    guests: Option<&elastos_compute::providers::HostState>,
    r: &PendingCapabilityRequest,
) -> bool {
    match r.granted_token() {
        Some(token) => {
            manager
                .can_still_validate_for_principal(
                    token,
                    r.session_id.as_str(),
                    r.principal_did.as_deref(),
                )
                .await
                || guest_still_holds(guests, r.session_id.as_str(), token).await
        }
        None => false,
    }
}

/// The one way a server path creates a pending request: retire dead grants,
/// then create. `POST /api/capability/request`, the resource bridge and
/// Browser operator admission each call it with their own store and manager.
///
/// A repeated plan submit keeps the earlier pending card, and only in a build
/// that has agents. Every other resource, and a default build, always receives
/// a new request. The Browser operator stores its record under that request
/// id, so a reused id would replace the record the operator already holds.
pub async fn create_request_retiring(
    store: &PendingRequestStore,
    manager: &CapabilityManager,
    guests: Option<&elastos_compute::providers::HostState>,
    session_id: SessionId,
    resource: ResourceId,
    action: Action,
    reason: String,
) -> PendingCapabilityRequest {
    let caller = (session_id, None);
    create_request_retiring_as(store, manager, guests, caller, resource, action, reason).await
}

pub(crate) async fn create_request_retiring_as(
    store: &PendingRequestStore,
    manager: &CapabilityManager,
    guests: Option<&elastos_compute::providers::HostState>,
    (session_id, principal_did): (SessionId, Option<String>),
    resource: ResourceId,
    action: Action,
    reason: String,
) -> PendingCapabilityRequest {
    retire_dead_grants(store, manager, guests, store.list_requests().await).await;
    if plan_submit_reuses_its_card(&resource) {
        if let Some(existing) = store.list_requests().await.into_iter().find(|request| {
            request.is_pending()
                && request.principal_did == principal_did
                && request.session_id.as_str() == session_id.as_str()
                && request.action == action
                && plan_submit_reuses_its_card(&request.resource)
        }) {
            return existing;
        }
    }
    let request =
        store.create_request_with_context(session_id, principal_did, resource, action, reason);
    request.await
}

/// One plan submit keeps one live card. A denied or expired row is not
/// pending, so the next submit is new. Any other ask is a new request.
pub(crate) fn plan_submit_reuses_its_card(resource: &ResourceId) -> bool {
    crate::agents::build_allows()
        && elastos_common::localhost::canonicalize_resource_uri(resource.as_str())
            == "localhost://inspect/submit_agent_plan"
}

/// At capacity, settle each granted record whose token can no longer
/// validate at all (`CapabilityManager::can_still_validate`) and that no live
/// guest still holds, as denied by the Runtime, so the store's capacity
/// cleanup can reclaim it. A spent once grant that still backs a presented
/// image or open stream is left alone. Below capacity nothing changes. That
/// cleanup drops only records older than one second, so a grant spent in the
/// same second as the next request is retired but still holds its slot until
/// the second turns.
///
/// A withdrawal that could not be saved is dead in this process only, and its
/// record is where the person tries again. One save writes every withdrawal of
/// this process, so it comes first, and without it every record stays.
pub(crate) async fn retire_dead_grants(
    store: &PendingRequestStore,
    manager: &CapabilityManager,
    guests: Option<&elastos_compute::providers::HostState>,
    held: Vec<PendingCapabilityRequest>,
) {
    if held.len() < MAX_PENDING_REQUESTS {
        return;
    }
    let reason = "grant can no longer validate";
    let mut dead = Vec::new();
    for r in &held {
        let Some(token) = r.granted_token() else {
            continue;
        };
        if !manager.can_still_validate(token).await
            && !guest_still_holds(guests, r.session_id.as_str(), token).await
        {
            dead.push((r.id.as_str(), *token.id()));
        }
    }
    let Some((_, first)) = dead.first() else {
        return;
    };
    if let Err(error) = manager.revoke(*first, reason).await {
        tracing::warn!(%error, "grants that ended stay on record until they are saved");
        return;
    }
    for (id, _) in dead {
        store.revoke_request_by(id, reason, Settler::Runtime).await;
    }
}

/// Every session's live grants, sorted by session then request id.
async fn live_capabilities(state: &CapabilityState) -> ListCapabilitiesOutput {
    let mut live = Vec::new();
    let guests = state.host_state.as_deref();
    for r in state.pending_store.list_requests().await {
        if is_live(&state.capability_manager, guests, &r).await {
            live.push(r);
        }
    }
    live.sort_by(|a, b| {
        let key = |r: &PendingCapabilityRequest| (r.session_id.to_string(), r.id.to_string());
        key(a).cmp(&key(b))
    });
    let capabilities = live
        .iter()
        .filter_map(|r| capability_output(r, Some(r.session_id.to_string())))
        .collect();
    ListCapabilitiesOutput {
        scope: Some(LIVE_SCOPE),
        capabilities,
    }
}

/// One session's granted requests, projected from the Runtime's global list.
pub(crate) async fn session_granted(
    store: &PendingRequestStore,
    session_id: &str,
) -> Vec<PendingCapabilityRequest> {
    let held = store.list_requests().await.into_iter();
    held.filter(|r| r.is_granted() && r.session_id.to_string() == session_id)
        .collect()
}

/// GET /api/capability/list
///
/// List active capabilities for the current session. `?scope=all_sessions_live`
/// lists live grants across every session, for a shell session only.
pub async fn list_capabilities(
    State(state): State<CapabilityState>,
    Extension(session): Extension<Session>,
    Query(query): Query<ListCapabilitiesQuery>,
) -> Result<Json<ListCapabilitiesOutput>, (StatusCode, String)> {
    if let Some(scope) = query.scope {
        if scope != LIVE_SCOPE {
            let reason = format!("unknown capability list scope: {scope}");
            return Err((StatusCode::BAD_REQUEST, reason));
        }
        if !session.is_shell() {
            let reason = "This endpoint requires shell privileges".to_string();
            return Err((StatusCode::FORBIDDEN, reason));
        }
        return Ok(Json(live_capabilities(&state).await));
    }
    // Get granted requests for this session
    let session_id = session.id.to_string();
    let granted_requests = session_granted(&state.pending_store, &session_id).await;

    let capabilities = granted_requests
        .iter()
        .filter_map(|r| capability_output(r, None))
        .collect();

    Ok(Json(ListCapabilitiesOutput {
        scope: None,
        capabilities,
    }))
}

// === What Running Apps May Do (Shell Only) ===

#[derive(Debug, Serialize)]
pub struct AppRightOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub principal_did: Option<String>,
    pub request_id: String,
    pub session_id: String,
    pub resource: String,
    pub action: String,
    pub reason: String,
    pub duration: String,
    pub granted_at: u64,
    #[serde(flatten)]
    pub(crate) asking: crate::runtime::AskingApp,
}

#[derive(Debug, Serialize)]
pub struct AppRightsOutput {
    pub rights: Vec<AppRightOutput>,
}

/// GET /api/capability/apps
///
/// The live grants of every session, each with the app that holds it, so that
/// Home can show them to the person they belong to (shell only).
pub async fn app_rights(
    State(state): State<CapabilityState>,
    Extension(_session): Extension<Session>, // Shell check done by middleware
    runtime: Option<Extension<Arc<crate::runtime::Runtime>>>,
) -> Json<AppRightsOutput> {
    let guests = state.host_state.as_deref();
    let mut rights = Vec::new();
    for r in state.pending_store.list_requests().await {
        let RequestStatus::Granted { duration, .. } = &r.status else {
            continue;
        };
        if !is_live(&state.capability_manager, guests, &r).await {
            continue;
        }
        let asking = match &runtime {
            Some(runtime) => {
                let (session, resource) = (r.session_id.as_str(), r.resource.as_str());
                runtime.asking_app(session, resource).await
            }
            None => Default::default(),
        };
        // The right to a file that a person gave to be changed says so.
        let changes = match (&runtime, r.action) {
            (Some(runtime), Action::Read) => {
                let (session, resource) = (r.session_id.as_str(), r.resource.as_str());
                runtime.changes_file(session, resource).await
            }
            _ => false,
        };
        let action = if changes { Action::Write } else { r.action };
        rights.push(AppRightOutput {
            asking,
            principal_did: r.principal_did.clone(),
            request_id: r.id.to_string(),
            session_id: r.session_id.to_string(),
            resource: r.resource.to_string(),
            action: action.to_string(),
            reason: r.reason.clone(),
            duration: duration.to_string(),
            granted_at: r.requested_at.unix_secs,
        });
    }
    rights.sort_by(|a, b| (&a.session_id, &a.request_id).cmp(&(&b.session_id, &b.request_id)));
    Json(AppRightsOutput { rights })
}

// === Session Request Records (Shell Only) ===

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRequestsQuery {
    pub session: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct RequestRecordOutput {
    pub request_id: String,
    pub session_id: String,
    pub resource: String,
    pub action: String,
    pub reason: String,
    /// `pending`, `granted`, `denied` (a revoked grant reads `denied`) or `expired`.
    pub status: &'static str,
    /// `shell` or `runtime` on a denied record, null otherwise: the core
    /// records no settler for a pending, granted or expired record.
    pub settled_by: Option<&'static str>,
}

#[derive(Debug, Serialize)]
pub struct SessionRequestsOutput {
    pub requests: Vec<RequestRecordOutput>,
}

fn request_record(r: &PendingCapabilityRequest) -> RequestRecordOutput {
    let (status, settled_by) = match &r.status {
        RequestStatus::Pending => ("pending", None),
        RequestStatus::Granted { .. } => ("granted", None),
        RequestStatus::Denied { settled_by, .. } => match settled_by {
            Settler::Shell => ("denied", Some("shell")),
            Settler::Runtime => ("denied", Some("runtime")),
        },
        // The core records no settler for `Expired`: the store's cleanup
        // writes it, and so does a shell grant on a past-deadline request.
        RequestStatus::Expired => ("expired", None),
    };
    RequestRecordOutput {
        request_id: r.id.to_string(),
        session_id: r.session_id.to_string(),
        resource: r.resource.to_string(),
        action: r.action.to_string(),
        reason: r.reason.clone(),
        status,
        settled_by,
    }
}

/// GET /api/capability/requests?session=
///
/// The request records the store still holds for one session, sorted by
/// request id (shell only). The store drops resolved records by age and
/// under load, so this is not a full history.
pub async fn session_requests(
    State(state): State<CapabilityState>,
    Extension(_session): Extension<Session>, // Shell check done by middleware
    Query(query): Query<SessionRequestsQuery>,
) -> Result<Json<SessionRequestsOutput>, (StatusCode, String)> {
    let Some(session) = query.session.filter(|session| !session.is_empty()) else {
        let reason = "requests need a session".to_string();
        return Err((StatusCode::BAD_REQUEST, reason));
    };
    let held = state.pending_store.list_requests().await.into_iter();
    let mut held: Vec<_> = held.filter(|r| r.session_id.as_str() == session).collect();
    held.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
    let requests = held.iter().map(request_record).collect();
    Ok(Json(SessionRequestsOutput { requests }))
}

// === Revoke Capability (Shell Only) ===

#[derive(Debug, Serialize)]
pub struct RevokeCapabilityOutput {
    pub success: bool,
    pub revoked_request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// DELETE /api/capability/:id
///
/// Revoke a specific capability by request ID (shell only).
pub async fn revoke_capability(
    State(state): State<CapabilityState>,
    Extension(_session): Extension<Session>, // Shell check done by middleware
    Path(request_id): Path<String>,
) -> Result<Json<RevokeCapabilityOutput>, (StatusCode, String)> {
    // Get the request to find the token
    let request = state
        .pending_store
        .get_request(&request_id)
        .await
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                format!("Capability request not found: {}", request_id),
            )
        })?;

    // Check if it was granted
    match &request.status {
        elastos_runtime::capability::RequestStatus::Granted { token, .. } => {
            // The guest hears the revoke before a failed save is the answer.
            tell_v2_grant_revoked(
                state.host_state.as_deref(),
                state.v2_guests.as_deref(),
                request.session_id.as_str(),
                token,
            )
            .await;
            // The token is dead in this process from here on. The request is
            // marked only once that is saved, so another try saves it again.
            state
                .capability_manager
                .revoke(*token.id(), "Revoked by user via API")
                .await
                .map_err(|error| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("Revocation could not be saved: {error}"),
                    )
                })?;
            state
                .pending_store
                .revoke_request_by(&request_id, "Revoked by user", Settler::Shell)
                .await;

            Ok(Json(RevokeCapabilityOutput {
                success: true,
                revoked_request_id: request_id,
                error: None,
            }))
        }
        _ => Err((
            StatusCode::BAD_REQUEST,
            format!("Capability {} was not granted", request_id),
        )),
    }
}

// === Revoke All Capabilities (Shell Only) ===

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevokeAllInput {
    /// Reason for revoking all capabilities
    #[serde(default = "default_revoke_reason")]
    pub reason: String,
}

fn default_revoke_reason() -> String {
    "Revoked all by user".to_string()
}

#[derive(Debug, Serialize)]
pub struct RevokeAllOutput {
    pub success: bool,
    pub new_epoch: u64,
    pub reason: String,
}

/// POST /api/capability/revoke-all
///
/// Revoke all capabilities by advancing the epoch (shell only).
/// All tokens with epoch < new_epoch will be rejected.
pub async fn revoke_all_capabilities(
    State(state): State<CapabilityState>,
    Extension(_session): Extension<Session>, // Shell check done by middleware
    runtime: Option<Extension<Arc<crate::runtime::Runtime>>>,
    Json(input): Json<RevokeAllInput>,
) -> Result<Json<RevokeAllOutput>, (StatusCode, String)> {
    // No app gets back what it had because of an answer given before. First, so
    // that a right given meanwhile ends with the epoch or finds no answer.
    if let Some(Extension(runtime)) = &runtime {
        runtime.forget_kept_answers();
    }
    let held = state.pending_store.list_requests().await;
    let new_epoch = state
        .capability_manager
        .revoke_all(&input.reason)
        .map_err(revoke_all_error)?;

    // Mark all granted requests as revoked
    state.pending_store.revoke_all_granted().await;
    for request in &held {
        let RequestStatus::Granted { token, .. } = &request.status else {
            continue;
        };
        tell_v2_grant_revoked(
            state.host_state.as_deref(),
            state.v2_guests.as_deref(),
            request.session_id.as_str(),
            token,
        )
        .await;
    }
    // The snapshot above misses a grant recorded after it was taken. The sweep
    // revokes every grant a live v2 guest holds now, including that one.
    if let Some(host_state) = state.host_state.as_deref() {
        host_state.revoke_all();
    }

    Ok(Json(RevokeAllOutput {
        success: true,
        new_epoch,
        reason: input.reason,
    }))
}

fn revoke_all_error(error: std::io::Error) -> (StatusCode, String) {
    use std::io::ErrorKind;
    let message = match error.kind() {
        ErrorKind::WouldBlock => {
            say!("server.the_capability_store_is_busy_try_revoking_all").into()
        }
        ErrorKind::Unsupported => {
            return (
                StatusCode::NOT_IMPLEMENTED,
                say!("server.this_platform_cannot_safely_save_a_revocation").into(),
            )
        }
        ErrorKind::InvalidData => {
            format!(say!("server.cannot_revoke_all_grants_error"), error = error)
        }
        _ => say!("server.home_could_not_save_the_revocation_epoch").into(),
    };
    (StatusCode::SERVICE_UNAVAILABLE, message)
}

// === Session Info ===

#[derive(Debug, Serialize)]
pub struct SessionInfoOutput {
    pub session_id: String,
    pub session_type: String,
    pub vm_id: Option<String>,
    pub capabilities_count: usize,
    pub created_at: u64,
    pub last_active: u64,
}

/// GET /api/session
///
/// Get information about the current session.
pub async fn session_info(
    State(state): State<CapabilityState>,
    Extension(session): Extension<Session>,
) -> Json<SessionInfoOutput> {
    let session_id = session.id.to_string();
    let capabilities_count = session_granted(&state.pending_store, &session_id)
        .await
        .len();

    Json(SessionInfoOutput {
        session_id,
        session_type: session.session_type.to_string(),
        vm_id: session.vm_id.clone(),
        capabilities_count,
        created_at: session.created_at.unix_secs,
        last_active: session.last_active.unix_secs,
    })
}

// === Audit Log API (Shell Only) ===

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditLogQuery {
    /// Maximum number of events to return (default: 100, max: 1000)
    #[serde(default = "default_audit_limit")]
    pub limit: usize,
    /// Filter by event type (e.g., "capability_grant", "capability_revoke")
    #[serde(rename = "type")]
    pub event_type: Option<String>,
}

fn default_audit_limit() -> usize {
    100
}

#[derive(Debug, Serialize)]
pub struct AuditLogOutput {
    /// List of audit events (newest first)
    pub events: Vec<elastos_runtime::primitives::audit::AuditEvent>,
    /// Total events in memory buffer
    pub total_in_memory: usize,
    /// Current epoch
    pub current_epoch: u64,
}

/// GET /api/audit
///
/// Get recent audit log events (shell only).
/// Query params:
/// - limit: Max events to return (default 100, max 1000)
/// - type: Filter by event type (e.g., "capability_grant")
pub async fn get_audit_log(
    State(state): State<CapabilityState>,
    Extension(_session): Extension<Session>, // Shell check done by middleware
    Query(query): Query<AuditLogQuery>,
) -> Json<AuditLogOutput> {
    let limit = query.limit.min(1000);
    let audit_log = state.capability_manager.audit_log();

    let events = if let Some(ref event_type) = query.event_type {
        audit_log.recent_events_filtered(limit, Some(event_type))
    } else {
        audit_log.recent_events(limit)
    };

    Json(AuditLogOutput {
        events,
        total_in_memory: audit_log.event_count(),
        current_epoch: state.capability_manager.current_epoch(),
    })
}

/// Available audit event types for filtering
#[derive(Debug, Serialize)]
pub struct AuditEventTypesOutput {
    pub event_types: Vec<&'static str>,
}

/// GET /api/audit/types
///
/// List available audit event types for filtering.
pub async fn get_audit_event_types(
    Extension(_session): Extension<Session>,
) -> Json<AuditEventTypesOutput> {
    Json(AuditEventTypesOutput {
        event_types: vec![
            "runtime_start",
            "runtime_stop",
            "capsule_launch",
            "capsule_stop",
            "capability_grant",
            "capability_revoke",
            "capability_use",
            "capability_requested",
            "capability_denied",
            "content_fetch",
            "auth_attempt",
            "epoch_advance",
            "config_change",
            "security_warning",
            "session_created",
            "session_destroyed",
            "policy_proposal",
            "policy_decision_made",
            "policy_divergence",
            "custom",
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn capability_route_refuses_user_area_roots_before_pending() {
        let state = test_state();
        for area in ["Users", "UsersAI"] {
            for suffix in [
                "",
                "/",
                "/.",
                "/./",
                "//.",
                "/./.",
                "/x/..",
                "/self/..",
                "/ /",
                "/\t/",
                "/\u{a0}/",
                "// /",
                "/. /",
                "/.\t/",
                "/.\u{a0}/",
                "//.\u{a0}/",
                "/.\u{3000}/",
                "/.\u{2028}/",
                "//. /",
                "/. //",
            ] {
                let resource = format!("localhost://{area}{suffix}");
                let error = request_capability(
                    State(state.clone()),
                    Extension(Session::new_capsule("test-app".into())),
                    Json(RequestCapabilityInput {
                        resource: resource.clone(),
                        action: "read".into(),
                        reason: "fixture".into(),
                    }),
                )
                .await
                .expect_err(&resource);
                assert_eq!(error.0, StatusCode::FORBIDDEN, "{resource}");
                assert_eq!(
                    error.1,
                    if suffix.ends_with("/..") {
                        "localhost paths cannot contain .."
                    } else {
                        "Capsules cannot access a localhost user area root"
                    },
                    "{resource}"
                );
                assert!(
                    state.pending_store.list_pending().await.is_empty(),
                    "{resource}"
                );
            }
        }
    }

    /// Nobody could answer it: a session of this call is not a person's app.
    #[tokio::test]
    async fn this_call_cannot_ask_who_the_person_is() {
        let nobody = "this app runs for nobody with a public identity";
        let exact = "a right that is only about the person is asked by its exact name and action";
        let mut asked = vec![
            (
                "localhost://people/self/identity".to_string(),
                "read",
                nobody,
            ),
            ("elastos://people/self/identity".to_string(), "read", nobody),
            (
                "localhost://people/self/identity".to_string(),
                "write",
                exact,
            ),
        ];
        asked.extend(
            crate::principal_did::odd_spellings()
                .into_iter()
                .map(|odd| {
                    // A name that no app may write at all is refused as such.
                    let spelled = elastos_common::localhost::canonical_resource_name(&odd);
                    let reason = spelled.err().unwrap_or(exact);
                    (odd, "read", reason)
                }),
        );
        for (resource, action, reason) in asked {
            let state = test_state();
            let answer = request_capability(
                State(state.clone()),
                Extension(Session::new_capsule("test-app".into())),
                Json(RequestCapabilityInput {
                    resource: resource.clone(),
                    action: action.into(),
                    reason: "fixture".into(),
                }),
            )
            .await;
            match answer {
                Ok(Json(answer)) => {
                    assert_eq!(answer.status, "denied", "{resource}");
                    assert_eq!(answer.reason.as_deref(), Some(reason), "{resource}");
                    assert!(answer.request_id.is_none() && answer.token.is_none());
                }
                // A star over everything also covers people's folders.
                Err((status, why)) => {
                    assert_eq!(status, StatusCode::FORBIDDEN, "{resource}");
                    assert!(
                        why.contains("localhost user area root"),
                        "{resource}: {why}"
                    );
                }
            }
            assert!(state.pending_store.list_pending().await.is_empty());
        }
    }

    #[tokio::test]
    async fn review559_exit_and_net_are_system_only_resources() {
        for scheme in ["exit", "net"] {
            for suffix in ["", "/http", "?query", "#fragment"] {
                let resource = format!("elastos://{scheme}{suffix}");
                assert!(is_system_only_backend_resource(&resource));
                let result = request_capability(
                    State(test_state()),
                    Extension(Session::new_capsule("test-app".into())),
                    Json(RequestCapabilityInput {
                        resource,
                        action: "write".into(),
                        reason: "fixture".into(),
                    }),
                )
                .await
                .unwrap()
                .0;
                assert_eq!(result.status, "denied");
                assert!(result.request_id.is_none());
                assert!(result.token.is_none());
            }
        }
    }

    /// Nobody could answer for the folders of several people.
    #[tokio::test]
    async fn a_request_for_the_folders_of_several_people_is_refused_at_once() {
        for resource in ["localhost://Users/*", "elastos://Users/*"] {
            let state = test_state();
            let result = request_capability(
                State(state.clone()),
                Extension(Session::new_capsule("test-app".into())),
                Json(RequestCapabilityInput {
                    resource: resource.into(),
                    action: "read".into(),
                    reason: "fixture".into(),
                }),
            )
            .await
            .unwrap()
            .0;
            assert_eq!(result.status, "denied", "{resource}");
            assert!(result.request_id.is_none());
            assert!(result.reason.unwrap().contains("one person only"));
            assert!(state.pending_store.list_pending().await.is_empty());
        }
    }

    #[tokio::test]
    async fn ns1_plan_aliases_share_only_the_same_pending_session_and_action() {
        for (first, second) in [("localhost", "elastos"), ("elastos", "localhost")] {
            let state = test_state();
            let ask = |session: &str, scheme: &str, action| {
                create_request_retiring(
                    &state.pending_store,
                    &state.capability_manager,
                    None,
                    elastos_runtime::session::SessionId::from_string(session),
                    ResourceId::new(format!("{scheme}://inspect/submit_agent_plan")),
                    action,
                    "plan".into(),
                )
            };
            let original = ask("one", first, Action::Write).await;
            let other = ask("two", second, Action::Write).await;
            let read = ask("one", second, Action::Read).await;
            let alias = ask("one", second, Action::Write).await;
            assert_ne!(original.id.as_str(), other.id.as_str());
            assert_ne!(original.id.as_str(), read.id.as_str());
            if crate::agents::build_allows() {
                assert_eq!(original.id.as_str(), alias.id.as_str());
                assert_eq!(state.pending_store.list_pending().await.len(), 3);
                state
                    .pending_store
                    .deny_request_by(original.id.as_str(), "declined", Settler::Runtime)
                    .await
                    .unwrap();
                let retry = ask("one", second, Action::Write).await;
                assert_ne!(original.id.as_str(), retry.id.as_str());
            } else {
                assert_ne!(original.id.as_str(), alias.id.as_str());
                assert_eq!(state.pending_store.list_pending().await.len(), 4);
            }
        }
    }

    #[tokio::test]
    async fn a_repeated_ask_reuses_the_earlier_card() {
        let state = test_state();
        let session = elastos_runtime::session::SessionId::from_string("session:one-step");
        let resource = ResourceId::new("elastos://inspect/submit_agent_plan");
        let first = create_request_retiring(
            &state.pending_store,
            &state.capability_manager,
            None,
            session.clone(),
            resource.clone(),
            Action::Write,
            "first".to_string(),
        )
        .await;
        let second = create_request_retiring(
            &state.pending_store,
            &state.capability_manager,
            None,
            session,
            resource,
            Action::Write,
            "again".to_string(),
        )
        .await;
        // The rule is the plan submit and the feature. A default build keeps
        // the earlier behaviour: the second submit is its own card.
        if crate::agents::build_allows() {
            assert_eq!(first.id.as_str(), second.id.as_str());
            assert_eq!(state.pending_store.list_pending().await.len(), 1);
        } else {
            assert_ne!(first.id.as_str(), second.id.as_str());
            assert_eq!(state.pending_store.list_pending().await.len(), 2);
        }
    }

    /// A Browser operator ask is a new request in every build. Reusing its id
    /// would replace the admission record the operator already stored.
    #[tokio::test]
    async fn a_repeated_browser_ask_is_a_new_card() {
        let state = test_state();
        let session = elastos_runtime::session::SessionId::from_string("session:page");
        let resource = ResourceId::new("elastos://browser/pages/page/input");
        let first = create_request_retiring(
            &state.pending_store,
            &state.capability_manager,
            None,
            session.clone(),
            resource.clone(),
            Action::Write,
            "type".to_string(),
        )
        .await;
        let second = create_request_retiring(
            &state.pending_store,
            &state.capability_manager,
            None,
            session,
            resource,
            Action::Write,
            "type again".to_string(),
        )
        .await;
        assert_ne!(first.id.as_str(), second.id.as_str());
        assert_eq!(state.pending_store.list_pending().await.len(), 2);
        let mut records = std::collections::HashMap::new();
        records.insert(first.id.as_str().to_string(), "first page");
        records.insert(second.id.as_str().to_string(), "second page");
        assert_eq!(records.get(first.id.as_str()), Some(&"first page"));
        assert_eq!(records.len(), 2);
    }

    #[test]
    fn test_supported_resource_schemes() {
        assert!(is_supported_resource_scheme("elastos://did/*"));
        assert!(is_supported_resource_scheme(
            "localhost://MyWebSite/Documents/*"
        ));
    }

    #[test]
    fn test_rejects_unsupported_resource_schemes() {
        assert!(!is_supported_resource_scheme("elastos:/broken"));
        assert!(!is_supported_resource_scheme("localhost:/broken"));
        assert!(!is_supported_resource_scheme("resource-without-scheme"));
        assert!(!is_supported_resource_scheme(""));
    }

    #[test]
    fn test_system_only_backend_resource_detection() {
        assert!(is_system_only_backend_resource("elastos://ipfs/add"));
        assert!(is_system_only_backend_resource("elastos://ipfs"));
        assert!(is_system_only_backend_resource("elastos://kubo/rpc"));
        assert!(is_system_only_backend_resource(
            "elastos://ipfs-cluster/pins"
        ));
        assert!(is_system_only_backend_resource("elastos://elacity-sdk/pin"));
        assert!(is_system_only_backend_resource(
            "elastos://ipfs-provider/add"
        ));
        assert!(is_system_only_backend_resource("elastos://gateway/raw"));
        assert!(!is_system_only_backend_resource(
            "elastos://content/publish"
        ));
        assert!(!is_system_only_backend_resource(
            "localhost://MyWebSite/Documents/x"
        ));
    }

    fn assert_rejects_unknown_field<T: serde::de::DeserializeOwned>(value: serde_json::Value) {
        let err = match serde_json::from_value::<T>(value) {
            Ok(_) => panic!("expected capability body to reject unknown fields"),
            Err(err) => err.to_string(),
        };
        assert!(err.contains("unknown field"), "{err}");
    }

    #[test]
    fn test_capability_inputs_reject_hidden_authority_fields() {
        assert_rejects_unknown_field::<RequestCapabilityInput>(json!({
            "resource": "elastos://content/publish",
            "action": "write",
            "capability_token": "must-not-be-accepted"
        }));
        assert_rejects_unknown_field::<GrantRequestInput>(json!({
            "request_id": "request:test",
            "duration": "session",
            "rationale": "ok",
            "token": "must-not-be-accepted"
        }));
        assert_rejects_unknown_field::<DenyRequestInput>(json!({
            "request_id": "request:test",
            "reason": "no",
            "override": true
        }));
        assert_rejects_unknown_field::<RevokeAllInput>(json!({
            "reason": "rotate",
            "session_id": "session:other"
        }));
        assert_rejects_unknown_field::<AuditLogQuery>(json!({
            "limit": 10,
            "type": "capability_grant",
            "include_private": true
        }));
    }

    /// Only a request that nobody answered runs out. Its asker hears the owner's
    /// yes or no also when it asks after the time for an answer.
    #[tokio::test]
    async fn test_granted_request_status_past_pending_ttl_reports_granted() {
        let mut state = test_state();
        state.pending_store = Arc::new(PendingRequestStore::with_timeout(
            state.capability_manager.audit_log().clone(),
            1,
        ));
        let caller = Session::new_capsule("capsule-ttl".to_string());
        let shell = || Extension(Session::new_shell("shell".to_string()));
        let mut asked = Vec::new();
        for action in [Action::Read, Action::Write, Action::Message] {
            let resource = ResourceId::new("elastos://content/publish");
            let store = &state.pending_store;
            let request = store.create_request(caller.id.clone(), resource, action);
            asked.push(request.await.id.to_string());
        }
        let yes = GrantRequestInput {
            request_id: asked[0].clone(),
            duration: "session".to_string(),
            rationale: None,
        };
        let _ = grant_request(State(state.clone()), shell(), Json(yes))
            .await
            .unwrap();
        let no = DenyRequestInput {
            request_id: asked[1].clone(),
            reason: Some("No".to_string()),
        };
        let _ = deny_request(State(state.clone()), shell(), Json(no))
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(2100)).await;

        let mut answers = Vec::new();
        for id in asked {
            let caller = Extension(caller.clone());
            let answer = request_status(State(state.clone()), caller, Path(id)).await;
            let answer = answer.unwrap().0;
            answers.push((answer.status, answer.token.is_some()));
        }
        let expected = [("granted", true), ("denied", false), ("expired", false)];
        assert_eq!(answers, expected.map(|(said, id)| (said.to_owned(), id)));
    }

    fn test_state() -> CapabilityState {
        test_state_on(elastos_runtime::capability::CapabilityStore::new())
    }

    fn test_state_on(store: elastos_runtime::capability::CapabilityStore) -> CapabilityState {
        let audit_log = std::sync::Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let store = std::sync::Arc::new(store);
        let metrics =
            std::sync::Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new());
        let capability_manager = std::sync::Arc::new(CapabilityManager::new(
            store.clone(),
            audit_log.clone(),
            metrics,
        ));

        CapabilityState {
            pending_store: std::sync::Arc::new(PendingRequestStore::new(audit_log.clone())),
            capability_manager,
            capability_store: store,
            policy_evaluator: std::sync::Arc::new(PolicyEvaluator::new(
                Box::new(elastos_runtime::capability::evaluator::ShellPassthroughVerifier),
                audit_log,
            )),
            host_state: None,
            v2_guests: None,
        }
    }

    async fn settler(state: &CapabilityState, id: &str) -> Settler {
        match state.pending_store.get_request(id).await.unwrap().status {
            elastos_runtime::capability::RequestStatus::Denied { settled_by, .. } => settled_by,
            other => panic!("request {id} is not denied: {other:?}"),
        }
    }

    #[tokio::test]
    async fn shell_deny_route_records_the_shell_as_settler() {
        let state = test_state();
        let session = elastos_runtime::session::SessionId::from_string("capsule-1");
        let resource = ResourceId::new("elastos://content/publish");
        let request = state
            .pending_store
            .create_request(session, resource, Action::Write)
            .await;
        let input = DenyRequestInput {
            request_id: request.id.to_string(),
            reason: None,
        };
        let shell = Extension(Session::new_shell("shell-vm".to_string()));
        let output = deny_request(State(state.clone()), shell, Json(input)).await;
        assert!(output.unwrap().0.success);
        assert_eq!(settler(&state, request.id.as_str()).await, Settler::Shell);
    }

    #[test]
    fn revoke_all_distinguishes_unsupported_and_failed_storage() {
        use std::io::ErrorKind;
        assert_eq!(
            revoke_all_error(ErrorKind::Unsupported.into()),
            (
                StatusCode::NOT_IMPLEMENTED,
                "This platform cannot safely save a revocation epoch.".into()
            )
        );
        assert_eq!(
            revoke_all_error(ErrorKind::PermissionDenied.into()),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "Home could not save the revocation epoch. Check the capability store and retry."
                    .into()
            )
        );
    }

    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn revoke_all_refuses_busy_store_before_changing_grants() {
        use axum::response::IntoResponse;
        let dir = tempfile::tempdir().unwrap();
        let mut state = test_state();
        state.capability_store =
            Arc::new(CapabilityStore::with_persistence(dir.path()).await.unwrap());
        state.capability_manager = Arc::new(CapabilityManager::new(
            state.capability_store.clone(),
            state.capability_manager.audit_log().clone(),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        ));
        let (id, _) = grant_in(&state, "test", None, None).await;
        let revoke = || {
            revoke_all_capabilities(
                State(state.clone()),
                Extension(Session::new_shell("shell".into())),
                None,
                Json(RevokeAllInput {
                    reason: "reset".into(),
                }),
            )
        };
        let lock = std::fs::File::open(dir.path()).unwrap();
        lock.try_lock().unwrap();
        let response = revoke().await.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(response.into_body(), 512)
            .await
            .unwrap();
        assert_eq!(
            body,
            "The capability store is busy. Try revoking all grants again."
        );
        assert_eq!(state.capability_manager.current_epoch(), 0);
        assert!(state
            .pending_store
            .get_request(&id)
            .await
            .unwrap()
            .is_granted());
        let epoch = dir.path().join("epoch");
        assert!(!epoch.exists());
        drop(lock);
        std::fs::write(&epoch, "bad").unwrap();
        let response = revoke().await.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(response.into_body(), 512)
            .await
            .unwrap();
        assert_eq!(body, "Cannot revoke all grants. Invalid capability epoch.");
        assert!(state
            .pending_store
            .get_request(&id)
            .await
            .unwrap()
            .is_granted());
        std::fs::write(&epoch, u64::MAX.to_string()).unwrap();
        let response = revoke().await.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(response.into_body(), 512)
            .await
            .unwrap();
        assert_eq!(
            body,
            "Cannot revoke all grants. Capability epoch exhausted."
        );
        std::fs::write(&epoch, "7").unwrap();
        let response = revoke().await.into_response();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 512)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            json!({"success":true, "new_epoch":8, "reason":"reset"})
        );
        assert_eq!(std::fs::read(&epoch).unwrap(), b"8");
        assert!(state
            .pending_store
            .get_request(&id)
            .await
            .unwrap()
            .is_denied());
    }

    #[tokio::test]
    async fn shell_revoke_route_records_the_shell_as_settler() {
        let state = test_state();
        let session = elastos_runtime::session::SessionId::from_string("capsule-1");
        let resource = ResourceId::new("elastos://content/publish");
        let request = state
            .pending_store
            .create_request(session, resource.clone(), Action::Write)
            .await;
        let id = request.id.to_string();
        let constraints = TokenConstraints::default();
        let token =
            state
                .capability_manager
                .grant("capsule-1", resource, Action::Write, constraints, None);
        let store = &state.pending_store;
        store
            .grant_request(&id, token, GrantDuration::Session)
            .await
            .unwrap();
        let shell = Extension(Session::new_shell("shell-vm".to_string()));
        let output = revoke_capability(State(state.clone()), shell, Path(id.clone())).await;
        assert!(output.unwrap().0.success);
        assert_eq!(settler(&state, &id).await, Settler::Shell);
    }

    #[tokio::test]
    async fn session_views_exclude_another_session_the_global_list_includes() {
        let state = test_state();
        let (a, b) = (
            Session::new_capsule("vm-a".into()),
            Session::new_capsule("vm-b".into()),
        );
        let mut ids = Vec::new();
        for session in [&a, &b] {
            let resource = ResourceId::new("elastos://content/publish");
            let store = &state.pending_store;
            let request = store.create_request(session.id.clone(), resource.clone(), Action::Write);
            let id = request.await.id.to_string();
            let token = state.capability_manager.grant(
                session.id.as_str(),
                resource,
                Action::Write,
                TokenConstraints::default(),
                None,
            );
            store
                .grant_request(&id, token, GrantDuration::Session)
                .await
                .unwrap();
            ids.push(id);
        }
        let query = Query(ListCapabilitiesQuery { scope: None });
        let listed = list_capabilities(State(state.clone()), Extension(a.clone()), query).await;
        let listed: Vec<_> = listed
            .unwrap()
            .0
            .capabilities
            .into_iter()
            .map(|c| c.request_id)
            .collect();
        assert_eq!(listed, vec![ids[0].clone()]);
        let info = session_info(State(state.clone()), Extension(a)).await;
        assert_eq!(info.0.capabilities_count, 1);
        assert_eq!(state.pending_store.list_requests().await.len(), 2);
    }

    /// Grants one write request in `session`; returns its request id and token.
    async fn grant_in(
        state: &CapabilityState,
        session: &str,
        max_uses: Option<u32>,
        expiry: Option<elastos_common::SecureTimestamp>,
    ) -> (String, elastos_runtime::capability::CapabilityToken) {
        let resource = ResourceId::new("elastos://content/publish");
        let session_id = elastos_runtime::session::SessionId::from_string(session);
        let store = &state.pending_store;
        let request = store.create_request(session_id, resource.clone(), Action::Write);
        let id = request.await.id.to_string();
        let constraints = TokenConstraints::new(0, false, None, max_uses);
        let manager = &state.capability_manager;
        let token = manager.grant(session, resource, Action::Write, constraints, expiry);
        store
            .grant_request(&id, token.clone(), GrantDuration::Session)
            .await
            .unwrap();
        (id, token)
    }

    /// Lists `?scope=all_sessions_live` as the shell; returns the body and its request ids.
    async fn live_view(state: &CapabilityState) -> (serde_json::Value, Vec<String>) {
        let uri = "http://runtime/api/capability/list?scope=all_sessions_live";
        let query = Query::try_from_uri(&uri.parse().unwrap()).unwrap();
        let shell = Extension(Session::new_shell("shell-vm".to_string()));
        let body = list_capabilities(State(state.clone()), shell, query).await;
        let body = serde_json::to_value(body.unwrap().0).unwrap();
        let ids = body["capabilities"].as_array().unwrap().iter();
        let ids = ids.map(|c| c["request_id"].as_str().unwrap().to_owned());
        let ids: Vec<String> = ids.collect();
        // The list for "Who may do what" holds exactly the same grants.
        let shell = Extension(Session::new_shell("shell-vm".to_string()));
        let named = app_rights(State(state.clone()), shell, None).await.0;
        let named = named.rights.into_iter().map(|right| right.request_id);
        assert_eq!(named.collect::<Vec<_>>(), ids);
        (body, ids)
    }

    /// A6-R, the live views. A's grant is filed in A's session and its token
    /// is minted for A. B's session holds its own granted record, settled with
    /// A's token, as the real bridge would leave it. The all-sessions live view
    /// lists A's grant once, under A, and B's record is not a live grant of
    /// B's; B's own view holds B's granted record, and A's view holds A's grant.
    #[tokio::test]
    async fn own_grant_set_lists_a_grant_under_a_only_never_under_b() {
        let state = test_state();
        let (a, b) = (
            Session::new_capsule("vm-a".into()),
            Session::new_capsule("vm-b".into()),
        );
        let (a_id, a_token) = grant_in(&state, a.id.as_str(), None, None).await;

        // B's own record holds a leaked copy of A's token. The shell grant
        // route mints a token for the requesting session instead.
        let resource = ResourceId::new("elastos://content/publish");
        let store = &state.pending_store;
        let b_request = store.create_request(b.id.clone(), resource, Action::Write);
        let b_request = b_request.await;
        let b_id = b_request.id.to_string();
        store
            .grant_request(&b_id, a_token.clone(), GrantDuration::Session)
            .await
            .unwrap();
        assert_eq!(
            store
                .list_requests()
                .await
                .iter()
                .filter(|r| r.is_granted())
                .count(),
            2,
            "both records are granted, so only the live rule drops one"
        );

        // The all-sessions live view: A's grant once, under A; no row for B.
        let (mut body, ids) = live_view(&state).await;
        assert_eq!(ids, vec![a_id.clone()], "only A's grant is live");
        for entry in body["capabilities"].as_array_mut().unwrap() {
            entry.as_object_mut().unwrap().remove("granted_at");
        }
        assert_eq!(
            body,
            json!({ "scope": "all_sessions_live", "capabilities": [{
                "request_id": a_id.clone(), "session_id": a.id.as_str(),
                "duration": "session", "resource": "elastos://content/publish",
                "action": "write" }] }),
            "A's grant is listed under A and no other session"
        );

        // B's own view holds B's record and never A's grant. The default
        // view is main's unchanged granted list, not the live rule: B's
        // record is granted, so it is listed here even though its token is
        // A's and cannot validate for B. The live view above is what drops
        // that record.
        let query = Query(ListCapabilitiesQuery { scope: None });
        let b_listed = list_capabilities(State(state.clone()), Extension(b.clone()), query)
            .await
            .unwrap()
            .0;
        let b_ids: Vec<_> = b_listed
            .capabilities
            .iter()
            .map(|c| c.request_id.clone())
            .collect();
        assert!(
            !b_ids.contains(&a_id),
            "A's grant is never listed under B: {b_ids:?}"
        );
        assert_eq!(
            b_ids,
            vec![b_id.clone()],
            "B's view holds only B's own record"
        );

        // A's own view holds A's grant.
        let query = Query(ListCapabilitiesQuery { scope: None });
        let a_listed = list_capabilities(State(state.clone()), Extension(a.clone()), query)
            .await
            .unwrap()
            .0;
        let a_ids: Vec<_> = a_listed
            .capabilities
            .iter()
            .map(|c| c.request_id.clone())
            .collect();
        assert_eq!(a_ids, vec![a_id], "A's per-session view holds A's grant");
        assert!(
            !a_ids.contains(&b_id),
            "B's record is never listed under A: {a_ids:?}"
        );
        assert!(a_listed.scope.is_none(), "the default view names no scope");
    }

    #[tokio::test]
    async fn live_scope_lists_only_live_grants_of_every_session() {
        let start = elastos_common::SecureTimestamp::now().unix_secs;
        let state = test_state();
        let manager = state.capability_manager.clone();
        let (old_epoch, _) = grant_in(&state, "session-a", None, None).await;
        manager.revoke_all("key rotated").unwrap(); // its record stays granted
        let (live_a, _) = grant_in(&state, "session-a", None, None).await;
        let (live_b, _) = grant_in(&state, "session-b", None, None).await;
        let (revoked, token) = grant_in(&state, "session-a", None, None).await;
        manager
            .revoke(*token.id(), "operator detached")
            .await
            .unwrap(); // record stays granted
        let (spent, token) = grant_in(&state, "session-b", Some(1), None).await;
        let resource = ResourceId::new("elastos://content/publish");
        let used = manager.validate(&token, "session-b", Action::Write, &resource, None);
        used.await.expect("the once grant is used");
        let past = Some(elastos_common::SecureTimestamp::at(1));
        let (expired, _) = grant_in(&state, "session-b", None, past).await;
        let held = state.pending_store.list_requests().await;
        let granted = held.iter().filter(|r| r.is_granted()).count();
        assert_eq!(
            granted, 6,
            "all six records are still granted, so only the live rule drops one"
        );

        let (mut body, ids) = live_view(&state).await;
        assert!(
            !ids.contains(&revoked),
            "F-norevoke: a grant revoked by id is absent"
        );
        assert!(!ids.contains(&spent), "a spent once grant is absent");
        assert!(
            !ids.contains(&old_epoch),
            "a grant from an old epoch is absent"
        );
        assert!(!ids.contains(&expired), "a grant past its expiry is absent");
        let end = elastos_common::SecureTimestamp::now().unix_secs;
        for entry in body["capabilities"].as_array_mut().unwrap() {
            let granted_at = entry["granted_at"].as_u64().unwrap();
            assert!(
                (start..=end).contains(&granted_at),
                "granted_at is the request time"
            );
            entry.as_object_mut().unwrap().remove("granted_at");
        }
        let entry = |id: &str, session: &str| {
            json!({ "request_id": id, "session_id": session, "duration": "session",
                    "resource": "elastos://content/publish", "action": "write" })
        };
        let expected = json!({ "scope": "all_sessions_live",
            "capabilities": [entry(&live_a, "session-a"), entry(&live_b, "session-b")] });
        assert_eq!(
            body, expected,
            "the live view is exactly the two live grants"
        );
    }

    /// Files a granted record for `session` whose token was minted for another
    /// caller, action or resource. Returns the record's id.
    async fn grant_mismatched_in(
        state: &CapabilityState,
        session: &str,
        token_capsule: &str,
        token_action: Action,
        token_resource: &str,
    ) -> String {
        let store = &state.pending_store;
        let requested = ResourceId::new("elastos://content/publish");
        let request = store
            .create_request(
                elastos_runtime::session::SessionId::from_string(session),
                requested,
                Action::Write,
            )
            .await;
        let id = request.id.to_string();
        let token = state.capability_manager.grant(
            token_capsule,
            ResourceId::new(token_resource),
            token_action,
            TokenConstraints::default(),
            None,
        );
        store
            .grant_request(&id, token, GrantDuration::Session)
            .await
            .unwrap();
        id
    }

    #[tokio::test]
    async fn live_scope_omits_a_grant_whose_token_is_not_bound_to_its_record() {
        let state = test_state();
        let client = Session::new_capsule("vm-a".to_string());
        let session = client.id.as_str().to_owned();
        let (live, once) = grant_in(&state, &session, Some(1), None).await;
        let publish = "elastos://content/publish";
        let wrong_caller =
            grant_mismatched_in(&state, &session, "another-caller", Action::Write, publish).await;
        let other_action =
            grant_mismatched_in(&state, &session, &session, Action::Read, publish).await;
        let another_resource = grant_mismatched_in(
            &state,
            &session,
            &session,
            Action::Write,
            "elastos://content/fetch",
        )
        .await;

        let (_, ids) = live_view(&state).await;
        assert!(
            ids.contains(&live),
            "F-bound: a grant bound to its session is present"
        );
        assert!(
            !ids.contains(&wrong_caller),
            "a token minted for another caller is absent"
        );
        assert!(
            ids.contains(&other_action),
            "a token that can still validate for its own action is present"
        );
        assert!(
            ids.contains(&another_resource),
            "a token minted for another resource than the record is present"
        );

        let (_, ids) = live_view(&state).await;
        assert!(ids.contains(&live), "asking twice counts no use");
        let publish = ResourceId::new(publish);
        state
            .capability_manager
            .validate(&once, &session, Action::Write, &publish, None)
            .await
            .expect("the live view counted no use");
        let (_, ids) = live_view(&state).await;
        assert!(
            !ids.contains(&live),
            "the once grant's one use moved it out"
        );

        let query = Query(ListCapabilitiesQuery { scope: None });
        let body = serde_json::to_value(
            list_capabilities(State(state.clone()), Extension(client), query)
                .await
                .unwrap()
                .0,
        )
        .unwrap();
        let mut listed: Vec<String> = body["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["request_id"].as_str().unwrap().to_owned())
            .collect();
        let mut expected = vec![
            live.clone(),
            wrong_caller.clone(),
            other_action.clone(),
            another_resource.clone(),
        ];
        listed.sort();
        expected.sort();
        assert_eq!(
            listed, expected,
            "the default view still lists every granted record of the caller's session"
        );
        assert!(
            body.get("scope").is_none(),
            "the default view carries no scope"
        );
        for entry in body["capabilities"].as_array().unwrap() {
            assert!(
                entry.get("session_id").is_none(),
                "the default view names no session"
            );
            assert!(
                entry.get("token").is_none(),
                "the default view carries no token"
            );
        }
    }

    /// Files a granted record for `elastos://browser/pages/{page}/input` whose
    /// token the Browser operator mints for `.../operator/{id}` in the same
    /// session. Returns the record's id and token.
    async fn grant_operator_shaped(
        state: &CapabilityState,
        session: &str,
        page: &str,
    ) -> (String, elastos_runtime::capability::CapabilityToken) {
        let store = &state.pending_store;
        let request = store
            .create_request(
                elastos_runtime::session::SessionId::from_string(session),
                ResourceId::new(format!("elastos://browser/pages/{page}/input")),
                Action::Write,
            )
            .await;
        let id = request.id.to_string();
        let token = state.capability_manager.grant(
            session,
            ResourceId::new(format!("elastos://browser/pages/{page}/operator/{id}")),
            Action::Write,
            TokenConstraints::default(),
            None,
        );
        store
            .grant_request(&id, token.clone(), GrantDuration::Session)
            .await
            .unwrap();
        (id, token)
    }

    #[tokio::test]
    async fn live_scope_lists_a_production_shaped_operator_grant() {
        use elastos_runtime::capability::pending::{MAX_PENDING_PER_SESSION, MAX_PENDING_REQUESTS};
        let state = test_state();
        let session = Session::new_capsule("vm-operator".to_string())
            .id
            .as_str()
            .to_owned();
        let (id, token) = grant_operator_shaped(&state, &session, "page-1").await;

        let (_, ids) = live_view(&state).await;
        assert!(
            ids.contains(&id),
            "a record for the page's input whose token names the operator resource is live"
        );

        let resource = ResourceId::new("elastos://content/publish");
        let mut spent_ids = Vec::new();
        for n in 0..MAX_PENDING_REQUESTS - 1 {
            let fill = format!("spent-{}", n / MAX_PENDING_PER_SESSION);
            let (spent, spent_token) = grant_in(&state, &fill, Some(1), None).await;
            let used = state.capability_manager.validate(
                &spent_token,
                &fill,
                Action::Write,
                &resource,
                None,
            );
            used.await.expect("the once grant is used");
            spent_ids.push(spent);
        }
        assert_eq!(
            state.pending_store.list_requests().await.len(),
            MAX_PENDING_REQUESTS
        );
        age_past_capacity_retention(&state.pending_store).await;

        let input = RequestCapabilityInput {
            resource: "elastos://content/publish".to_string(),
            action: "write".to_string(),
            reason: String::new(),
        };
        let client = Extension(Session::new_capsule("vm-new".to_string()));
        let reply = request_capability(State(state.clone()), client, Json(input)).await;
        assert_eq!(
            reply.unwrap().0.status,
            "pending",
            "the new request is admitted after the spent grants are retired"
        );
        for spent in &spent_ids {
            assert!(
                state.pending_store.get_request(spent).await.is_none(),
                "a spent grant is retired at capacity"
            );
        }
        let record = state
            .pending_store
            .get_request(&id)
            .await
            .expect("capacity cleanup keeps the operator grant's record");
        assert!(
            record.is_granted(),
            "the operator grant is still granted at capacity"
        );

        let shell = Extension(Session::new_shell("shell-vm".to_string()));
        let revoked = revoke_capability(State(state.clone()), shell, Path(id.clone()))
            .await
            .unwrap()
            .0;
        assert!(
            revoked.success,
            "revocation by request id still finds the operator grant"
        );
        let operator_resource =
            ResourceId::new(format!("elastos://browser/pages/page-1/operator/{id}"));
        let still = state
            .capability_manager
            .validate(&token, &session, Action::Write, &operator_resource, None)
            .await;
        assert!(still.is_err(), "the token is revoked with its record");
    }

    #[tokio::test]
    async fn live_scope_omits_a_grant_validate_refuses_for_want_of_a_classification() {
        let state = test_state();
        let session = Session::new_capsule("vm-a".to_string())
            .id
            .as_str()
            .to_owned();
        let resource = ResourceId::new("elastos://content/publish");
        let store = &state.pending_store;
        let request = store
            .create_request(
                elastos_runtime::session::SessionId::from_string(&session),
                resource.clone(),
                Action::Write,
            )
            .await;
        let id = request.id.to_string();
        let constraints = TokenConstraints::new(0, false, Some(2), None);
        let token = state.capability_manager.grant(
            &session,
            resource.clone(),
            Action::Write,
            constraints,
            None,
        );
        store
            .grant_request(&id, token.clone(), GrantDuration::Session)
            .await
            .unwrap();

        let refusal = state
            .capability_manager
            .validate(&token, &session, Action::Write, &resource, None)
            .await;
        assert!(
            matches!(
                refusal,
                Err(elastos_runtime::capability::manager::ValidationError::ClassificationUnavailable { .. })
            ),
            "validate(..., None) refuses a token with a classification ceiling"
        );

        let (_, ids) = live_view(&state).await;
        assert!(
            !ids.contains(&id),
            "the live view does not list a grant validate(..., None) refuses"
        );
    }

    /// A state whose manager signs with a key this test also holds, so it can
    /// mint tokens that `validate` refuses at one chosen step.
    fn test_state_with_signing_key() -> (CapabilityState, ed25519_dalek::SigningKey) {
        let dir = tempfile::tempdir().unwrap();
        let audit_log = std::sync::Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let store = std::sync::Arc::new(elastos_runtime::capability::CapabilityStore::new());
        let metrics =
            std::sync::Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new());
        let manager = CapabilityManager::load_or_generate(
            dir.path(),
            store.clone(),
            audit_log.clone(),
            metrics,
        )
        .unwrap();
        let bytes: [u8; 32] = std::fs::read(dir.path().join("signing_key"))
            .unwrap()
            .try_into()
            .unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&bytes);
        let state = CapabilityState {
            pending_store: std::sync::Arc::new(PendingRequestStore::new(audit_log.clone())),
            capability_manager: std::sync::Arc::new(manager),
            capability_store: store,
            policy_evaluator: std::sync::Arc::new(PolicyEvaluator::new(
                Box::new(elastos_runtime::capability::evaluator::ShellPassthroughVerifier),
                audit_log,
            )),
            host_state: None,
            v2_guests: None,
        };
        (state, key)
    }

    #[tokio::test]
    async fn live_scope_omits_a_future_dated_or_wrong_issuer_grant() {
        use elastos_runtime::capability::manager::ValidationError;
        let (state, key) = test_state_with_signing_key();
        let session = Session::new_capsule("vm-a".to_string())
            .id
            .as_str()
            .to_owned();
        let resource = ResourceId::new("elastos://content/publish");
        let store = &state.pending_store;
        let create = || {
            store.create_request(
                elastos_runtime::session::SessionId::from_string(&session),
                resource.clone(),
                Action::Write,
            )
        };
        let mint_refused = |issued_at: elastos_common::SecureTimestamp, issuer: [u8; 32]| {
            let mut token = elastos_runtime::capability::CapabilityToken::new(
                session.clone(),
                issuer,
                resource.clone(),
                Action::Write,
                TokenConstraints::default(),
                issued_at,
                None,
            );
            token.sign(&key);
            token
        };

        let future = create().await.id.to_string();
        let future_token = mint_refused(
            elastos_common::SecureTimestamp::after_secs(3600),
            state.capability_manager.public_key_bytes(),
        );
        store
            .grant_request(&future, future_token.clone(), GrantDuration::Session)
            .await
            .unwrap();

        let untrusted = create().await.id.to_string();
        let untrusted_token = mint_refused(elastos_common::SecureTimestamp::now(), [9u8; 32]);
        store
            .grant_request(&untrusted, untrusted_token.clone(), GrantDuration::Session)
            .await
            .unwrap();

        let (listed, _) = grant_in(&state, &session, None, None).await;

        let refused = state
            .capability_manager
            .validate(&future_token, &session, Action::Write, &resource, None)
            .await;
        assert!(
            matches!(refused, Err(ValidationError::FutureDatedToken)),
            "validate refuses a future-dated token at its own step"
        );
        let refused = state
            .capability_manager
            .validate(&untrusted_token, &session, Action::Write, &resource, None)
            .await;
        assert!(
            matches!(refused, Err(ValidationError::UntrustedIssuer)),
            "validate refuses a token from an untrusted issuer at its own step"
        );

        let (_, ids) = live_view(&state).await;
        assert!(ids.contains(&listed), "a valid grant is listed");
        assert!(!ids.contains(&future), "a future-dated token is not listed");
        assert!(
            !ids.contains(&untrusted),
            "a token from an untrusted issuer is not listed"
        );
    }

    #[tokio::test]
    async fn capacity_cleanup_keeps_a_grant_bound_to_another_caller() {
        use elastos_runtime::capability::pending::{MAX_PENDING_PER_SESSION, MAX_PENDING_REQUESTS};
        let state = test_state();
        let store = state.pending_store.clone();
        let mismatched = grant_mismatched_in(
            &state,
            "session-own",
            "another-caller",
            Action::Write,
            "elastos://content/publish",
        )
        .await;
        let resource = ResourceId::new("elastos://content/publish");
        let mut spent_ids = Vec::new();
        for n in 0..MAX_PENDING_REQUESTS - 1 {
            let fill = format!("spent-{}", n / MAX_PENDING_PER_SESSION);
            let (spent, spent_token) = grant_in(&state, &fill, Some(1), None).await;
            let used = state.capability_manager.validate(
                &spent_token,
                &fill,
                Action::Write,
                &resource,
                None,
            );
            used.await.expect("the once grant is used");
            spent_ids.push(spent);
        }
        assert_eq!(store.list_requests().await.len(), MAX_PENDING_REQUESTS);
        age_past_capacity_retention(&store).await;

        let input = RequestCapabilityInput {
            resource: "elastos://content/publish".to_string(),
            action: "write".to_string(),
            reason: String::new(),
        };
        let client = Extension(Session::new_capsule("vm-new".to_string()));
        let reply = request_capability(State(state.clone()), client, Json(input)).await;
        assert_eq!(
            reply.unwrap().0.status,
            "pending",
            "the new request is admitted after the spent grants are retired"
        );
        for spent in &spent_ids {
            assert!(
                store.get_request(spent).await.is_none(),
                "a spent grant is retired at capacity"
            );
        }
        let record = store
            .get_request(&mismatched)
            .await
            .expect("main's rule keeps a record whose token can still validate");
        assert!(
            record.is_granted(),
            "a grant bound to another caller is still granted at capacity"
        );
    }

    /// Waits on the clock (a condition with a deadline, no sleep) until every
    /// held record is older than the capacity cleanup's 0 s retention.
    async fn age_past_capacity_retention(store: &PendingRequestStore) {
        let held = store.list_requests().await;
        let newest = held.iter().map(|r| r.requested_at.unix_secs).max().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while elastos_common::SecureTimestamp::now().unix_secs <= newest {
            assert!(
                std::time::Instant::now() < deadline,
                "the clock passed the newest second"
            );
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn dead_grants_at_capacity_are_retired_and_a_new_request_is_admitted() {
        use elastos_runtime::capability::pending::{MAX_PENDING_PER_SESSION, MAX_PENDING_REQUESTS};
        let state = test_state();
        let (store, manager) = (
            state.pending_store.clone(),
            state.capability_manager.clone(),
        );
        let resource = ResourceId::new("elastos://content/publish");
        let (old_epoch, _) = grant_in(&state, "session-dead", None, None).await;
        manager.revoke_all("key rotated").unwrap();
        let (live, _) = grant_in(&state, "session-live", None, None).await;
        let (revoked, token) = grant_in(&state, "session-dead", None, None).await;
        manager
            .revoke(*token.id(), "operator detached")
            .await
            .unwrap();
        let mut spent = Vec::new();
        for n in 0..MAX_PENDING_REQUESTS - 3 {
            let session = format!("spent-{}", n / MAX_PENDING_PER_SESSION);
            let (id, token) = grant_in(&state, &session, Some(1), None).await;
            let used = manager.validate(&token, &session, Action::Write, &resource, None);
            used.await.expect("the once grant is used");
            spent.push(id);
        }
        assert_eq!(store.list_requests().await.len(), MAX_PENDING_REQUESTS);
        age_past_capacity_retention(&store).await;

        let input = RequestCapabilityInput {
            resource: "elastos://content/publish".to_string(),
            action: "write".to_string(),
            reason: String::new(),
        };
        let client = Extension(Session::new_capsule("vm-new".to_string()));
        let reply = request_capability(State(state.clone()), client, Json(input)).await;
        let held = store.list_requests().await;
        let held: Vec<String> = held.iter().map(|r| r.id.to_string()).collect();
        let retired = spent.iter().all(|id| !held.contains(id));
        assert!(retired, "every spent once grant is retired");
        assert!(!held.contains(&revoked), "a grant revoked by id is retired");
        assert!(
            !held.contains(&old_epoch),
            "a grant from an old epoch is retired"
        );
        assert!(
            held.contains(&live),
            "a grant that can still validate stays"
        );
        let status = reply.unwrap().0.status;
        assert_eq!(
            status, "pending",
            "the new request is admitted after cleanup"
        );
    }

    /// The save of a withdrawal fails, and then the list of requests is full.
    /// The withdrawal stays open for another try until one save has written
    /// it, also when that save was made for another grant.
    #[tokio::test]
    async fn a_full_list_settles_a_withdrawal_only_when_it_is_saved() {
        use elastos_runtime::capability::{pending::MAX_PENDING_REQUESTS, CapabilityStore};
        let dir = tempfile::tempdir().unwrap();
        let state = test_state_on(CapabilityStore::with_persistence(dir.path()).await.unwrap());
        let (store, manager) = (&state.pending_store, &state.capability_manager);
        let (spent, once) = grant_in(&state, "session-a", Some(1), None).await;
        let resource = ResourceId::new("elastos://content/publish");
        let used = manager.validate(&once, "session-a", Action::Write, &resource, None);
        used.await.expect("the once grant is used");
        let (withdrawn, token) = grant_in(&state, "session-b", None, None).await;
        let list = dir.path().join("revoked_tokens");
        // The list cannot be replaced while a folder has the place of its new copy.
        let blocked = dir.path().join("revoked_tokens.tmp");
        std::fs::create_dir(&blocked).unwrap();
        let withdraw = || {
            let shell = Extension(Session::new_shell("shell".into()));
            revoke_capability(State(state.clone()), shell, Path(withdrawn.clone()))
        };
        let record = |id: String| async move { store.get_request(&id).await.unwrap() };
        assert!(withdraw().await.is_err(), "the save fails");
        let mut held = vec![record(spent.clone()).await; MAX_PENDING_REQUESTS - 1];
        held.push(record(withdrawn.clone()).await);
        retire_dead_grants(store, manager, None, held.clone()).await;
        let refused = withdraw().await.expect_err("it is still not saved");
        assert_eq!(refused.0, StatusCode::INTERNAL_SERVER_ERROR);

        std::fs::remove_dir(&blocked).unwrap();
        retire_dead_grants(store, manager, None, held).await;
        for id in [spent, withdrawn.clone()] {
            assert!(record(id).await.is_denied(), "the full list has room again");
        }
        let saved = std::fs::read_to_string(&list).unwrap();
        assert!(saved.contains(&token.id().to_string()), "{saved}");
    }

    /// The owner says yes while the app ends, and the revocation cannot be
    /// saved. The program hears that until it is saved, also when it asks
    /// again. What the owner allowed before stays.
    #[tokio::test]
    async fn the_end_of_an_app_is_answered_only_when_its_revocation_is_saved() {
        use elastos_runtime::capability::CapabilityStore;
        let dir = tempfile::tempdir().unwrap();
        let state = test_state_on(CapabilityStore::with_persistence(dir.path()).await.unwrap());
        let (store, manager) = (&state.pending_store, &state.capability_manager);
        let session = Session::new_capsule("guest".into());
        let (earlier, allowed) = grant_in(&state, session.id.as_str(), None, None).await;
        let resource = ResourceId::new("elastos://content/publish");
        let request = store.create_request(session.id.clone(), resource.clone(), Action::Write);
        let id = request.await.id.to_string();
        let constraints = TokenConstraints::default();
        let app = session.id.as_str();
        let token = manager.grant(app, resource, Action::Write, constraints, None);
        let blocked = dir.path().join("revoked_tokens.tmp");
        std::fs::create_dir(&blocked).unwrap();
        let end = || take_back_requests(State(state.clone()), Extension(session.clone()));

        // The lock of the store answers in the order of asking: the end reads
        // the open request, then the yes is stored, then the end takes it back.
        let (entered, release) = (tokio::sync::Notify::new(), tokio::sync::Notify::new());
        let order = async {
            entered.notified().await;
            let yes = store.grant_request(&id, token.clone(), GrantDuration::Session);
            let (ended, yes, ()) = tokio::join!(biased; end(), yes, async {
                release.notify_one();
            });
            yes.expect("the yes comes first");
            ended
        };
        let hold = store.hold_requests_write_for_test(&entered, &release);
        let ((), ended) = tokio::join!(hold, order);
        for ended in [ended, end().await] {
            let refused = ended.expect_err("the revocation is not saved");
            assert_eq!(refused.0, StatusCode::INTERNAL_SERVER_ERROR);
            assert!(!manager.can_still_validate(&token).await);
            assert!(store.get_request(&id).await.unwrap().is_granted());
        }

        std::fs::remove_dir(&blocked).unwrap();
        assert_eq!(end().await, Ok(StatusCode::NO_CONTENT));
        assert_eq!(settler(&state, &id).await, Settler::Runtime);
        let next_start = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        assert!(next_start.is_token_revoked(token.id()).await);
        assert!(!next_start.is_token_revoked(allowed.id()).await);
        assert!(manager.can_still_validate(&allowed).await);
        assert!(store.get_request(&earlier).await.unwrap().is_granted());
    }

    /// Home keeps its own spelling of a name, two bytes longer than the one
    /// asked here. Each refusal says its own cause.
    #[tokio::test]
    async fn a_refused_request_says_whether_it_is_too_long_or_one_too_many() {
        use elastos_runtime::capability::pending::MAX_PENDING_PER_SESSION;
        let state = test_state();
        let session = Session::new_capsule("guest".into());
        let ask = |bytes: usize| {
            let start = "elastos://namespace/";
            let input = RequestCapabilityInput {
                resource: format!("{start}{}", "a".repeat(bytes - start.len())),
                action: "read".into(),
                reason: String::new(),
            };
            request_capability(
                State(state.clone()),
                Extension(session.clone()),
                Json(input),
            )
        };
        let long = "Capability request exceeds maximum field size".to_string();
        for bytes in [
            MAX_CAPABILITY_RESOURCE_BYTES - 1,
            MAX_CAPABILITY_RESOURCE_BYTES + 1,
        ] {
            let refused = ask(bytes).await.err();
            assert_eq!(refused, Some((StatusCode::BAD_REQUEST, long.clone())));
        }
        assert!(state.pending_store.list_requests().await.is_empty());
        for _ in 0..MAX_PENDING_PER_SESSION {
            let asked = ask(MAX_CAPABILITY_RESOURCE_BYTES - 2).await.unwrap().0;
            assert_eq!(asked.status, "pending");
        }
        let refused = ask(40).await.unwrap().0;
        assert_eq!(refused.status, "unavailable", "nobody said no");
        assert_eq!(refused.request_id, None, "Home kept no question");
        let many = "Many questions of this app wait in Inbox already. Answer some of them, then try again.";
        assert_eq!(refused.reason.as_deref(), Some(many));
    }

    #[tokio::test]
    async fn capacity_cleanup_leaves_a_working_grant_in_the_live_view() {
        use elastos_runtime::capability::pending::{MAX_PENDING_PER_SESSION, MAX_PENDING_REQUESTS};
        use elastos_runtime::session::SessionId;
        let state = test_state();
        let store = state.pending_store.clone();
        let (live, token) = grant_in(&state, "session-grant", None, None).await;
        let granted_at = store
            .get_request(&live)
            .await
            .unwrap()
            .requested_at
            .unix_secs;
        // Capacity cleanup drops records older than 0 s. Wait on the clock
        // (a condition with a deadline, no sleep) until this one is.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while elastos_common::SecureTimestamp::now().unix_secs <= granted_at {
            assert!(
                std::time::Instant::now() < deadline,
                "the clock passed the grant's second"
            );
            tokio::task::yield_now().await;
        }
        let resource = ResourceId::new("elastos://content/publish");
        for n in 0..MAX_PENDING_REQUESTS - 1 {
            let session = SessionId::from_string(format!("fill-{}", n / MAX_PENDING_PER_SESSION));
            store
                .create_request(session, resource.clone(), Action::Write)
                .await;
        }
        let extra = SessionId::from_string("session-extra");
        let refused = store
            .create_request(extra, resource.clone(), Action::Write)
            .await;

        let (_, ids) = live_view(&state).await;
        let message = "the live view still lists a grant that validates, after capacity cleanup";
        assert_eq!(ids, vec![live.clone()], "{message}");
        let held = store.list_requests().await;
        let listed = held.iter().any(|r| r.id.as_str() == live && r.is_granted());
        assert!(listed, "list_requests still holds the grant's record");
        let manager = &state.capability_manager;
        let valid = manager.validate(&token, "session-grant", Action::Write, &resource, None);
        valid.await.expect("the grant still validates");
        assert!(
            refused.is_denied(),
            "the store, still full, refuses the extra request"
        );
    }

    /// The lab stand-in's shell-only reason, written out independently.
    const SHELL_REASON: &str = "This endpoint requires shell privileges";

    #[tokio::test]
    async fn default_scope_stays_the_callers_session_and_the_scope_is_shell_only() {
        let state = test_state();
        let client = Session::new_capsule("vm-a".to_string());
        let shell = Session::new_shell("shell-vm".to_string());
        let (own, _) = grant_in(&state, client.id.as_str(), None, None).await;
        grant_in(&state, "session-b", None, None).await;
        let list = |session: &Session, scope: Option<&str>| {
            let query = Query(ListCapabilitiesQuery {
                scope: scope.map(str::to_owned),
            });
            list_capabilities(State(state.clone()), Extension(session.clone()), query)
        };
        let body = list(&client, None).await.unwrap().0;
        let mut body = serde_json::to_value(body).unwrap();
        body["capabilities"][0]
            .as_object_mut()
            .unwrap()
            .remove("granted_at");
        let entry = json!({ "request_id": own, "duration": "session",
            "resource": "elastos://content/publish", "action": "write" });
        assert_eq!(
            body,
            json!({ "capabilities": [entry] }),
            "the default view lists only the caller's session, with no scope or session_id"
        );
        let body = serde_json::to_value(list(&shell, None).await.unwrap().0).unwrap();
        assert_eq!(
            body,
            json!({ "capabilities": [] }),
            "the shell's default view is its own session, not every session"
        );
        let shell_only = (StatusCode::FORBIDDEN, SHELL_REASON.to_owned());
        assert_eq!(
            list(&client, Some("all_sessions_live")).await.err(),
            Some(shell_only),
            "a client is refused the all_sessions_live view"
        );
        let unknown = "unknown capability list scope: session".to_owned();
        assert_eq!(
            list(&shell, Some("session")).await.err(),
            Some((StatusCode::BAD_REQUEST, unknown)),
            "an unknown scope is refused"
        );
        assert_rejects_unknown_field::<ListCapabilitiesQuery>(json!({
            "scope": "all_sessions_live",
            "session": "session-b"
        }));
    }

    type Records = std::collections::HashMap<String, serde_json::Value>;

    /// Reads `?session=` back through the handler: the ids in order, and each record by id.
    async fn records(state: &CapabilityState, session: &str) -> (Vec<String>, Records) {
        let uri = format!("http://runtime/api/capability/requests?session={session}");
        let query = Query::try_from_uri(&uri.parse().unwrap()).unwrap();
        let shell = Extension(Session::new_shell("shell-vm".to_string()));
        let body = session_requests(State(state.clone()), shell, query).await;
        let body = serde_json::to_value(body.unwrap().0).unwrap();
        let entries = body["requests"].as_array().unwrap().clone();
        let id = |e: &serde_json::Value| e["request_id"].as_str().unwrap().to_owned();
        let ids = entries.iter().map(id).collect();
        (ids, entries.into_iter().map(|e| (id(&e), e)).collect())
    }

    fn record(
        id: &str,
        session: &str,
        status: &str,
        by: Option<&str>,
    ) -> Option<serde_json::Value> {
        Some(
            json!({ "request_id": id, "session_id": session, "status": status,
            "settled_by": by, "resource": "elastos://content/publish", "action": "write",
            "reason": "" }),
        )
    }

    #[tokio::test]
    async fn session_requests_read_back_each_state_and_its_settler() {
        let state = test_state();
        let store = state.pending_store.clone();
        let resource = ResourceId::new("elastos://content/publish");
        let create = |session: &str| {
            let session = elastos_runtime::session::SessionId::from_string(session);
            store.create_request(session, resource.clone(), Action::Write)
        };
        let pending = create("session-a").await.id.to_string();
        let by_shell = create("session-a").await.id.to_string();
        let shell_deny = store.deny_request_by(&by_shell, "no", Settler::Shell);
        shell_deny.await.unwrap();
        let by_runtime = create("session-a").await.id.to_string();
        let runtime_deny = store.deny_request_by(&by_runtime, "ended", Settler::Runtime);
        runtime_deny.await.unwrap();
        let (granted, _) = grant_in(&state, "session-a", None, None).await;
        let (revoked, _) = grant_in(&state, "session-a", None, None).await;
        store
            .revoke_request_by(&revoked, "ended", Settler::Runtime)
            .await;
        create("session-b").await;

        let (ids, by_id) = records(&state, "session-a").await;
        let at = |id: &str| by_id.get(id).cloned();
        let a = "session-a";
        assert_eq!(
            at(&pending),
            record(&pending, a, "pending", None),
            "a pending request"
        );
        let shell = record(&by_shell, a, "denied", Some("shell"));
        assert_eq!(
            at(&by_shell),
            shell,
            "a shell deny reads back denied, settled by the shell"
        );
        let runtime = record(&by_runtime, a, "denied", Some("runtime"));
        assert_eq!(
            at(&by_runtime),
            runtime,
            "a runtime deny reads back settled by the runtime"
        );
        assert_eq!(
            at(&granted),
            record(&granted, a, "granted", None),
            "a granted request"
        );
        let revoke = record(&revoked, a, "denied", Some("runtime"));
        assert_eq!(
            at(&revoked),
            revoke,
            "a revoked grant reads back denied, by its revoker"
        );
        let mut want = vec![pending, by_shell, by_runtime, granted, revoked];
        want.sort();
        assert_eq!(
            ids, want,
            "exactly session-a's records, sorted by request id"
        );

        let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let pending_store = Arc::new(PendingRequestStore::with_timeout(audit, 0));
        let expiring = CapabilityState {
            pending_store,
            ..test_state()
        };
        let session = elastos_runtime::session::SessionId::from_string("session-c");
        let request = expiring
            .pending_store
            .create_request(session, resource, Action::Write);
        let expired = request.await.id.to_string();
        assert_eq!(
            expiring.pending_store.cleanup_expired().await,
            1,
            "the request is due"
        );
        let (_, by_id) = records(&expiring, "session-c").await;
        let want = record(&expired, "session-c", "expired", None);
        assert_eq!(
            by_id.get(&expired).cloned(),
            want,
            "an expired request names no settler"
        );
    }

    #[tokio::test]
    async fn requests_route_is_shell_only() {
        use axum::{body::Body, http::header::AUTHORIZATION, http::Request};
        use elastos_runtime::session::{SessionRegistry, SessionType};
        use tower::ServiceExt;
        let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let session_registry = Arc::new(SessionRegistry::new(audit));
        let shell = session_registry.create_session(SessionType::Shell, None);
        let shell = shell.await;
        let client = session_registry.create_session(SessionType::Capsule, None);
        let client = client.await;
        let api_state = crate::api::middleware::ApiState { session_registry };
        let app = crate::api::server::shell_capability_routes(api_state, test_state());
        let get = |token: &str, query: &str| {
            let request = Request::get(format!("/api/capability/requests{query}"));
            let request = request.header(AUTHORIZATION, format!("Bearer {token}"));
            app.clone().oneshot(request.body(Body::empty()).unwrap())
        };
        let read = |response: axum::response::Response| async move {
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX);
            (
                status,
                String::from_utf8(body.await.unwrap().to_vec()).unwrap(),
            )
        };

        let refused = read(get(&client.token, "?session=session-a").await.unwrap()).await;
        let shell_only = (StatusCode::FORBIDDEN, SHELL_REASON.to_owned());
        assert_eq!(
            refused, shell_only,
            "a client session is refused the requests view"
        );
        let listed = read(get(&shell.token, "?session=session-a").await.unwrap()).await;
        let empty = (StatusCode::OK, r#"{"requests":[]}"#.to_owned());
        assert_eq!(listed, empty, "a shell session reads the requests view");
        let missing = read(get(&shell.token, "").await.unwrap()).await;
        let need = (
            StatusCode::BAD_REQUEST,
            "requests need a session".to_owned(),
        );
        assert_eq!(missing, need, "a shell request with no session is refused");
    }

    #[tokio::test]
    async fn a_grant_on_a_past_deadline_request_reads_expired_with_no_settler() {
        use axum::{body::Body, http::header::AUTHORIZATION, http::Request};
        use elastos_runtime::session::{SessionRegistry, SessionType};
        use tower::ServiceExt;
        let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let state = CapabilityState {
            pending_store: Arc::new(PendingRequestStore::with_timeout(audit.clone(), 0)),
            ..test_state()
        };
        let session = elastos_runtime::session::SessionId::from_string("session-d");
        let resource = ResourceId::new("elastos://content/publish");
        let store = state.pending_store.clone();
        let request = store.create_request(session, resource.clone(), Action::Write);
        let id = request.await.id.to_string();
        let session_registry = Arc::new(SessionRegistry::new(audit));
        let shell = session_registry.create_session(SessionType::Shell, None);
        let token = shell.await.token;
        let api_state = crate::api::middleware::ApiState { session_registry };
        let app = crate::api::server::shell_capability_routes(api_state, state.clone());
        let grant = Request::post("/api/capability/grant")
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(json!({ "request_id": id }).to_string()))
            .unwrap();
        let refused = app.oneshot(grant).await.unwrap();
        let status = refused.status();
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "the shell grant route refuses it"
        );
        let manager = &state.capability_manager;
        let constraints = TokenConstraints::default();
        let minted = manager.grant("session-d", resource, Action::Write, constraints, None);
        // The store's own grant, as the browser operator approval calls it.
        let stored = store
            .grant_request(&id, minted, GrantDuration::Session)
            .await;
        assert_eq!(stored, Err(format!("Request {id} has expired")));
        let (_, by_id) = records(&state, "session-d").await;
        let want = record(&id, "session-d", "expired", None);
        let message = "a grant-written expiry reads expired with no settler";
        assert_eq!(by_id.get(&id).cloned(), want, "{message}");
    }

    /// A launch name is never a request for the shell: the route refuses it
    /// before a pending request exists, whoever asks and for whatever action.
    #[tokio::test]
    async fn a_launch_name_is_never_put_to_the_shell() {
        let state = test_state();
        for (resource, action) in [
            ("elastos://launch/content/*", "read"),
            ("elastos://launch/content/images/01.png", "read"),
            ("elastos://launch/output/playlist.json", "write"),
            ("localhost://./launch/content/*", "read"),
            ("elastos:///./launch//output/*", "write"),
            ("localhost://launch/", "read"),
            ("elastos://./LaUnCh/content/*", "read"),
            ("localhost://launch?x", "read"),
            ("localhost://./launch/../content/*", "read"),
            ("elastos://launch/anything", "admin"),
            ("localhost://launch/access-proof", "read"),
            ("localhost://launch/*", "read"),
            ("localhost://LaUnCh", "write"),
            ("localhost://LAUNCH?item=7", "admin"),
        ] {
            let refused = request_capability(
                State(state.clone()),
                Extension(Session::new_capsule("some-capsule".into())),
                Json(RequestCapabilityInput {
                    resource: resource.into(),
                    action: action.into(),
                    reason: "a picture".into(),
                }),
            )
            .await
            .map(|_| ())
            .unwrap_err();
            assert_eq!(refused.0, StatusCode::NOT_FOUND, "{resource}");
            assert_eq!(refused.1, "no content launch binds this name");
        }
        assert!(state.pending_store.list_pending().await.is_empty());
    }

    #[tokio::test]
    async fn ns1_capsule_root_listing_reaches_the_local_apps_provider() {
        use crate::api::handlers::storage::{
            handle_get_root, ProviderStorageState, StorageApiError, StorageQuery,
        };
        use crate::local_apps::{RefusingLocalhostProvider, LOCAL_APPS_OFF_TO_OTHERS};
        use elastos_runtime::provider::ProviderRegistry;
        let home = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        crate::provider_claims::register_builtin(
            &registry,
            "localhost",
            Arc::new(RefusingLocalhostProvider::new("private file detail".into())),
        )
        .await
        .unwrap();
        let manager = test_state().capability_manager;
        let session = Session::new_capsule("guest".into());
        let state = ProviderStorageState {
            registry,
            audit_log: None,
            capability_manager: Some(manager.clone()),
            storage_quota_mb: 0,
            data_dir: home.path().into(),
        };
        for grant in ["localhost://Public/*", "localhost://*"] {
            let token = manager.grant(
                session.id.as_str(),
                ResourceId::new(grant),
                Action::Read,
                TokenConstraints::default(),
                None,
            );
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(
                "X-Capability-Token",
                crate::app_grant_id::id_for_app(&token)
                    .unwrap()
                    .parse()
                    .unwrap(),
            );
            let err = handle_get_root(
                State(state.clone()),
                Extension(session.clone()),
                headers,
                Query(StorageQuery {
                    list: Some(true),
                    mkdir: None,
                }),
            )
            .await
            .unwrap_err();
            if grant == "localhost://*" {
                assert!(
                    matches!(&err, StorageApiError::LocalApps(msg) if msg == LOCAL_APPS_OFF_TO_OTHERS),
                    "{err:?}"
                );
            } else {
                assert!(matches!(err, StorageApiError::PermissionDenied(_)));
            }
        }
    }

    #[tokio::test]
    async fn ns1_file_delegation_stays_within_home_roots() {
        use elastos_runtime::capability::manager::ValidationError;
        let manager = test_state().capability_manager;
        let parent = manager.grant(
            "parent",
            ResourceId::new("localhost://*"),
            Action::Read,
            TokenConstraints::new(0, true, None, None),
            None,
        );
        let public = ResourceId::new("localhost://Public/*");
        let child = manager
            .delegate(&parent, "parent", "child", public.clone(), None)
            .await
            .unwrap();
        assert_eq!(child.resource(), &public);
        assert!(!child.constraints().delegatable());
        for name in [
            "localhost://wallet/*",
            "elastos://did/*",
            "localhost://Public/../did/*",
        ] {
            assert!(
                matches!(
                    manager
                        .delegate(&parent, "parent", "child", ResourceId::new(name), None)
                        .await,
                    Err(ValidationError::DelegationScopeWidened)
                ),
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn ns1_http_refuses_reserved_aliases_before_pending() {
        let state = test_state();
        let browser =
            "An admin of this Home can allow Browser web access from its request in Inbox.";
        let wallet = "generic Wallet access is limited to read-only localhost://wallet/meta/status; use the private Runtime Wallet Bus for authority-bound operations";
        for (resource, reason) in [
            ("localhost://browser/internet", browser),
            ("localhost:///browser/internet", browser),
            ("elastos://./browser//./internet/", browser),
            ("localhost://BROWSER/internet?x", browser),
            ("elastos://./BrOwSer/internet#x", browser),
            ("localhost:///wallet/account/list", wallet),
            ("elastos://./wallet/../account/list", wallet),
        ] {
            let output = request_capability(
                State(state.clone()),
                Extension(Session::new_capsule("guest".into())),
                Json(RequestCapabilityInput {
                    resource: resource.into(),
                    action: "write".into(),
                    reason: "test".into(),
                }),
            )
            .await
            .unwrap()
            .0;
            assert_eq!(output.status, "denied", "{resource}");
            assert_eq!(output.reason.as_deref(), Some(reason));
            assert!(output.request_id.is_none() && output.token.is_none());
        }
        assert!(state.pending_store.list_pending().await.is_empty());
    }

    /// Home answers these for one app of its own, and a right to them opens
    /// nothing for anybody else. So no card asks the owner for one.
    #[tokio::test]
    async fn nobody_is_asked_over_http_for_what_only_homes_apps_have() {
        let state = test_state();
        for resource in [
            "localhost://system/home",
            "elastos://system/home",
            "localhost://system/*",
            "localhost:///./system/home",
            "localhost://services/offers",
            "elastos://services/*",
            "elastos://home/wallet",
            "localhost://people/app/*",
            "localhost://people/*",
            "localhost://chat/app/*",
            "localhost://chat/*",
            "elastos:///./chat/*",
        ] {
            for action in ["read", "write"] {
                let output = request_capability(
                    State(state.clone()),
                    Extension(Session::new_capsule("guest".into())),
                    Json(RequestCapabilityInput {
                        resource: resource.into(),
                        action: action.into(),
                        reason: "test".into(),
                    }),
                )
                .await
                .unwrap()
                .0;
                assert_eq!(output.status, "denied", "{action} {resource}");
                assert!(output.request_id.is_none() && output.token.is_none());
            }
        }
        assert!(state.pending_store.list_pending().await.is_empty());
    }

    #[tokio::test]
    async fn ns1_http_records_legacy_asks_under_the_local_name() {
        let state = test_state();
        let output = request_capability(
            State(state.clone()),
            Extension(Session::new_capsule("guest".into())),
            Json(RequestCapabilityInput {
                resource: "elastos://namespace/photos/test.jpg".into(),
                action: "read".into(),
                reason: "Read a photo".into(),
            }),
        )
        .await
        .unwrap()
        .0;
        let id = output.request_id.unwrap();
        let held = state.pending_store.get_request(&id).await.unwrap();
        assert_eq!(
            held.resource.as_str(),
            "localhost://namespace/photos/test.jpg"
        );
    }

    #[tokio::test]
    async fn ns1_http_preserves_unrelated_requests() {
        let state = test_state();
        for name in [
            "localhost://wallets/list",
            "localhost://launcher/content/*",
            "localhost://browser/pages/page/input",
            "localhost://Public/Launch notes: 🦀",
            "localhost://walletApp/status",
            "localhost://browser/internet/history",
            "localhost://Public/wallet/account/list",
            "elastos://chain/esc-mainnet/status",
        ] {
            let output = request_capability(
                State(state.clone()),
                Extension(Session::new_capsule("guest".into())),
                Json(RequestCapabilityInput {
                    resource: name.into(),
                    action: "read".into(),
                    reason: "test".into(),
                }),
            )
            .await
            .unwrap()
            .0;
            let id = output.request_id.unwrap();
            let held = state.pending_store.get_request(&id).await.unwrap();
            assert_eq!(held.resource.as_str(), name);
        }
    }

    #[tokio::test]
    async fn browser_internet_is_not_a_generic_app_capability() {
        let output = request_capability(
            State(test_state()),
            Extension(Session::new_capsule("browser".into())),
            Json(RequestCapabilityInput {
                resource: "elastos://browser/internet".into(),
                action: "execute".into(),
                reason: "Browser".into(),
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(output.status, "denied");
        assert!(output.request_id.is_none());
        assert!(output.token.is_none());
    }

    #[tokio::test]
    async fn test_request_capability_denies_ipfs_backend() {
        let output = request_capability(
            State(test_state()),
            Extension(Session::new_capsule("capsule-1".to_string())),
            Json(RequestCapabilityInput {
                resource: "elastos://ipfs/add".to_string(),
                action: "write".to_string(),
                reason: "publish content".to_string(),
            }),
        )
        .await
        .expect("ipfs backend request should return a structured denial")
        .0;

        assert_eq!(output.status, "denied");
        assert_eq!(output.request_id, None);
        assert!(output.reason.unwrap().contains("elastos://content"));
    }

    #[tokio::test]
    async fn test_request_capability_allows_content_contract() {
        let output = request_capability(
            State(test_state()),
            Extension(Session::new_capsule("capsule-1".to_string())),
            Json(RequestCapabilityInput {
                resource: "elastos://content/publish".to_string(),
                action: "write".to_string(),
                reason: "publish content".to_string(),
            }),
        )
        .await
        .expect("content contract request should be accepted")
        .0;

        assert_eq!(output.status, "pending");
        assert!(output.request_id.is_some());
        assert!(output.reason.is_none());
    }

    #[tokio::test]
    async fn generic_wallet_capability_requests_fail_before_pending() {
        let state = test_state();
        for (resource, action) in [
            ("elastos://wallet/*", "read"),
            ("elastos://wallet/account/list", "read"),
            ("elastos://wallet/proof/challenge", "read"),
            ("elastos://wallet/approval", "write"),
            ("elastos://wallet/meta/status", "write"),
        ] {
            let output = request_capability(
                State(state.clone()),
                Extension(Session::new_capsule("capsule-1".to_string())),
                Json(RequestCapabilityInput {
                    resource: resource.to_string(),
                    action: action.to_string(),
                    reason: "request generic Wallet authority".to_string(),
                }),
            )
            .await
            .expect("generic Wallet capability request should return a structured denial")
            .0;

            assert_eq!(output.status, "denied", "{resource} {action}");
            assert_eq!(output.request_id, None, "{resource} {action}");
            assert!(
                output
                    .reason
                    .unwrap()
                    .contains("private Runtime Wallet Bus"),
                "{resource} {action}"
            );
        }

        assert!(
            state.pending_store.list_pending().await.is_empty(),
            "rejected Wallet capability requests must not create pending approvals"
        );
    }

    #[tokio::test]
    async fn read_only_wallet_status_capability_remains_requestable() {
        let state = test_state();
        let output = request_capability(
            State(state.clone()),
            Extension(Session::new_capsule("capsule-1".to_string())),
            Json(RequestCapabilityInput {
                resource: crate::provider_resource::WALLET_STATUS_RESOURCE.to_string(),
                action: "read".to_string(),
                reason: "read Wallet provider status".to_string(),
            }),
        )
        .await
        .expect("read-only Wallet status capability should remain requestable")
        .0;

        assert_eq!(output.status, "pending");
        assert!(output.request_id.is_some());
        let pending = state.pending_store.list_pending().await;
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending[0].resource.to_string(),
            crate::provider_resource::WALLET_STATUS_RESOURCE
        );
        assert_eq!(pending[0].action, Action::Read);
    }

    /// A v2 guest, its CapabilityState, and a spent once grant the guest holds.
    async fn spent_once_held_by_guest() -> (
        CapabilityState,
        std::sync::Arc<elastos_compute::providers::ComponentProvider>,
        elastos_compute::CapsuleHandle,
        String,
        String,
        elastos_runtime::capability::CapabilityToken,
    ) {
        use elastos_compute::ComputeProvider;

        let audit = std::sync::Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let store = std::sync::Arc::new(elastos_runtime::capability::CapabilityStore::new());
        let metrics =
            std::sync::Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new());
        let capability_manager = std::sync::Arc::new(CapabilityManager::new(
            store.clone(),
            audit.clone(),
            metrics,
        ));
        let guests = std::sync::Arc::new(elastos_compute::providers::ComponentProvider::new());
        let bytes = wat::parse_str(include_str!(
            "../../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let manifest_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components/bus-v1/capsule.json");
        let mut manifest: elastos_common::CapsuleManifest =
            serde_json::from_slice(&std::fs::read(manifest_path).unwrap()).unwrap();
        elastos_common::name_app_interfaces(&mut manifest);
        let handle = guests.load_admitted(bytes, manifest).await.unwrap();
        ComputeProvider::start(guests.as_ref(), &handle)
            .await
            .unwrap();
        let state = CapabilityState {
            pending_store: std::sync::Arc::new(PendingRequestStore::new(audit.clone())),
            capability_manager,
            capability_store: store,
            policy_evaluator: std::sync::Arc::new(PolicyEvaluator::new(
                Box::new(elastos_runtime::capability::evaluator::ShellPassthroughVerifier),
                audit,
            )),
            host_state: Some(guests.host_state()),
            v2_guests: Some(guests.clone()),
        };
        let resource = ResourceId::new("localhost://Public/note.txt");
        let request = state
            .pending_store
            .create_request(
                elastos_runtime::session::SessionId::from_string(handle.id.as_str()),
                resource.clone(),
                Action::Read,
            )
            .await;
        let id = request.id.to_string();
        let token = state.capability_manager.grant(
            handle.id.as_str(),
            resource.clone(),
            Action::Read,
            TokenConstraints::new(0, false, None, Some(1)),
            None,
        );
        state
            .pending_store
            .grant_request(&id, token.clone(), GrantDuration::Once)
            .await
            .unwrap();
        let encoded = crate::app_grant_id::id_for_app(&token).unwrap();
        guests
            .testing_hold_grant(&handle.id, &encoded, "localhost://Public/note.txt", "read")
            .await;
        state
            .capability_manager
            .validate(&token, handle.id.as_str(), Action::Read, &resource, None)
            .await
            .expect("the once grant's one use");
        assert!(
            state
                .capability_manager
                .validate(&token, handle.id.as_str(), Action::Read, &resource, None)
                .await
                .is_err(),
            "a spent grant grants nothing new"
        );
        (state, guests, handle, id, encoded, token)
    }

    /// Fills the pending store to capacity around `keep`, ages past retention,
    /// and admits one new request so retirement runs.
    async fn push_past_retirement(state: &CapabilityState, keep: &str) {
        fill_pending_to_capacity(state, keep).await;
        age_past_capacity_retention(&state.pending_store).await;
        let input = RequestCapabilityInput {
            resource: "elastos://content/publish".to_string(),
            action: "write".to_string(),
            reason: String::new(),
        };
        let client = Extension(Session::new_capsule("vm-new".to_string()));
        let reply = request_capability(State(state.clone()), client, Json(input)).await;
        assert_eq!(reply.unwrap().0.status, "pending");
    }

    /// Fills the pending store to capacity around `keep` without retiring.
    async fn fill_pending_to_capacity(state: &CapabilityState, keep: &str) {
        use elastos_runtime::capability::pending::{MAX_PENDING_PER_SESSION, MAX_PENDING_REQUESTS};
        let store = state.pending_store.clone();
        let resource = ResourceId::new("elastos://content/publish");
        let held = store.list_requests().await.len();
        for n in 0..MAX_PENDING_REQUESTS - held {
            let session = format!("spent-{}", n / MAX_PENDING_PER_SESSION);
            let (id, token) = grant_in(state, &session, Some(1), None).await;
            let used =
                state
                    .capability_manager
                    .validate(&token, &session, Action::Write, &resource, None);
            used.await.expect("fill once grant is used");
            assert_ne!(id, keep);
        }
        assert_eq!(store.list_requests().await.len(), MAX_PENDING_REQUESTS);
    }

    /// A revoked picture stays as a named empty place. No block shows one.
    fn shows_no_picture(nodes: &[elastos_compute::providers::bus2_ui::Block]) -> bool {
        nodes.iter().all(|node| {
            !matches!(
                node,
                elastos_compute::providers::bus2_ui::Block::Image { empty: false, .. }
            )
        })
    }

    /// Retirement through the Supervisor microVM bridge's guests view.
    async fn push_past_retirement_via_supervisor(
        state: &CapabilityState,
        keep: &str,
        guests: Option<&elastos_compute::providers::HostState>,
    ) {
        fill_pending_to_capacity(state, keep).await;
        age_past_capacity_retention(&state.pending_store).await;
        let pending = create_request_retiring(
            &state.pending_store,
            &state.capability_manager,
            guests,
            SessionId::from_string("vm-supervisor-new"),
            ResourceId::new("elastos://content/publish"),
            Action::Write,
            String::new(),
        )
        .await;
        assert!(
            pending.is_pending(),
            "supervisor bridge admits a new request"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn p213_host_state_is_shared() {
        use elastos_compute::ComputeProvider;
        let (mut state, guests, handle, id, encoded, token) = spent_once_held_by_guest().await;
        let mut open = guests
            .testing_open_read(&handle.id, &encoded, b"picture")
            .await
            .unwrap();
        guests
            .testing_note_read(&handle.id, &encoded, b"\x89PNG\r\n\x1a\n")
            .await;
        guests.testing_store_v2_frame(
            handle.id.as_str(),
            Some("owner"),
            vec![elastos_compute::providers::bus2_ui::Block::image(
                encoded.clone(),
                "localhost://Public/note.txt",
            )],
        );
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
        let mut supervisor = crate::supervisor::Supervisor::new(
            dir.path().to_path_buf(),
            crate::setup::ComponentsManifest {
                extra: Default::default(),
                model_catalog: None,
                collaboration_network: None,
                external: Default::default(),
                capsules: Default::default(),
                profiles: Default::default(),
            },
        );
        supervisor.set_capability_manager(state.capability_manager.clone());
        supervisor.set_pending_store(state.pending_store.clone());
        supervisor.set_host_state(Some(guests.host_state()));
        let bridge = supervisor
            .microvm_bridge_context(registry, "shared", None, &handle.manifest)
            .unwrap();
        let (_, ids) = live_view(&state).await;
        assert!(ids.contains(&id));
        assert!(guest_still_holds(bridge.host_state.as_deref(), handle.id.as_str(), &token).await);
        assert!(guests
            .presented_picture_grant(
                Some("owner"),
                handle.id.as_str(),
                "localhost://Public/note.txt"
            )
            .await
            .is_some());
        assert_eq!(open.pull(1).unwrap(), b"p");
        state.v2_guests = None; // Suppress worker notification; Home still owns revocation.
        let _ = revoke_capability(
            State(state.clone()),
            Extension(Session::new_shell("shell".into())),
            Path(id.clone()),
        )
        .await
        .unwrap();
        let (_, ids) = live_view(&state).await;
        assert!(!ids.contains(&id));
        assert!(
            !guest_still_holds(bridge.host_state.as_deref(), handle.id.as_str(), &token).await,
            "Home effect/retirement view must see revoke without worker delivery"
        );
        assert!(open.pull(1).is_none());
        assert!(matches!(open.trailer(), Some(Err(_))));
        let host = guests.host_state();
        let frame = host.read_v2_frame(Some("owner"), handle.id.as_str());
        let answer = crate::component::v2_frame_answer(&frame.unwrap()).unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&answer).unwrap();
        assert_eq!(answer["nodes"][0]["empty"], true);
        assert!(guests
            .presented_picture_grant(
                Some("owner"),
                handle.id.as_str(),
                "localhost://Public/note.txt"
            )
            .await
            .is_none());
        ComputeProvider::stop(guests.as_ref(), &handle)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_spent_once_grant_backing_an_image_stays_live_past_retirement() {
        use elastos_compute::ComputeProvider;

        let (state, guests, handle, id, encoded, _) = spent_once_held_by_guest().await;
        guests.testing_store_v2_frame(
            handle.id.as_str(),
            None,
            vec![elastos_compute::providers::bus2_ui::Block::image(
                encoded.clone(),
                "localhost://Public/note.txt",
            )],
        );
        assert!(
            guests
                .read_v2_frame(None, handle.id.as_str())
                .await
                .is_some_and(|frame| !frame.nodes.is_empty()),
            "the image is presented"
        );
        let (_, ids) = live_view(&state).await;
        assert!(ids.contains(&id), "all_sessions_live lists the spent grant");
        push_past_retirement(&state, &id).await;
        assert!(
            state.pending_store.get_request(&id).await.is_some(),
            "retirement leaves a grant a guest still holds"
        );
        let (_, ids) = live_view(&state).await;
        assert!(
            ids.contains(&id),
            "the spent grant stays listed after retirement"
        );
        let _ = revoke_capability(
            State(state),
            Extension(Session::new_shell("shell".into())),
            Path(id),
        )
        .await
        .expect("DELETE revokes the spent grant");
        assert!(
            guests
                .read_v2_frame(None, handle.id.as_str())
                .await
                .is_none_or(|frame| shows_no_picture(&frame.nodes)),
            "DELETE ends the image"
        );
        ComputeProvider::stop(guests.as_ref(), &handle)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_spent_once_grant_backing_an_open_stream_stays_live_past_retirement() {
        use elastos_compute::ComputeProvider;

        let (state, guests, handle, id, encoded, _) = spent_once_held_by_guest().await;
        let mut open = guests
            .testing_open_read(&handle.id, &encoded, b"image-bytes")
            .await
            .expect("open read");
        assert_eq!(open.pull(1).unwrap(), b"i");
        let (_, ids) = live_view(&state).await;
        assert!(ids.contains(&id), "all_sessions_live lists the spent grant");
        push_past_retirement(&state, &id).await;
        assert!(
            state.pending_store.get_request(&id).await.is_some(),
            "retirement leaves a grant a guest still holds"
        );
        assert_eq!(
            open.pull(1).unwrap(),
            b"m",
            "the stream stays open past retirement"
        );
        let _ = revoke_capability(
            State(state),
            Extension(Session::new_shell("shell".into())),
            Path(id),
        )
        .await
        .expect("DELETE revokes the spent grant");
        assert!(open.pull(1).is_none(), "DELETE ends the stream");
        assert!(matches!(open.trailer(), Some(Err(_))));
        ComputeProvider::stop(guests.as_ref(), &handle)
            .await
            .unwrap();
    }

    /// A spent once grant a live guest still holds stays listed and revocable
    /// when capacity retirement runs through the Supervisor microVM bridge.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_spent_once_grant_stays_live_past_supervisor_bridge_retirement() {
        use elastos_compute::ComputeProvider;
        use elastos_runtime::provider::ProviderRegistry;

        let (state, guests, handle, id, encoded, _) = spent_once_held_by_guest().await;
        guests.testing_store_v2_frame(
            handle.id.as_str(),
            None,
            vec![elastos_compute::providers::bus2_ui::Block::image(
                encoded.clone(),
                "localhost://Public/note.txt",
            )],
        );
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let mut supervisor = crate::supervisor::Supervisor::new(
            dir.path().to_path_buf(),
            crate::setup::ComponentsManifest {
                extra: Default::default(),
                model_catalog: None,
                collaboration_network: None,
                external: Default::default(),
                capsules: Default::default(),
                profiles: Default::default(),
            },
        );
        supervisor.set_provider_registry(registry.clone());
        supervisor.set_capability_manager(state.capability_manager.clone());
        supervisor.set_pending_store(state.pending_store.clone());
        supervisor.set_host_state(Some(guests.host_state()));
        let manifest_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components/bus-v1/capsule.json");
        let manifest: elastos_common::CapsuleManifest =
            serde_json::from_slice(&std::fs::read(manifest_path).unwrap()).unwrap();
        let bridge = supervisor
            .microvm_bridge_context(registry, "cap-retire", None, &manifest)
            .expect("supervisor bridge context");
        let (_, ids) = live_view(&state).await;
        assert!(ids.contains(&id), "all_sessions_live lists the spent grant");
        push_past_retirement_via_supervisor(&state, &id, bridge.host_state.as_deref()).await;
        assert!(
            state.pending_store.get_request(&id).await.is_some(),
            "supervisor retirement leaves a grant a guest still holds"
        );
        let (_, ids) = live_view(&state).await;
        assert!(
            ids.contains(&id),
            "the spent grant stays listed after supervisor retirement"
        );
        let _ = revoke_capability(
            State(state),
            Extension(Session::new_shell("shell".into())),
            Path(id),
        )
        .await
        .expect("DELETE revokes the spent grant");
        assert!(
            guests
                .read_v2_frame(None, handle.id.as_str())
                .await
                .is_none_or(|frame| shows_no_picture(&frame.nodes)),
            "DELETE ends the image"
        );
        ComputeProvider::stop(guests.as_ref(), &handle)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_failed_revoke_save_still_tells_the_guest() {
        use elastos_compute::ComputeProvider;

        let dir = tempfile::tempdir().unwrap();
        let audit = std::sync::Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let store = std::sync::Arc::new(
            elastos_runtime::capability::CapabilityStore::with_persistence(dir.path())
                .await
                .unwrap(),
        );
        let metrics =
            std::sync::Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new());
        let capability_manager = std::sync::Arc::new(CapabilityManager::new(
            store.clone(),
            audit.clone(),
            metrics,
        ));
        let guests = std::sync::Arc::new(elastos_compute::providers::ComponentProvider::new());
        let bytes = wat::parse_str(include_str!(
            "../../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let manifest_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components/bus-v1/capsule.json");
        let mut manifest: elastos_common::CapsuleManifest =
            serde_json::from_slice(&std::fs::read(manifest_path).unwrap()).unwrap();
        elastos_common::name_app_interfaces(&mut manifest);
        let handle = guests.load_admitted(bytes, manifest).await.unwrap();
        let state = CapabilityState {
            pending_store: std::sync::Arc::new(PendingRequestStore::new(audit.clone())),
            capability_manager,
            capability_store: store,
            policy_evaluator: std::sync::Arc::new(PolicyEvaluator::new(
                Box::new(elastos_runtime::capability::evaluator::ShellPassthroughVerifier),
                audit,
            )),
            host_state: Some(guests.host_state()),
            v2_guests: Some(guests.clone()),
        };
        let session = elastos_runtime::session::SessionId::from_string(handle.id.as_str());
        let resource = ResourceId::new("localhost://Public/note.txt");
        let request = state
            .pending_store
            .create_request(session, resource.clone(), Action::Read)
            .await;
        let id = request.id.to_string();
        let token = state.capability_manager.grant(
            handle.id.as_str(),
            resource,
            Action::Read,
            TokenConstraints::default(),
            None,
        );
        state
            .pending_store
            .grant_request(&id, token.clone(), GrantDuration::Session)
            .await
            .unwrap();
        let encoded = crate::app_grant_id::id_for_app(&token).unwrap();
        guests
            .testing_hold_grant(&handle.id, &encoded, "localhost://Public/note.txt", "read")
            .await;
        ComputeProvider::start(guests.as_ref(), &handle)
            .await
            .unwrap();
        guests.testing_store_v2_frame(
            handle.id.as_str(),
            None,
            vec![elastos_compute::providers::bus2_ui::Block::image(
                encoded.clone(),
                "localhost://Public/note.txt",
            )],
        );
        assert!(
            guests
                .read_v2_frame(None, handle.id.as_str())
                .await
                .is_some(),
            "the image is stored before the revoke"
        );
        let mut open = guests
            .testing_open_read(&handle.id, &encoded, b"image-bytes")
            .await
            .expect("open read");
        assert_eq!(open.pull(1).unwrap(), b"i");
        std::fs::create_dir(dir.path().join("revoked_tokens")).unwrap();
        let revoke = || {
            revoke_capability(
                State(state.clone()),
                Extension(Session::new_shell("shell".into())),
                Path(id.clone()),
            )
        };
        // It is not done until it is saved, however often it is asked.
        for _ in 0..2 {
            let refused = revoke().await.expect_err("the save fails");
            assert_eq!(refused.0, StatusCode::INTERNAL_SERVER_ERROR);
            assert!(refused.1.contains("could not be saved"), "{}", refused.1);
        }
        std::fs::remove_dir(dir.path().join("revoked_tokens")).unwrap();
        assert!(revoke().await.expect("the next try saves it").success);
        let saved = std::fs::read_to_string(dir.path().join("revoked_tokens")).unwrap();
        assert_eq!(saved.trim(), token.id().to_string());
        let gone = revoke().await.expect_err("nothing is left to revoke");
        assert_eq!(gone.0, StatusCode::BAD_REQUEST);
        assert!(
            open.pull(1).is_none(),
            "the open read still delivered bytes"
        );
        assert!(
            matches!(open.trailer(), Some(Err(_))),
            "the trailer was not an error"
        );
        assert!(
            guests
                .read_v2_frame(None, handle.id.as_str())
                .await
                .is_none_or(|frame| shows_no_picture(&frame.nodes)),
            "the image stayed"
        );
        ComputeProvider::stop(guests.as_ref(), &handle)
            .await
            .unwrap();
    }
}
