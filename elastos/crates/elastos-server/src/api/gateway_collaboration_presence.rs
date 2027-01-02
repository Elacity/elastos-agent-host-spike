use super::*;

const HOME_PRESENCE_HEARTBEAT_MS: u64 = 15_000;
const HOME_PRESENCE_REQUEST_ID_DOMAIN: &[u8] = b"elastos.home.presence-heartbeat.v1";
const PEOPLE_PRESENCE_SNAPSHOT_SCHEMA: &str = "elastos.people.presence.snapshot/v1";

/// Chat's list of conversations. A Home that never had a network has none, and its page says why: that is
/// no fault that passes. Whoever has a record of a contact or a message still gets the refusal.
pub(super) async fn chat_conversations_of_this_home(
    state: State<GatewayState>,
    headers: HeaderMap,
    options: Query<ChatDirectConversationReadOptions>,
) -> Response {
    if state.collaboration_discovery_service.is_none()
        && require_home_launch_token_context(&state.data_dir, &headers, CHAT_ROOM_CAPSULE_ID)
            .is_ok_and(|context| never_had_a_conversation(&state.data_dir, &context))
    {
        return Json(serde_json::json!({"conversations": [], "community_unread": false}))
            .into_response();
    }
    chat_direct_conversations(state, headers, options).await
}

/// A record that cannot be looked at is never called a missing one.
pub(super) fn never_had_a_conversation(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> bool {
    [
        "People/contact-state.json",
        "People/profile-contact-state.json",
        "Chat/direct-messages.json",
    ]
    .iter()
    .all(|record| {
        let uri = format!(
            "{}/.AppData/ElastOS/{record}",
            context.root().localhost_root()
        );
        elastos_common::localhost::rooted_localhost_fs_path(data_dir, &uri).is_some_and(|path| {
            std::fs::symlink_metadata(path)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        })
    })
}

#[derive(Serialize)]
struct HomeCollaborationPresenceResult {
    configured: bool,
    queued: bool,
    next_heartbeat_after_ms: u64,
}

#[derive(Serialize)]
struct PeopleCollaborationPresenceSnapshot {
    schema: &'static str,
    configured: bool,
    as_of: u64,
    online_count: usize,
    online: Vec<PeopleCollaborationPresenceRecord>,
}

#[derive(Serialize)]
pub(super) struct PeopleCollaborationPresenceRecord {
    pub(super) profile_did: String,
    display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    handle: Option<String>,
    last_seen_at: u64,
    expires_at: u64,
}

pub(super) struct AuthenticatedPresencePresentation {
    pub(super) principal_id: String,
    pub(super) profile:
        crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
    pub(super) display_name: String,
    pub(super) handle: Option<String>,
    pub(super) principal_updated_at: u64,
    pub(super) profile_updated_at: Option<u64>,
}

pub(super) enum HomePresenceAuthenticationError {
    Denied,
    ProfileRequired,
    Internal,
}

/// Chat's heartbeat while its Community view is visible: the only publisher
/// for "Only while Community is open", and a refresh for "Always". The
/// launch token proves Chat asked; that the view is visible is Chat's word.
pub(super) async fn chat_room_presence_heartbeat(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if body.as_ref() != b"{}" {
        return (
            StatusCode::BAD_REQUEST,
            "presence heartbeat body must be exact canonical {}",
        )
            .into_response();
    }
    let presentation =
        match require_home_launch_token_context(&state.data_dir, &headers, CHAT_ROOM_CAPSULE_ID)
            .map_err(|_| HomePresenceAuthenticationError::Denied)
            .and_then(|context| authenticated_presence_presentation_for_context(&state, &context))
        {
            Ok(presentation) => presentation,
            Err(HomePresenceAuthenticationError::Denied) => {
                return (StatusCode::FORBIDDEN, "Home presence authorization denied")
                    .into_response();
            }
            Err(HomePresenceAuthenticationError::ProfileRequired) => {
                return (
                    StatusCode::CONFLICT,
                    crate::api::gateway::gateway_home_system::PROFILE_REQUIRED_DISCOVERY_MESSAGE,
                )
                    .into_response();
            }
            Err(HomePresenceAuthenticationError::Internal) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Home presence presentation is unavailable",
                )
                    .into_response();
            }
        };
    presence_heartbeat(&state, &presentation).await
}

/// Home's own Chat app has Community in front of its person. The same as the
/// page's heartbeat, and as quiet about a person who is not shown.
pub(super) async fn community_is_open(state: &GatewayState, context: &HomeLaunchTokenContext) {
    if let Ok(presentation) = authenticated_presence_presentation_for_context(state, context) {
        let response = presence_heartbeat(state, &presentation).await;
        if !response.status().is_success() {
            tracing::warn!(status = %response.status(), "Community presence was not renewed");
        }
    }
}

async fn presence_heartbeat(
    state: &GatewayState,
    presentation: &AuthenticatedPresencePresentation,
) -> Response {
    let Some(port) = state.collaboration_presence_product_port.as_ref() else {
        return Json(HomeCollaborationPresenceResult {
            configured: false,
            queued: false,
            next_heartbeat_after_ms: HOME_PRESENCE_HEARTBEAT_MS,
        })
        .into_response();
    };
    // A person has Community open in front of them, so History asks present
    // Homes for earlier posts while somebody reads them.
    port.record_community_open(now_ts());
    // Not shown is a successful heartbeat that announces nothing, not an
    // error: the person asked for this, and Chat has no failure to report.
    // Chat presents only a `/while-open` grant; "Always" is the timer's.
    let granted = community_presence_mode(
        &state.data_dir,
        port,
        &presentation.principal_id,
        &presentation.profile,
        crate::collaboration_presence_grant::PresencePublisher::CommunityOpen,
        now_ts(),
    )
    .await;
    let Some(granted) = granted else {
        return Json(HomeCollaborationPresenceResult {
            configured: true,
            queued: false,
            next_heartbeat_after_ms: HOME_PRESENCE_HEARTBEAT_MS,
        })
        .into_response();
    };
    if let Err(error) = prepare_person_presence(port, presentation, &granted, now_ts()) {
        return home_error_response(error);
    }
    Json(HomeCollaborationPresenceResult {
        configured: true,
        queued: true,
        next_heartbeat_after_ms: HOME_PRESENCE_HEARTBEAT_MS,
    })
    .into_response()
}

pub(super) async fn people_collaboration_presence(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, PEOPLE_CAPSULE_ID) {
            Ok(context) => context,
            Err(error) => return home_error_response(error),
        };
    let presentation = match authenticated_presence_presentation_for_context(&state, &context) {
        Ok(presentation) => presentation,
        Err(HomePresenceAuthenticationError::Denied) => {
            return (
                StatusCode::FORBIDDEN,
                "People presence authorization denied",
            )
                .into_response();
        }
        Err(HomePresenceAuthenticationError::ProfileRequired) => {
            return (
                StatusCode::CONFLICT,
                crate::api::gateway::gateway_home_system::PROFILE_REQUIRED_DISCOVERY_MESSAGE,
            )
                .into_response();
        }
        Err(HomePresenceAuthenticationError::Internal) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                say!("server.people_profile_is_unavailable"),
            )
                .into_response();
        }
    };
    let now = now_ts();
    let Some(port) = state.collaboration_presence_product_port.as_ref() else {
        return Json(PeopleCollaborationPresenceSnapshot {
            schema: PEOPLE_PRESENCE_SNAPSHOT_SCHEMA,
            configured: false,
            as_of: now,
            online_count: 0,
            online: Vec::new(),
        })
        .into_response();
    };
    let local_profile_did = &presentation.profile.document().profile_did;
    let snapshot = match port.authorized_snapshot(now).await {
        Ok(snapshot) => snapshot,
        Err(error) => return home_error_response(error),
    };
    let authority = match gateway_home_system::load_configured_contact_authority_for_context(
        &state.data_dir,
        &context,
        state.collaboration_discovery_service.as_ref(),
    ) {
        Ok(authority) => authority,
        Err(error) => return home_error_response(error),
    };
    let unseen = match never_online(authority.as_ref()) {
        Ok(unseen) => unseen,
        Err(error) => return home_error_response(error),
    };
    let online = people_presence_online_records(&snapshot, local_profile_did, &unseen);
    Json(PeopleCollaborationPresenceSnapshot {
        schema: PEOPLE_PRESENCE_SNAPSHOT_SCHEMA,
        configured: true,
        as_of: now,
        online_count: online.len(),
        online,
    })
    .into_response()
}

/// Whom People and Chat do not show as online. Without contacts nobody is
/// removed or blocked.
pub(super) fn never_online(
    authority: Option<&gateway_home_system::ConfiguredContactAuthority>,
) -> anyhow::Result<std::collections::BTreeSet<String>> {
    match authority {
        None => Ok(Default::default()),
        Some(authority) => authority.store.read_only_snapshot()?.never_online(),
    }
}

pub(super) fn people_presence_online_records(
    snapshot: &crate::collaboration_presence::CollaborationPresenceSnapshot,
    local_profile_did: &str,
    unseen: &std::collections::BTreeSet<String>,
) -> Vec<PeopleCollaborationPresenceRecord> {
    snapshot
        .records()
        .iter()
        .filter(|record| record.sender_profile_did() != local_profile_did)
        .filter(|record| !unseen.contains(record.sender_profile_did()))
        .map(|record| PeopleCollaborationPresenceRecord {
            profile_did: record.sender_profile_did().to_string(),
            display_name: record.display_name().to_string(),
            handle: record.handle().map(str::to_string),
            last_seen_at: record.last_seen_at(),
            expires_at: record.expires_at(),
        })
        .collect()
}

pub(super) fn authenticated_presence_presentation_for_context(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Result<AuthenticatedPresencePresentation, HomePresenceAuthenticationError> {
    let proof_binding_id = context
        .proof_binding_id()
        .ok_or(HomePresenceAuthenticationError::Denied)?;
    let principals = crate::auth::reads::PrincipalView::read(&state.data_dir)
        .map_err(|_| HomePresenceAuthenticationError::Internal)?;
    let principal = principals
        .by_proof_binding(proof_binding_id)
        .ok_or(HomePresenceAuthenticationError::Denied)?;
    crate::auth::ensure_proof_binding_not_revoked(principal)
        .map_err(|_| HomePresenceAuthenticationError::Denied)?;
    if principal.principal_id != context.principal_id() {
        return Err(HomePresenceAuthenticationError::Denied);
    }
    let localhost_root = context.root().localhost_root();
    let profile = crate::collaboration_profile_authority::load_profile_authority(
        &state.data_dir,
        context.principal_id(),
        localhost_root,
    )
    .map_err(|_| HomePresenceAuthenticationError::Internal)?;
    let profile = profile.ok_or(HomePresenceAuthenticationError::ProfileRequired)?;
    let display_name = profile.document().display_name.trim().to_string();
    if display_name.is_empty() {
        return Err(HomePresenceAuthenticationError::Internal);
    }
    Ok(AuthenticatedPresencePresentation {
        principal_id: principal.principal_id.clone(),
        profile: profile.clone(),
        display_name,
        handle: profile.document().handle.clone(),
        principal_updated_at: principal.updated_at,
        profile_updated_at: Some(profile.document().updated_at),
    })
}

const COMMUNITY_PRESENCE_SCHEMA: &str = "elastos.community-presence/v1";
/// Inbox card actions: `community-presence-<always|open|later|never>:<request>`.
pub(super) const COMMUNITY_PRESENCE_ACTIONS: [(
    &str,
    crate::collaboration_presence_grant::PresenceDecision,
); 4] = [
    (
        "community-presence-always:",
        crate::collaboration_presence_grant::PresenceDecision::Always,
    ),
    (
        "community-presence-open:",
        crate::collaboration_presence_grant::PresenceDecision::WhileOpen,
    ),
    (
        "community-presence-later:",
        crate::collaboration_presence_grant::PresenceDecision::Later,
    ),
    (
        "community-presence-never:",
        crate::collaboration_presence_grant::PresenceDecision::Never,
    ),
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CommunityPresenceModeRequest {
    mode: String,
}

type PresenceSubject<'a> = (
    &'a crate::collaboration_presence::CollaborationPresenceProductPort,
    String,
    crate::collaboration_presence_grant::PresenceScope,
);

/// The caller's own Profile DID and Community scope, when Community exists.
fn presence_subject<'a>(
    state: &'a GatewayState,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<Option<PresenceSubject<'a>>> {
    let Some(port) = state.collaboration_presence_product_port.as_ref() else {
        return Ok(None);
    };
    let Some(profile) =
        gateway_home_system::load_profile_authority_for_context(&state.data_dir, context)?
    else {
        anyhow::bail!(say!("server.create_your_profile_before_choosing_how"));
    };
    Ok(Some((
        port,
        profile.document().profile_did.clone(),
        port.presence_scope(),
    )))
}

/// Home's worker sends what waits, and looks for requests, for the people it was
/// told about. Opening an app tells it. A Chat that stayed open while Home
/// started again is not opened again, so its questions tell the worker too.
pub(super) fn keep_contact_sync(
    service: &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    context: &HomeLaunchTokenContext,
    authority: &gateway_home_system::ConfiguredContactAuthority,
) {
    if !service.has_sync_context(authority.store.as_ref()) {
        tell_contact_sync(service, context, authority);
    }
}

/// The same for a Profile that was made or renamed while People is open.
pub(super) fn take_up_changed_profile(state: &GatewayState, context: &HomeLaunchTokenContext) {
    let service = state.collaboration_discovery_service.as_ref();
    let home = &state.data_dir;
    gateway_home_system::refresh_runtime_owned_contexts_after_profile_change(home, service);
    match gateway_home_system::load_configured_contact_authority_for_context(home, context, service)
    {
        Ok(Some(authority)) => {
            service.inspect(|service| tell_contact_sync(service, context, &authority));
        }
        Ok(None) => {}
        Err(error) => tracing::warn!("Home saved a Profile without contact sync: {error:#}"),
    }
}

fn tell_contact_sync(
    service: &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    context: &HomeLaunchTokenContext,
    authority: &gateway_home_system::ConfiguredContactAuthority,
) {
    if let Err(error) = gateway_home_system::register_configured_contact_sync_for_context(
        service,
        context,
        authority,
        now_ts(),
    ) {
        tracing::warn!("Home goes on without contact sync: {error:#}");
    }
}

/// The caller's presence state for Chat and System: `requested`,
/// `deferred`, `refused`, `hidden`, `always`, `while_open`, or none. The
/// mode only; the token never leaves the Runtime.
pub(super) fn community_presence_state(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Option<&'static str> {
    known_community_presence(state, context).ok()?
}

/// The same for a list that says when Home could not look. Where there is no
/// Community, and before a person has a Profile, it shows nobody.
pub(super) fn known_community_presence(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<Option<&'static str>> {
    let Some(port) = state.collaboration_presence_product_port.as_ref() else {
        return Ok(None);
    };
    let (data_dir, person) = (&state.data_dir, context.principal_id());
    if gateway_home_system::load_profile_authority_for_context(data_dir, context)?.is_none() {
        return Ok(None);
    }
    crate::collaboration_presence_grant::state(data_dir, person, &port.presence_scope())
}

/// Whether this person still has to say how Community shows them. No, where
/// there is no Community that could show anybody.
pub(super) fn community_question_is_open(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> bool {
    let port = state.collaboration_presence_product_port.as_ref();
    port.is_some_and(|port| port.community_joined() && port.presence_authority().is_some())
        && matches!(
            community_presence_state(state, context),
            None | Some("requested")
        )
}

/// Chat asks on Community open (`asked_by_person` false), or when the person
/// presses "Join" after "Just look". It never grants anything.
pub(super) async fn request_community_presence(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    asked_by_person: bool,
) -> anyhow::Result<()> {
    let Some((port, _, scope)) = presence_subject(state, context)? else {
        return Ok(());
    };
    if !port.community_joined() || port.presence_authority().is_none() {
        return Ok(());
    }
    crate::collaboration_presence_grant::request(
        &state.data_dir,
        context.principal_id(),
        &scope,
        asked_by_person,
        now_ts(),
    )
    .await
}

/// Chat's "Join" button in Community: opens the question again.
pub(super) async fn chat_room_community_presence_request(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, CHAT_ROOM_CAPSULE_ID) {
            Ok(context) => context,
            Err(error) => return home_error_response(error),
        };
    if let Err(error) = request_community_presence(&state, &context, true).await {
        return home_error_response(error);
    }
    community_presence_response(&state, &context)
}

pub(super) async fn system_community_presence_get(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    match require_home_launch_token_context(&state.data_dir, &headers, SYSTEM_CAPSULE_ID) {
        Ok(context) => community_presence_response(&state, &context),
        Err(error) => home_error_response(error),
    }
}

/// System → Security (Community section), any role, own grant only: `always`, `while_open` or
/// `hidden`.
pub(super) async fn system_community_presence_update(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<CommunityPresenceModeRequest>,
) -> Response {
    use crate::collaboration_presence_grant::PresenceDecision;
    let decision = match body.mode.as_str() {
        "always" => PresenceDecision::Always,
        "while_open" => PresenceDecision::WhileOpen,
        "hidden" => PresenceDecision::Hidden,
        _ => return (StatusCode::BAD_REQUEST, "unknown Community presence mode").into_response(),
    };
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, SYSTEM_CAPSULE_ID) {
            Ok(context) => context,
            Err(error) => return home_error_response(error),
        };
    if body.mode != "hidden" {
        let approval = (|| {
            let launch =
                require_home_launch_token_binding(&state.data_dir, &headers, &[SYSTEM_CAPSULE_ID])?;
            crate::api::auth_gateway::wallet_action_approval(
                &state,
                &launch,
                headers
                    .get("x-elastos-step-up-token")
                    .and_then(|v| v.to_str().ok()),
                "community.presence.grant",
                &serde_json::json!({"mode":body.mode}),
            )
        })();
        if let Err(error) = approval {
            return home_error_response(error);
        }
    }
    if let Err(error) = set_community_presence(&state, &context, decision).await {
        return home_error_response(error);
    }
    community_presence_response(&state, &context)
}

/// The only place a presence token is minted or revoked: the person's own
/// answer in Inbox or System, for the principal of that launch token.
pub(super) async fn set_community_presence(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    decision: crate::collaboration_presence_grant::PresenceDecision,
) -> anyhow::Result<()> {
    let (port, profile_did, scope) = presence_subject(state, context)?
        .ok_or_else(|| anyhow::anyhow!(say!("server.community_is_unavailable_on_this_home")))?;
    let authority = port.presence_authority().ok_or_else(|| {
        anyhow::anyhow!(say!("server.community_presence_is_not_available_on_this"))
    })?;
    let shows = matches!(
        decision,
        crate::collaboration_presence_grant::PresenceDecision::Always
            | crate::collaboration_presence_grant::PresenceDecision::WhileOpen
    );
    // A yes from now would show the person as soon as somebody rejoins.
    if shows && !port.community_joined() {
        anyhow::bail!(say!("server.this_home_has_left_community_an_owner_can"));
    }
    crate::collaboration_presence_grant::set_presence_grant(
        authority,
        &state.data_dir,
        context.principal_id(),
        &profile_did,
        &scope,
        decision,
        now_ts(),
    )
    .await?;
    // Each answer retires the previous projection and queued announcements.
    // The selected publisher prepares fresh presence under the current grant.
    port.retire_own_presence(context.principal_id(), &profile_did)?;
    Ok(())
}

fn community_presence_response(state: &GatewayState, context: &HomeLaunchTokenContext) -> Response {
    let joined = state
        .collaboration_presence_product_port
        .as_ref()
        .map(|port| port.community_joined());
    Json(serde_json::json!({
        "schema": COMMUNITY_PRESENCE_SCHEMA,
        "configured": joined.is_some(),
        "joined": joined.unwrap_or(false),
        "community_presence": community_presence_state(state, context),
    }))
    .into_response()
}

/// The Inbox card's answer, for the person signed in to Inbox only: the
/// record is that person's by construction.
pub(super) async fn answer_community_presence_request(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    action_id: &str,
) -> Option<anyhow::Result<String>> {
    let (decision, request) = COMMUNITY_PRESENCE_ACTIONS
        .iter()
        .find_map(|(prefix, decision)| Some((*decision, action_id.strip_prefix(prefix)?)))?;
    let answer = async {
        let (_, _, scope) = presence_subject(state, context)?
            .ok_or_else(|| anyhow::anyhow!(say!("server.community_is_unavailable_on_this_home")))?;
        let open = crate::collaboration_presence_grant::open_request_at(
            &state.data_dir,
            context.principal_id(),
            &scope,
        )?;
        if open.map(|at| at.to_string()).as_deref() != Some(request) {
            anyhow::bail!(say!("server.that_community_request_is_no_longer_open"));
        }
        set_community_presence(state, context, decision).await?;
        Ok(presence_answer_text(decision).to_string())
    };
    Some(answer.await)
}

/// What Inbox shows after the person answers the presence request.
fn presence_answer_text(
    decision: crate::collaboration_presence_grant::PresenceDecision,
) -> &'static str {
    use crate::collaboration_presence_grant::PresenceDecision;
    match decision {
        PresenceDecision::Always => say!("server.community_shows_you_while_your_home_is_online"),
        PresenceDecision::WhileOpen => say!("server.community_shows_you_while_community_is_open"),
        PresenceDecision::Later => say!("server.not_now_choose_join_in_community_when_you"),
        _ => say!("server.hidden_change_it_in_system_security_under"),
    }
}

const COMMUNITY_PRESENCE_REQUEST_BODY: &str =
    say!("server.community_members_would_see_your_name_your_2");

/// The open question. Home puts it into Community, with Inbox's own page.
pub(super) fn community_presence_request_notification(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Option<HomeNotificationEntrySummary> {
    let (port, _, scope) = presence_subject(state, context).ok()??;
    if !port.community_joined() {
        return None;
    }
    let issued_at = crate::collaboration_presence_grant::open_request_at(
        &state.data_dir,
        context.principal_id(),
        &scope,
    )
    .ok()??;
    // The question says which name everybody in Community would see.
    let profile = gateway_home_system::load_profile_authority_for_context(&state.data_dir, context)
        .ok()??;
    let name = profile.document().display_name.trim();
    Some(HomeNotificationEntrySummary {
        requesting_origin: None,
        request_binding: Some(serde_json::json!({ "name": name })),
        id: "community-presence:permission".to_string(),
        source_app: CHAT_ROOM_CAPSULE_ID.to_string(),
        kind: "community_presence_request".to_string(),
        title: say!("server.show_yourself_in_community").to_string(),
        body: COMMUNITY_PRESENCE_REQUEST_BODY.to_string(),
        action_ref: Some(HomeNotificationActionSummary {
            app: INBOX_CAPSULE_ID.to_string(),
            action_id: format!("{}{issued_at}", COMMUNITY_PRESENCE_ACTIONS[0].0),
        }),
        severity: "attention".to_string(),
        read: false,
        created_at: issued_at,
        asked_in: Some(CHAT_ROOM_CAPSULE_ID),
        ..Default::default()
    })
}

fn prepare_person_presence(
    port: &crate::collaboration_presence::CollaborationPresenceProductPort,
    presentation: &AuthenticatedPresencePresentation,
    grant: &crate::collaboration_presence_grant::GrantedPresence,
    now: u64,
) -> anyhow::Result<()> {
    let request_id = grant.bind_request_id(&presence_heartbeat_request_id(presentation, now)?);
    let operation = crate::collaboration_presence::presence_request_binding(
        &request_id,
        &presentation.principal_id,
        &presentation.profile,
    )?;
    port.prepare_presence(operation, &presentation.profile, now)?;
    Ok(())
}

/// Announce the people who live on this Home, from the Runtime.
///
/// Presence is a gossip announcement with a lifetime, so it has to be
/// refreshed. Everything the announcement carries is durable: the principal
/// record and its signed Profile. This publishes, once per pass, for every
/// person on the Home whose grant says "Always while Home is online", after
/// validating that person's token against the live capability store.
pub async fn publish_runtime_owned_presence(
    data_dir: &std::path::Path,
    port: &crate::collaboration_presence::CollaborationPresenceProductPort,
    now: u64,
) -> anyhow::Result<usize> {
    let pass = publish_runtime_owned_presence_pass(data_dir, port, now).await;
    // History asks the person to show themselves only after a pass that
    // read every person and found no grant; any error leaves it unknown.
    port.record_local_publication(match &pass {
        Ok((published, _)) if *published > 0 => Some(true),
        Ok((_, true)) => Some(false),
        _ => None,
    });
    pass.map(|(published, _)| published)
}

/// Returns how many people were announced and whether nobody here has any
/// presence grant.
async fn publish_runtime_owned_presence_pass(
    data_dir: &std::path::Path,
    port: &crate::collaboration_presence::CollaborationPresenceProductPort,
    now: u64,
) -> anyhow::Result<(usize, bool)> {
    if !port.community_joined() {
        return Ok((0, false));
    }
    let mut published = 0usize;
    let mut nobody_granted = true;
    let scope = port.presence_scope();
    let auth_data_dir = super::gateway_home_token::home_launch_auth_data_dir(data_dir);
    for principal in crate::auth::active_passkey_principals(data_dir)? {
        // Their new Home announces somebody who moved there.
        #[cfg(unix)]
        if crate::person_move::closed(data_dir, &principal.principal_id) {
            continue;
        }
        if crate::auth::stored_principal_record(&auth_data_dir, &principal.principal_id)?.is_none()
        {
            tracing::warn!(principal_id = %principal.principal_id,
                "Runtime presence skips principal missing from trusted auth store");
            continue;
        }
        let localhost_root = runtime_presence_principal_root(data_dir, &principal.principal_id)?;
        let found = crate::collaboration_profile_authority::load_profile_authority(
            data_dir,
            &principal.principal_id,
            &localhost_root,
        );
        let Some(profile) = crate::principal_did::or_skip_person(&principal.principal_id, found)?
        else {
            continue;
        };
        let display_name = profile.document().display_name.trim().to_string();
        if display_name.is_empty() {
            continue;
        }
        let granted = community_presence_mode(
            data_dir,
            port,
            &principal.principal_id,
            &profile,
            crate::collaboration_presence_grant::PresencePublisher::Runtime,
            now,
        )
        .await;
        let Some(granted) = granted else {
            // Someone shown only while Community is open still counts as a
            // grant on this Home for the History hint.
            if crate::collaboration_presence_grant::state(data_dir, &principal.principal_id, &scope)
                .ok()
                .flatten()
                == Some("while_open")
            {
                nobody_granted = false;
            }
            continue;
        };
        nobody_granted = false;
        let presentation = AuthenticatedPresencePresentation {
            principal_id: principal.principal_id.clone(),
            profile: profile.clone(),
            display_name: display_name.clone(),
            handle: profile.document().handle.clone(),
            principal_updated_at: principal.updated_at,
            profile_updated_at: Some(profile.document().updated_at),
        };
        prepare_person_presence(port, &presentation, &granted, now)?;
        published = published.saturating_add(1);
    }
    Ok((published, nobody_granted))
}

fn runtime_presence_principal_root(
    data_dir: &std::path::Path,
    principal_id: &str,
) -> anyhow::Result<String> {
    Ok(
        super::gateway_home_token::wallet_principal_root(data_dir, principal_id)?
            .localhost_root()
            .to_string(),
    )
}

/// The one question every publisher asks: may this publisher announce this
/// person in this Community now? `None`: not joined, no grant for this
/// publisher, not decided, unreadable, or the token no longer validates, so
/// the Home says nothing. Leaving Community stops it for everyone; Discovery
/// is a different choice and is not consulted.
pub(super) async fn community_presence_mode(
    data_dir: &std::path::Path,
    port: &crate::collaboration_presence::CollaborationPresenceProductPort,
    principal_id: &str,
    profile: &crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
    publisher: crate::collaboration_presence_grant::PresencePublisher,
    now: u64,
) -> Option<crate::collaboration_presence_grant::GrantedPresence> {
    let granted = match port.presence_authority() {
        Some(authority) if port.community_joined() => {
            crate::collaboration_presence_grant::presence_grant(
                authority,
                data_dir,
                principal_id,
                &profile.document().profile_did,
                &port.presence_scope(),
                publisher,
                now,
            )
            .await
        }
        _ => None,
    };
    if granted.is_none() {
        // A publisher-mode mismatch can leave the other publisher's grant
        // valid. The common use gate retires state only when that grant also
        // fails, including Hidden, revocation and an epoch change.
        port.retire_denied_current_presence(principal_id, &profile.document().profile_did, now)
            .await;
    }
    granted
}

fn presence_heartbeat_request_id(
    presentation: &AuthenticatedPresencePresentation,
    now: u64,
) -> anyhow::Result<String> {
    let value = serde_json::json!({
        "bucket": now / (HOME_PRESENCE_HEARTBEAT_MS / 1_000),
        "display_name": presentation.display_name,
        "handle": presentation.handle,
        "principal_id": presentation.principal_id,
        "principal_updated_at": presentation.principal_updated_at,
        "profile_updated_at": presentation.profile_updated_at,
    });
    let mut digest = Sha256::new();
    digest.update(HOME_PRESENCE_REQUEST_ID_DOMAIN);
    digest.update([0]);
    digest.update(serde_json::to_vec(&value)?);
    Ok(format!("presence:{}", hex::encode(digest.finalize())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn r4_presence_pass_skips_missing_auth_record() {
        const ID: &str = "person:local:d27da763b7a38c5ef54051faf2ce09ef";
        let child = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        for dir in [child.path(), parent.path()] {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        elastos_identity::load_or_create_did(child.path()).unwrap();
        let now = crate::auth::now_ts();
        let mut agent = None;
        for credential in ["r4-presence-missing", "r4-presence-agent"] {
            let binding = elastos_runtime::auth::ProofBinding::passkey_webauthn(
                elastos_runtime::auth::PasskeyWebAuthnBinding {
                    credential_id: credential.into(),
                    public_key: "r4-key".into(),
                    sign_count: 1,
                    user_verified: true,
                    origin: "https://elastos.elacitylabs.com".into(),
                    rp_id: "elastos.elacitylabs.com".into(),
                    created_at: now,
                    last_used_at: now,
                    revoked_at: None,
                },
            );
            let id =
                crate::auth::passkey_credential_principal_id("elastos.elacitylabs.com", credential)
                    .unwrap();
            let record = crate::auth::upsert_principal_for_binding_as_role_named(
                child.path(),
                binding,
                id,
                crate::auth::RuntimePrincipalRole::Admin,
                Some("R4 Agent"),
                now,
            )
            .unwrap();
            if credential == "r4-presence-agent" {
                agent = Some(record);
            }
        }
        let agent = agent.unwrap();
        assert_eq!(agent.principal_id, ID);
        let protection = crate::auth::store_test_principal_root_protection(child.path(), ID);
        let profile = crate::collaboration_profile_authority::update_profile_authority(
            child.path(),
            ID,
            &protection.localhost_root,
            &agent.proof_binding_id,
            "R4 Agent",
            None,
            now,
        )
        .unwrap();
        elastos_identity::load_or_create_did(parent.path()).unwrap();
        crate::auth::upsert_principal_for_binding_as_role_named(
            parent.path(),
            agent.proof_binding.clone(),
            ID.into(),
            crate::auth::RuntimePrincipalRole::Admin,
            Some("R4 Agent"),
            now,
        )
        .unwrap();
        let _auth_dir =
            super::super::gateway_home_token::set_test_home_launch_auth_data_dir(parent.path());
        let chat = crate::collaboration_product::test_chat_product_port(
            child.path(),
            "r4-presence",
            "community",
        );
        let authority = crate::collaboration_presence_grant::test_authority();
        let port = crate::collaboration_presence::CollaborationPresenceProductPort::new(
            chat.test_core().clone(),
        )
        .unwrap()
        .with_presence_authority(authority.clone());
        crate::collaboration_presence_grant::set_presence_grant(
            &authority,
            child.path(),
            ID,
            &profile.document().profile_did,
            &port.presence_scope(),
            crate::collaboration_presence_grant::PresenceDecision::Always,
            now,
        )
        .await
        .unwrap();
        let result = publish_runtime_owned_presence_pass(child.path(), &port, now)
            .await
            .unwrap();
        assert_eq!(
            result.0, 1,
            "R4 valid profile publishes after a missing auth record"
        );
        let pending = port.pending_outgoing_presences(now).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending[0].sender_profile_did(),
            profile.document().profile_did
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn r4_presence_pass_skips_remote_principal_before_root_lookup() {
        const REMOTE: &str = "remote:9c2e4a6b8d0f13572468ace0bdf13579";
        const LOCAL: &str = "person:local:d27da763b7a38c5ef54051faf2ce09ef";
        let child = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        for dir in [child.path(), parent.path()] {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        elastos_identity::load_or_create_did(child.path()).unwrap();
        elastos_identity::load_or_create_did(parent.path()).unwrap();
        let now = crate::auth::now_ts();
        let role = crate::auth::RuntimePrincipalRole::Admin;
        let mut local = None;
        for (credential, id) in [("r4-presence-remote", REMOTE), ("r4-presence-agent", LOCAL)] {
            let binding = elastos_runtime::auth::ProofBinding::passkey_webauthn(
                elastos_runtime::auth::PasskeyWebAuthnBinding {
                    credential_id: credential.into(),
                    public_key: "r4-key".into(),
                    sign_count: 1,
                    user_verified: true,
                    origin: "https://elastos.elacitylabs.com".into(),
                    rp_id: "elastos.elacitylabs.com".into(),
                    created_at: now,
                    last_used_at: now,
                    revoked_at: None,
                },
            );
            let upsert = |dir: &std::path::Path, binding| {
                crate::auth::upsert_principal_for_binding_as_role_named(
                    dir,
                    binding,
                    id.into(),
                    role,
                    Some("R4"),
                    now,
                )
                .unwrap()
            };
            let record = upsert(child.path(), binding);
            if id == LOCAL {
                upsert(parent.path(), record.proof_binding.clone());
                local = Some(record);
            }
        }
        let local = local.unwrap();
        let protection = crate::auth::store_test_principal_root_protection(child.path(), LOCAL);
        let profile = crate::collaboration_profile_authority::update_profile_authority(
            child.path(),
            LOCAL,
            &protection.localhost_root,
            &local.proof_binding_id,
            "R4",
            None,
            now,
        )
        .unwrap();
        let _auth_dir =
            super::super::gateway_home_token::set_test_home_launch_auth_data_dir(parent.path());
        let chat = crate::collaboration_product::test_chat_product_port(
            child.path(),
            "r4-rm",
            "community",
        );
        let authority = crate::collaboration_presence_grant::test_authority();
        let port = crate::collaboration_presence::CollaborationPresenceProductPort::new(
            chat.test_core().clone(),
        )
        .unwrap()
        .with_presence_authority(authority.clone());
        crate::collaboration_presence_grant::set_presence_grant(
            &authority,
            child.path(),
            LOCAL,
            &profile.document().profile_did,
            &port.presence_scope(),
            crate::collaboration_presence_grant::PresenceDecision::Always,
            now,
        )
        .await
        .unwrap();
        let result = publish_runtime_owned_presence_pass(child.path(), &port, now).await;
        assert!(
            matches!(result, Ok((1, false))),
            "R4 presence skips the remote principal and publishes the local one: {result:?}"
        );
        let pending = port.pending_outgoing_presences(now).unwrap();
        let senders: Vec<&str> = pending.iter().map(|p| p.sender_profile_did()).collect();
        assert_eq!(senders, [profile.document().profile_did.as_str()]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn r4_agent_root_profile_is_read_and_the_pass_refuses_a_quarantined_passkey() {
        // The pass itself cannot be driven with a valid agent. It walks
        // `active_passkey_principals` inside `publish_runtime_owned_presence_pass`,
        // and an agent record is not a passkey, so that loop never sees it.
        // This row drives the two functions the pass calls for a valid agent:
        // the stored root, then the profile at that root. The pass itself is
        // driven afterwards with a passkey id stored as Agent, which load
        // quarantines.
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        let now = crate::auth::now_ts();
        let agent = crate::auth::valid_agent::plant(dir.path());
        let root = crate::auth::valid_agent::ROOT;
        crate::auth::store_test_principal_root_protection_for(
            dir.path(),
            &agent.principal_id,
            root,
        );
        let profile = crate::collaboration_profile_authority::test_plant_profile_authority(
            dir.path(),
            &agent.principal_id,
            root,
            "R4 Agent",
            None,
            now,
        )
        .unwrap();
        assert_eq!(profile.document().display_name, "R4 Agent");
        assert_eq!(
            runtime_presence_principal_root(dir.path(), &agent.principal_id).unwrap(),
            root
        );
        assert!(
            crate::collaboration_profile_authority::load_profile_authority(
                dir.path(),
                &agent.principal_id,
                root,
            )
            .unwrap()
            .is_some()
        );
        let path = crate::collaboration_profile_authority::profile_authority_path(dir.path(), root)
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let opened = crate::collaboration_profile_authority::load_profile_authority(
            dir.path(),
            &agent.principal_id,
            root,
        );
        assert!(
            matches!(&opened, Err(error) if error.to_string() == "profile authority bundle must be a regular file"),
            "R4 presence looked up the Agent profile under {root}: {opened:?}"
        );

        // A passkey id cannot be an agent id. Kind Agent on it is quarantined.
        // The pass calls wallet_principal_root, which returns one generic
        // refusal. Resolve, the call underneath, still names the quarantine.
        const ID: &str = "person:local:d27da763b7a38c5ef54051faf2ce09ef";
        let binding = elastos_runtime::auth::ProofBinding::passkey_webauthn(
            elastos_runtime::auth::PasskeyWebAuthnBinding {
                credential_id: "r4-presence-agent".into(),
                public_key: "r4-key".into(),
                sign_count: 1,
                user_verified: true,
                origin: "https://elastos.elacitylabs.com".into(),
                rp_id: "elastos.elacitylabs.com".into(),
                created_at: now,
                last_used_at: now,
                revoked_at: None,
            },
        );
        crate::auth::upsert_principal_for_binding_as_role_named(
            dir.path(),
            binding,
            ID.into(),
            crate::auth::RuntimePrincipalRole::Admin,
            Some("R4 Agent"),
            now,
        )
        .unwrap();
        crate::auth::r4_fixture::set_kind(
            dir.path(),
            ID,
            crate::auth::PrincipalKind::Agent,
            "localhost://UsersAI/5dca74bd48d800a148776e87",
        );
        let auth_dir = super::super::gateway_home_token::home_launch_auth_data_dir(dir.path());
        let cause = crate::auth::ResolvedPrincipalRoot::resolve(dir.path(), &auth_dir, ID);
        assert!(
            cause.as_ref().is_err_and(|error| {
                error.to_string() == "quarantined agent record: agent kind binding mismatch"
            }),
            "a passkey id stored as Agent is quarantined before a Users profile: {cause:?}"
        );
        let chat = crate::collaboration_product::test_chat_product_port(
            dir.path(),
            "r4-agent-root",
            "community",
        );
        let port = crate::collaboration_presence::CollaborationPresenceProductPort::new(
            chat.test_core().clone(),
        )
        .unwrap();
        let result = publish_runtime_owned_presence_pass(dir.path(), &port, now).await;
        let refusal = result.expect_err("the pass refuses the quarantined passkey agent");
        assert_eq!(
            refusal.to_string(),
            "Wallet authority principal root unresolved",
            "the pass returns the wallet root refusal for that quarantined record"
        );
    }
    #[cfg(unix)]
    #[test]
    fn r4_runtime_presence_uses_stored_root() {
        use crate::auth::r4_fixture::{store, AGENT_ROOT, HUMAN_ROOT, ID};
        use crate::auth::PrincipalKind;
        let missing = tempfile::tempdir().unwrap();
        assert_eq!(
            runtime_presence_principal_root(missing.path(), ID)
                .unwrap_err()
                .to_string(),
            "Wallet authority principal root unresolved"
        );
        for (kind, expected) in [
            (PrincipalKind::Agent, AGENT_ROOT),
            (PrincipalKind::Human, HUMAN_ROOT),
        ] {
            let dir = tempfile::tempdir().unwrap();
            store(dir.path(), kind);
            assert_eq!(
                runtime_presence_principal_root(
                    dir.path(),
                    crate::auth::r4_fixture::principal_id(kind)
                )
                .unwrap(),
                expected,
                "R4 runtime presence root"
            );
        }
    }

    use crate::collaboration_profile_authority::signed_profile_document_for_test;
    use ed25519_dalek::SigningKey;
    use elastos_runtime::signature::generate_keypair;

    fn test_profile(
        display_name: &str,
        handle: Option<&str>,
    ) -> crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument {
        let profile_key = generate_keypair().0;
        let device_key = generate_keypair().0;
        signed_profile_document_for_test(
            &profile_key,
            display_name,
            handle,
            1,
            None,
            1,
            vec![crate::crypto::encode_signing_key_did(&device_key)],
        )
        .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn runtime_presence_publishes_from_durable_state_without_a_session() {
        // Presence used to require a signed-in browser tab, so two running
        // Homes showed each other Offline with nobody looking. Everything
        // the announcement carries is on disk, so a Home with no Profile
        // has nothing to say and a Home with one says it unprompted.
        let temp = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        elastos_identity::load_or_create_did(temp.path()).unwrap();

        // No principals yet: nothing to announce, and no error.
        let none = crate::auth::active_passkey_principals(temp.path()).unwrap();
        assert!(none.is_empty());

        let now_created = crate::auth::now_ts();
        let rp_id = "elastos.elacitylabs.com";
        let credential_id = "presence-runtime-passkey";
        let binding = elastos_runtime::auth::ProofBinding::passkey_webauthn(
            elastos_runtime::auth::PasskeyWebAuthnBinding {
                credential_id: credential_id.to_string(),
                public_key: "presence-runtime-public-key".to_string(),
                sign_count: 1,
                user_verified: true,
                origin: "https://elastos.elacitylabs.com".to_string(),
                rp_id: rp_id.to_string(),
                created_at: now_created,
                last_used_at: now_created,
                revoked_at: None,
            },
        );
        let principal_id =
            crate::auth::passkey_credential_principal_id(rp_id, credential_id).unwrap();
        let principal = crate::auth::upsert_principal_for_binding_as_role_named(
            temp.path(),
            binding,
            principal_id.clone(),
            crate::auth::RuntimePrincipalRole::Admin,
            Some("Runtime Announced"),
            now_created,
        )
        .unwrap();
        let protection =
            crate::auth::store_test_principal_root_protection(temp.path(), &principal.principal_id);
        crate::collaboration_profile_authority::update_profile_authority(
            temp.path(),
            &principal.principal_id,
            &protection.localhost_root,
            &principal.proof_binding_id,
            "Runtime Announced",
            None,
            crate::auth::now_ts(),
        )
        .unwrap();
        let principal_id = principal.principal_id.as_str();

        // The presentation the Runtime would announce comes entirely from
        // the stored principal and its signed Profile.
        let principals = crate::auth::active_passkey_principals(temp.path()).unwrap();
        assert_eq!(principals.len(), 1);
        let profile = crate::collaboration_profile_authority::load_profile_authority(
            temp.path(),
            principal_id,
            &protection.localhost_root,
        )
        .unwrap()
        .expect("the Profile is on disk");
        assert_eq!(profile.document().display_name, "Runtime Announced");

        let presentation = AuthenticatedPresencePresentation {
            principal_id: principals[0].principal_id.clone(),
            profile: profile.clone(),
            display_name: profile.document().display_name.clone(),
            handle: profile.document().handle.clone(),
            principal_updated_at: principals[0].updated_at,
            profile_updated_at: Some(profile.document().updated_at),
        };
        let now = crate::auth::now_ts();
        let request_id = presence_heartbeat_request_id(&presentation, now).unwrap();
        crate::collaboration_presence::presence_request_binding(
            &request_id,
            &presentation.principal_id,
            &presentation.profile,
        )
        .expect("a Runtime-built presence announcement binds like a browser's");
    }

    fn presence_test_network_profile(
        signing_key: &SigningKey,
        network_id: &str,
    ) -> crate::collaboration_network::VerifiedCollaborationNetworkProfile {
        let signer_did = crate::crypto::encode_signing_key_did(signing_key);
        let payload = crate::collaboration_network::CollaborationNetworkProfile {
            schema: crate::collaboration_network::COLLABORATION_NETWORK_PROFILE_SCHEMA.to_string(),
            network_id: network_id.to_string(),
            revision: 1,
            previous_profile_sha256: None,
            signer_did: signer_did.clone(),
            bootstrap_peers: Vec::new(),
            default_conversation: None,
        };
        let payload_bytes =
            crate::collaboration_network::canonical_collaboration_network_profile_payload_bytes(
                &payload,
            )
            .unwrap();
        let (signature, envelope_signer_did) = crate::crypto::domain_separated_sign(
            signing_key,
            crate::collaboration_network::COLLABORATION_NETWORK_PROFILE_SIGNATURE_DOMAIN,
            &payload_bytes,
        );
        let bytes = serde_json::to_vec(
            &serde_json::to_value(
                crate::collaboration_network::SignedCollaborationNetworkProfile {
                    payload,
                    signature,
                    signer_did: envelope_signer_did,
                },
            )
            .unwrap(),
        )
        .unwrap();
        match crate::collaboration_network::validate_collaboration_network_profile(
            Some(&bytes),
            network_id,
            &[signer_did],
            None,
        )
        .unwrap()
        {
            crate::collaboration_network::CollaborationNetworkProfileMode::Configured(profile) => {
                profile
            }
            crate::collaboration_network::CollaborationNetworkProfileMode::Isolated => {
                panic!("configured discovery profile expected")
            }
        }
    }

    /// Announcing from the Runtime means announcing whenever this Home is up,
    /// so the person's own Community choice is what stands between them and
    /// being announced around the clock. Joining Community is automatic, so
    /// it is not that choice; Discovery is a different one. Leaving Community
    /// stops it for everyone on the Home.
    #[cfg(unix)]
    #[tokio::test]
    async fn runtime_presence_follows_the_persons_community_choice_not_discovery() {
        const NETWORK: &str = "presence-runtime-opt-in";
        let temp = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        elastos_identity::load_or_create_did(temp.path()).unwrap();

        let now_created = crate::auth::now_ts();
        let rp_id = "elastos.elacitylabs.com";
        let credential_id = "presence-opt-in-passkey";
        let binding = elastos_runtime::auth::ProofBinding::passkey_webauthn(
            elastos_runtime::auth::PasskeyWebAuthnBinding {
                credential_id: credential_id.to_string(),
                public_key: "presence-opt-in-public-key".to_string(),
                sign_count: 1,
                user_verified: true,
                origin: "https://elastos.elacitylabs.com".to_string(),
                rp_id: rp_id.to_string(),
                created_at: now_created,
                last_used_at: now_created,
                revoked_at: None,
            },
        );
        let principal_id =
            crate::auth::passkey_credential_principal_id(rp_id, credential_id).unwrap();
        let principal = crate::auth::upsert_principal_for_binding_as_role_named(
            temp.path(),
            binding,
            principal_id,
            crate::auth::RuntimePrincipalRole::Admin,
            Some("Quiet By Default"),
            now_created,
        )
        .unwrap();
        let protection =
            crate::auth::store_test_principal_root_protection(temp.path(), &principal.principal_id);
        crate::collaboration_profile_authority::update_profile_authority(
            temp.path(),
            &principal.principal_id,
            &protection.localhost_root,
            &principal.proof_binding_id,
            "Quiet By Default",
            None,
            crate::auth::now_ts(),
        )
        .unwrap();
        let profile = crate::collaboration_profile_authority::load_profile_authority(
            temp.path(),
            &principal.principal_id,
            &protection.localhost_root,
        )
        .unwrap()
        .expect("the Profile is on disk");
        let local_device_did =
            crate::collaboration_profile_authority::load_existing_device_did(temp.path())
                .unwrap()
                .expect("the Home has a device identity");

        let (trusted_key, _) = generate_keypair();
        let network_profile = presence_test_network_profile(&trusted_key, NETWORK);
        let chat =
            crate::collaboration_product::test_chat_product_port(temp.path(), NETWORK, "community");
        let authority = crate::collaboration_presence_grant::test_authority();
        let port = crate::collaboration_presence::CollaborationPresenceProductPort::new(
            chat.test_core().clone(),
        )
        .unwrap()
        .with_presence_authority(authority.clone());
        let scope = port.presence_scope();
        let decide = |decision| {
            crate::collaboration_presence_grant::set_presence_grant(
                &authority,
                temp.path(),
                &principal.principal_id,
                &profile.document().profile_did,
                &scope,
                decision,
                crate::auth::now_ts(),
            )
        };
        use crate::collaboration_presence_grant::PresenceDecision;
        let now = crate::auth::now_ts();

        // A joined Home whose person has not chosen yet stays quiet, and
        // History learns that nobody here chose to be shown.
        assert_eq!(port.local_publication(), None);
        assert_eq!(
            publish_runtime_owned_presence(temp.path(), &port, now)
                .await
                .unwrap(),
            0
        );
        assert_eq!(port.local_publication(), Some(false));

        // Discovery is a different choice: switching it on announces nobody.
        let store = crate::collaboration_contact_store::CollaborationContactStore::new(
            temp.path(),
            &principal.principal_id,
            &protection.localhost_root,
            network_profile,
            &profile,
            &local_device_did,
        )
        .unwrap();
        store.set_discovery_enabled(true, now).unwrap();
        assert_eq!(
            publish_runtime_owned_presence(temp.path(), &port, now)
                .await
                .unwrap(),
            0
        );

        // Only while Community is open: the timer still says nothing, but a
        // grant exists on this Home.
        store.set_discovery_enabled(false, now).unwrap();
        decide(PresenceDecision::WhileOpen).await.unwrap();
        assert_eq!(
            publish_runtime_owned_presence(temp.path(), &port, now)
                .await
                .unwrap(),
            0
        );
        assert_eq!(port.local_publication(), None);

        // Always, with Discovery off: the Runtime now announces them
        // without a browser open.
        decide(PresenceDecision::Always).await.unwrap();
        assert_eq!(
            publish_runtime_owned_presence(temp.path(), &port, now)
                .await
                .unwrap(),
            1
        );
        assert_eq!(port.local_publication(), Some(true));
        let prepared = port.pending_outgoing_presences(now).unwrap();
        assert_eq!(prepared.len(), 1);
        assert_eq!(
            prepared[0].sender_profile_did(),
            profile.document().profile_did
        );
        assert!(prepared[0].expires_at() <= now + crate::collaboration_presence::PRESENCE_TTL_SECS);
        port.project_prepared_presence(&prepared[0], now).unwrap();
        assert_eq!(port.snapshot(now).unwrap().records().len(), 1);
        // Presence is not a post: it leaves no replay tombstone behind.
        assert_eq!(chat.test_core().summary().unwrap().replay_tombstones, 0);

        // The next publisher pass retires both local and queued presence.
        decide(PresenceDecision::Hidden).await.unwrap();
        assert_eq!(
            publish_runtime_owned_presence(temp.path(), &port, now + 15)
                .await
                .unwrap(),
            0
        );
        assert!(port.snapshot(now + 15).unwrap().records().is_empty());
        assert!(chat
            .test_core()
            .pending_outgoing(now + 15)
            .unwrap()
            .is_empty());
        decide(PresenceDecision::Always).await.unwrap();

        // Without the Runtime's capability manager no grant is honoured.
        let unmanaged = crate::collaboration_presence::CollaborationPresenceProductPort::new(
            chat.test_core().clone(),
        )
        .unwrap();
        assert_eq!(
            publish_runtime_owned_presence(temp.path(), &unmanaged, now + 15)
                .await
                .unwrap(),
            0
        );

        // Leaving Community stops it for everyone, whatever they chose.
        chat.test_core().set_community_joined(false).unwrap();
        assert_eq!(
            publish_runtime_owned_presence(temp.path(), &port, now + 30)
                .await
                .unwrap(),
            0
        );
    }

    #[test]
    fn presence_texts_name_where_the_setting_is() {
        // The setting is the Community section of System → Security; there
        // is no System → Community page.
        use crate::collaboration_presence_grant::PresenceDecision;
        let texts = [
            presence_answer_text(PresenceDecision::Later),
            presence_answer_text(PresenceDecision::Never),
            COMMUNITY_PRESENCE_REQUEST_BODY,
            crate::collaboration_release_network::COMMUNITY_LEFT_DETAIL,
        ];
        for text in texts {
            assert!(!text.contains("System → Community"), "{text}");
            assert!(!text.contains("Tap "), "device-neutral: {text}");
        }
        for text in &texts[1..] {
            assert!(
                text.contains("System → Security, under Community"),
                "{text}"
            );
        }
    }

    #[test]
    fn request_id_coalesces_one_profile_per_bucket_and_changes_with_presentation() {
        let first = AuthenticatedPresencePresentation {
            principal_id: "principal:one".to_string(),
            profile: test_profile("Alice", Some("alice")),
            display_name: "Alice".to_string(),
            handle: Some("alice".to_string()),
            principal_updated_at: 7,
            profile_updated_at: Some(11),
        };
        let inside_bucket = presence_heartbeat_request_id(&first, 30).unwrap();
        assert_eq!(
            inside_bucket,
            presence_heartbeat_request_id(&first, 44).unwrap()
        );
        assert_ne!(
            inside_bucket,
            presence_heartbeat_request_id(&first, 45).unwrap()
        );
        let changed = AuthenticatedPresencePresentation {
            principal_id: first.principal_id.clone(),
            profile: test_profile("Alice Updated", Some("alice")),
            display_name: "Alice Updated".to_string(),
            handle: first.handle.clone(),
            principal_updated_at: first.principal_updated_at,
            profile_updated_at: Some(12),
        };
        assert_ne!(
            inside_bucket,
            presence_heartbeat_request_id(&changed, 44).unwrap()
        );
    }

    /// A stored passkey principal with a signed Profile, plus its GatewayState.
    fn stored_presence_fixture(
        temp: &std::path::Path,
    ) -> (GatewayState, crate::auth::PrincipalRecord) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(temp, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        elastos_identity::load_or_create_did(temp).unwrap();
        let now = crate::auth::now_ts();
        let rp_id = "elastos.elacitylabs.com";
        let credential_id = "presence-stored-root";
        let binding = elastos_runtime::auth::ProofBinding::passkey_webauthn(
            elastos_runtime::auth::PasskeyWebAuthnBinding {
                credential_id: credential_id.to_string(),
                public_key: "presence-stored-root-public-key".to_string(),
                sign_count: 1,
                user_verified: true,
                origin: "https://elastos.elacitylabs.com".to_string(),
                rp_id: rp_id.to_string(),
                created_at: now,
                last_used_at: now,
                revoked_at: None,
            },
        );
        let principal_id =
            crate::auth::passkey_credential_principal_id(rp_id, credential_id).unwrap();
        let principal = crate::auth::upsert_principal_for_binding_as_role_named(
            temp,
            binding,
            principal_id,
            crate::auth::RuntimePrincipalRole::Admin,
            Some("Stored Presence"),
            now,
        )
        .unwrap();
        let protection =
            crate::auth::store_test_principal_root_protection(temp, &principal.principal_id);
        crate::collaboration_profile_authority::update_profile_authority(
            temp,
            &principal.principal_id,
            &protection.localhost_root,
            &principal.proof_binding_id,
            "Stored Presence",
            None,
            crate::auth::now_ts(),
        )
        .unwrap();
        let state = GatewayState {
            carrier_endpoint: None,
            provider_registry: None,
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: std::sync::Arc::new(std::sync::OnceLock::new()),
            cache_dir: temp.to_path_buf(),
            data_dir: temp.to_path_buf(),
        };
        (state, principal)
    }

    #[cfg(unix)]
    #[test]
    fn a_presence_context_without_a_stored_root_is_refused_before_the_id_rule() {
        let temp = tempfile::tempdir().unwrap();
        let (state, principal) = stored_presence_fixture(temp.path());
        let unstored = HomeLaunchTokenContext::for_test(
            "person:local:presence-no-stored-record",
            "session",
            Some("proof:no-stored-record".to_string()),
            "grant",
            crate::auth::PrincipalKind::Human,
        );
        assert!(
            matches!(
                authenticated_presence_presentation_for_context(&state, &unstored),
                Err(HomePresenceAuthenticationError::Denied)
            ),
            "a principal with no stored record is refused"
        );
        let fixture_root = HomeLaunchTokenContext::for_test(
            principal.principal_id.clone(),
            "session",
            Some(principal.proof_binding_id.clone()),
            "grant",
            crate::auth::PrincipalKind::Human,
        );
        assert!(
            matches!(
                authenticated_presence_presentation_for_context(&state, &fixture_root),
                Err(HomePresenceAuthenticationError::Internal)
            ),
            "a context root no stored record backs is refused, not served from the id-rule root"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_stored_presence_principal_keeps_its_stored_profile_presentation() {
        let temp = tempfile::tempdir().unwrap();
        let (state, principal) = stored_presence_fixture(temp.path());
        let root = crate::auth::ResolvedPrincipalRoot::resolve(
            temp.path(),
            temp.path(),
            &principal.principal_id,
        )
        .unwrap();
        let context = HomeLaunchTokenContext::resolved(
            root,
            "session".to_string(),
            Some(principal.proof_binding_id.clone()),
            "grant".to_string(),
        );
        let Ok(presentation) = authenticated_presence_presentation_for_context(&state, &context)
        else {
            panic!("a stored principal must present its signed Profile");
        };
        assert_eq!(presentation.display_name, "Stored Presence");
        assert_eq!(presentation.principal_id, principal.principal_id);
    }

    #[test]
    fn a_removed_contact_presence_keeps_the_frozen_name() {
        let snapshot =
            crate::collaboration_presence::CollaborationPresenceSnapshot::for_test(vec![
                crate::collaboration_presence::CollaborationPresenceSnapshotRecord::for_test_named(
                    "did:key:zbob",
                    "Bob Renamed",
                    Some("new"),
                    10,
                    40,
                ),
                crate::collaboration_presence::CollaborationPresenceSnapshotRecord::for_test_named(
                    "did:key:zalice",
                    "Alice",
                    Some("alice"),
                    10,
                    40,
                ),
            ]);
        let unseen = ["did:key:zbob".to_string()].into();
        let online = people_presence_online_records(&snapshot, "did:key:zlocal", &unseen);
        assert_eq!(online.len(), 1);
        assert_eq!(online[0].display_name, "Alice");
        assert_eq!(online[0].handle.as_deref(), Some("alice"));
        assert_eq!(online[0].profile_did, "did:key:zalice");
        let source = include_str!("gateway_collaboration_presence.rs");
        let production = source.split("#[cfg(test)]").next().unwrap();
        assert!(
            production
                .contains("people_presence_online_records(&snapshot, local_profile_did, &unseen)"),
            "People presence drops a removed contact from the online list"
        );
    }
}
