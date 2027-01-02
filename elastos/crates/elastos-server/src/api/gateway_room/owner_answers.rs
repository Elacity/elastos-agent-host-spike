//! What the owner of a room decides and how a room session starts.

use super::*;

pub(in super::super) async fn chat_room_session_start(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let launch = match gateway_home_token::require_home_launch_grant(
        &state.data_dir,
        &headers,
        CHAT_ROOM_CAPSULE_ID,
    ) {
        Ok(context) => context,
        Err(err) => return room_service_error_response(err),
    };
    let context = launch.context.clone();
    // Chat asks once, on Community open; a refusal or an open card is kept.
    use gateway_collaboration_presence::{community_presence_state, request_community_presence};
    let _ = request_community_presence(&state, &context, false).await;
    let community_presence = community_presence_state(&state, &context);
    let secure = request_uses_tls(&headers);
    let data_dir = state.data_dir.clone();
    let transport = room_transport_view(&state);
    let port = state.collaboration_chat_product_port.clone();
    let discovery_service = state.collaboration_discovery_service.clone();
    let presence_snapshot = match state.collaboration_presence_product_port.as_ref() {
        Some(port) => port.authorized_snapshot(now_ts()).await.ok(),
        None => None,
    };
    match tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let output = if port.is_some() {
            start_configured_chat_room_session(&data_dir, &ChatPerson::of(&launch))?
        } else {
            start_chat_room_session(&data_dir, &ChatPerson::of(&launch))?
        };
        let configured = port.is_some();
        let mut poll = match port {
            Some(port) => port.conversation_poll(&data_dir, &output.token, 0)?,
            None => crate::room_service::room_poll(&data_dir, &output.token, 0)?,
        };
        let mut cards = None;
        // The configured shared room refreshes only already-verified signed
        // Profile names here. The plain room keeps its server-stamped
        // home-session and guest names.
        if configured {
            let authority = gateway_home_system::load_configured_contact_authority_for_context(
                &data_dir,
                &context,
                discovery_service.as_ref(),
            )?;
            let read_snapshot = match authority.as_ref() {
                Some(authority) => Some(authority.store.read_only_snapshot()?),
                None => None,
            };
            let contact_snapshot = match read_snapshot.as_ref() {
                Some(snapshot) => Some(snapshot.snapshot()?),
                None => None,
            };
            let summary = crate::room_service::load_summary(&data_dir).ok();
            let local_identity = room_local_profile_identity(&data_dir, &context);
            let names = room_profile_attribution_names_from_snapshot(
                authority.as_ref(),
                contact_snapshot.as_ref(),
                summary.as_ref(),
                local_identity
                    .as_ref()
                    .map(|(did, name)| (did.as_str(), name.as_str())),
            );
            apply_profile_attribution_to_room_poll(&mut poll, &names);
            cards = Some(participant_card_directory(
                read_snapshot.as_ref(),
                presence_snapshot.as_ref(),
                local_identity.as_ref().map(|(did, _)| did.as_str()),
            )?);
        }
        poll.transport = transport;
        Ok((output, poll, cards))
    })
    .await
    {
        Ok(Ok((output, poll, cards))) => {
            let mut poll = GatewayRoomPollView::from(poll);
            if let Some(cards) = cards.as_ref() {
                poll.apply_participant_cards(cards);
            }
            poll.community_presence = community_presence;
            let mut response = Json(ChatRoomSessionStartResponse {
                status: "connected".to_string(),
                display_name: output.display_name,
                expires_at: output.expires_at,
                poll,
            })
            .into_response();
            match set_room_session_cookie_header(&output.token, output.max_age_secs, secure) {
                Ok(cookie) => {
                    response.headers_mut().append(SET_COOKIE, cookie);
                    response
                }
                Err(err) => room_service_error_response(err),
            }
        }
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

pub(in super::super) async fn chat_room_request_approve(
    State(state): State<GatewayState>,
    Path(request_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    let launch =
        match require_home_launch_token_binding(&state.data_dir, &headers, &[CHAT_ROOM_CAPSULE_ID])
        {
            Ok(launch) => launch,
            Err(err) => return room_service_error_response(err),
        };
    if let Err(err) = ensure_admin_context(&state.data_dir, &launch.context) {
        return room_service_error_response(err);
    }
    if let Err(err) = crate::api::auth_gateway::wallet_action_approval(
        &state,
        &launch,
        headers
            .get("x-elastos-step-up-token")
            .and_then(|v| v.to_str().ok()),
        "inbox.approve",
        &serde_json::json!({"action_id":format!("room-approve-request:{request_id}")}),
    ) {
        return room_service_error_response(err);
    }
    let data_dir = state.data_dir.clone();
    match tokio::task::spawn_blocking(move || {
        ensure_admin_context(&data_dir, &launch.context)?;
        let outcome = crate::room_service::approve_request(&data_dir, &request_id)?;
        let summary = crate::room_service::load_summary(&data_dir).unwrap_or_default();
        let _ = crate::notifications::sync_room_notifications(&data_dir, &summary);
        Ok::<_, anyhow::Error>(outcome)
    })
    .await
    {
        Ok(Ok(Some(output))) => Json(output).into_response(),
        Ok(Ok(None)) => (StatusCode::NOT_FOUND, "web guest request not found").into_response(),
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

pub(in super::super) async fn chat_room_request_deny(
    State(state): State<GatewayState>,
    Path(request_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, CHAT_ROOM_CAPSULE_ID) {
            Ok(context) => context,
            Err(err) => return room_service_error_response(err),
        };
    chat_request_deny_for(&state, context, request_id).await
}

pub(in super::super) async fn chat_request_deny_for(
    state: &GatewayState,
    context: HomeLaunchTokenContext,
    request_id: String,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    let data_dir = state.data_dir.clone();
    match tokio::task::spawn_blocking(move || {
        ensure_admin_context(&data_dir, &context)?;
        let outcome = crate::room_service::deny_request(
            &data_dir,
            &request_id,
            say!("server.denied_from_chat"),
        )?;
        let summary = crate::room_service::load_summary(&data_dir).unwrap_or_default();
        let _ = crate::notifications::sync_room_notifications(&data_dir, &summary);
        Ok::<_, anyhow::Error>(outcome)
    })
    .await
    {
        Ok(Ok(Some(output))) => Json(output).into_response(),
        Ok(Ok(None)) => (StatusCode::NOT_FOUND, "web guest request not found").into_response(),
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

pub(in super::super) async fn chat_room_guest_kick(
    State(state): State<GatewayState>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, CHAT_ROOM_CAPSULE_ID) {
            Ok(context) => context,
            Err(err) => return room_service_error_response(err),
        };
    chat_guest_kick_for(&state, context, session_id).await
}

pub(in super::super) async fn chat_guest_kick_for(
    state: &GatewayState,
    context: HomeLaunchTokenContext,
    session_id: String,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    let data_dir = state.data_dir.clone();
    match tokio::task::spawn_blocking(move || {
        ensure_admin_context(&data_dir, &context)?;
        let outcome = crate::room_service::revoke_guest_session_by_id(&data_dir, &session_id)?;
        let summary = crate::room_service::load_summary(&data_dir).unwrap_or_default();
        let _ = crate::notifications::sync_room_notifications(&data_dir, &summary);
        Ok::<_, anyhow::Error>(outcome)
    })
    .await
    {
        Ok(Ok(Some(output))) => Json(ChatRoomGuestKickResponse {
            status: "kicked".to_string(),
            display_name: output.display_name,
            device_label: output.device_label,
        })
        .into_response(),
        Ok(Ok(None)) => (StatusCode::NOT_FOUND, "guest session not found").into_response(),
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

pub(in super::super) async fn chat_room_access_policy_update(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    let body = match decode_guarded_room_body::<ChatRoomAccessPolicyBody>(body) {
        Ok(body) => body,
        Err((status, message)) => return (status, message).into_response(),
    };
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, CHAT_ROOM_CAPSULE_ID) {
            Ok(context) => context,
            Err(err) => return room_service_error_response(err),
        };
    chat_access_policy_for(&state, context, body).await
}

pub(in super::super) async fn chat_access_policy_for(
    state: &GatewayState,
    context: HomeLaunchTokenContext,
    body: ChatRoomAccessPolicyBody,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    let profile = match trusted_chat_room_profile_authority(&state.data_dir, &context) {
        Ok(profile) => profile,
        Err(err) => return room_service_error_response(err),
    };
    let data_dir = state.data_dir.clone();
    match tokio::task::spawn_blocking(move || {
        let actor_did = ensure_local_room_owner_or_actor(&data_dir, &context, &profile)?;
        let output = crate::room_service::update_room_access_policy(
            &data_dir,
            crate::room_service::RoomAccessPolicyUpdateInput {
                actor_did,
                allow_guest_invites: body.allow_guest_invites,
                allow_member_invites: body.allow_member_invites,
                allow_members_to_host_guests: body.allow_members_to_host_guests,
            },
        )?;
        let summary = crate::room_service::load_summary(&data_dir).unwrap_or_default();
        let _ = crate::notifications::sync_room_notifications(&data_dir, &summary);
        Ok::<_, anyhow::Error>(output)
    })
    .await
    {
        Ok(Ok(output)) => Json(output).into_response(),
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

pub(in super::super) async fn chat_room_member_invite(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    let body = match decode_guarded_room_body::<ChatRoomMemberInviteBody>(body) {
        Ok(body) => body,
        Err((status, message)) => return (status, message).into_response(),
    };
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, CHAT_ROOM_CAPSULE_ID) {
            Ok(context) => context,
            Err(err) => return room_service_error_response(err),
        };
    chat_member_invite_for(&state, context, body).await
}

pub(in super::super) async fn chat_member_invite_for(
    state: &GatewayState,
    context: HomeLaunchTokenContext,
    body: ChatRoomMemberInviteBody,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    let profile = match trusted_chat_room_profile_authority(&state.data_dir, &context) {
        Ok(profile) => profile,
        Err(err) => return room_service_error_response(err),
    };
    let Some(discovery_service) = state.collaboration_discovery_service.as_ref() else {
        return room_service_error_response(anyhow::anyhow!(
            "configured collaboration service is unavailable"
        ));
    };
    let authority =
        match super::super::gateway_home_system::load_configured_contact_authority_for_context(
            &state.data_dir,
            &context,
            Some(discovery_service),
        ) {
            Ok(Some(authority)) => authority,
            Ok(None) => {
                return room_service_error_response(anyhow::anyhow!(
                    "accepted Profile contact is unavailable"
                ))
            }
            Err(err) => return room_service_error_response(err),
        };
    let data_dir = state.data_dir.clone();
    match tokio::task::spawn_blocking(move || {
        let _ = ensure_local_room_owner_or_actor(&data_dir, &context, &profile)?;
        let snapshot = authority.store.snapshot()?;
        let invited_profile_did = snapshot
            .contacts()
            .iter()
            .find(|contact| {
                super::super::gateway_home_runtime::home_people_contact_id(
                    contact.remote_profile_did(),
                ) == body.contact_id
            })
            .map(|contact| contact.remote_profile_did().to_string())
            .ok_or_else(|| anyhow::anyhow!("accepted contact is unavailable"))?;
        let output = crate::room_service::invite_room_member(
            &data_dir,
            crate::room_service::RoomInviteInput {
                invited_profile_did,
                role: body.role.unwrap_or(crate::room_service::RoomRole::Member),
            },
            &profile,
        )?;
        let summary = crate::room_service::load_summary(&data_dir).unwrap_or_default();
        let _ = crate::notifications::sync_room_notifications(&data_dir, &summary);
        Ok::<_, anyhow::Error>(output)
    })
    .await
    {
        Ok(Ok(output)) => Json(output).into_response(),
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

pub(in super::super) async fn chat_room_member_remove(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    let body = match decode_guarded_room_body::<ChatRoomMemberRemoveBody>(body) {
        Ok(body) => body,
        Err((status, message)) => return (status, message).into_response(),
    };
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, CHAT_ROOM_CAPSULE_ID) {
            Ok(context) => context,
            Err(err) => return room_service_error_response(err),
        };
    chat_member_remove_for(&state, context, body).await
}

pub(in super::super) async fn chat_member_remove_for(
    state: &GatewayState,
    context: HomeLaunchTokenContext,
    body: ChatRoomMemberRemoveBody,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    let profile = match trusted_chat_room_profile_authority(&state.data_dir, &context) {
        Ok(profile) => profile,
        Err(err) => return room_service_error_response(err),
    };
    let data_dir = state.data_dir.clone();
    match tokio::task::spawn_blocking(move || {
        let actor_did = ensure_local_room_owner_or_actor(&data_dir, &context, &profile)?;
        let output = crate::room_service::remove_room_member(
            &data_dir,
            crate::room_service::RoomMemberRemoveInput {
                actor_did,
                member_did: body.member_profile_did,
            },
        )?;
        let summary = crate::room_service::load_summary(&data_dir).unwrap_or_default();
        let _ = crate::notifications::sync_room_notifications(&data_dir, &summary);
        Ok::<_, anyhow::Error>(output)
    })
    .await
    {
        Ok(Ok(Some(output))) => Json(output).into_response(),
        Ok(Ok(None)) => (StatusCode::NOT_FOUND, "room member not found").into_response(),
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

pub(in super::super) async fn chat_room_invite_revoke(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    let body = match decode_guarded_room_body::<ChatRoomInviteRevokeBody>(body) {
        Ok(body) => body,
        Err((status, message)) => return (status, message).into_response(),
    };
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, CHAT_ROOM_CAPSULE_ID) {
            Ok(context) => context,
            Err(err) => return room_service_error_response(err),
        };
    chat_invite_revoke_for(&state, context, body).await
}

pub(in super::super) async fn chat_invite_revoke_for(
    state: &GatewayState,
    context: HomeLaunchTokenContext,
    body: ChatRoomInviteRevokeBody,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    let profile = match trusted_chat_room_profile_authority(&state.data_dir, &context) {
        Ok(profile) => profile,
        Err(err) => return room_service_error_response(err),
    };
    let data_dir = state.data_dir.clone();
    match tokio::task::spawn_blocking(move || {
        let actor_did = ensure_local_room_owner_or_actor(&data_dir, &context, &profile)?;
        let output =
            crate::room_service::revoke_room_invite(&data_dir, &actor_did, &body.invite_id)?;
        let summary = crate::room_service::load_summary(&data_dir).unwrap_or_default();
        let _ = crate::notifications::sync_room_notifications(&data_dir, &summary);
        Ok::<_, anyhow::Error>(output)
    })
    .await
    {
        Ok(Ok(Some(output))) => Json(output).into_response(),
        Ok(Ok(None)) => (StatusCode::NOT_FOUND, "room invite not found").into_response(),
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

pub(in super::super) async fn chat_room_join_invite_create(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    let _body = match decode_guarded_room_body::<ChatRoomJoinInviteCreateBody>(body) {
        Ok(body) => body,
        Err((status, message)) => return (status, message).into_response(),
    };
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, CHAT_ROOM_CAPSULE_ID) {
            Ok(context) => context,
            Err(err) => return room_service_error_response(err),
        };
    chat_join_link_for(&state, context).await
}

pub(in super::super) async fn chat_join_link_for(
    state: &GatewayState,
    context: HomeLaunchTokenContext,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    let profile = match trusted_chat_room_profile_authority(&state.data_dir, &context) {
        Ok(profile) => profile,
        Err(err) => return room_service_error_response(err),
    };
    let data_dir = state.data_dir.clone();
    match tokio::task::spawn_blocking(move || {
        let _ = ensure_local_room_owner_or_actor(&data_dir, &context, &profile)?;
        crate::room_service::export_room_join_invite(
            &data_dir,
            crate::room_service::RoomJoinInviteInput {
                inviter_profile: profile.signed_envelope().clone(),
            },
        )
    })
    .await
    {
        Ok(Ok(output)) => Json(output).into_response(),
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

pub(in super::super) async fn chat_room_join_invite_claim(
    State(state): State<GatewayState>,
    Json(_body): Json<serde_json::Value>,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    (
        StatusCode::CONFLICT,
        say!("server.room_join_claims_are_unavailable_through_this"),
    )
        .into_response()
}

pub(in super::super) async fn chat_room_join_invite_acceptance(
    State(state): State<GatewayState>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    let body = match decode_guarded_room_body::<ChatRoomJoinInviteAcceptanceBody>(body) {
        Ok(body) => body,
        Err((status, message)) => return (status, message).into_response(),
    };
    let data_dir = state.data_dir.clone();
    match tokio::task::spawn_blocking(move || {
        let bytes = serde_json::to_vec(&body.acceptance)?;
        let member = crate::room_service::import_room_acceptance_envelope(&data_dir, &bytes)?;
        let summary = crate::room_service::load_summary(&data_dir).unwrap_or_default();
        let _ = crate::notifications::sync_room_notifications(&data_dir, &summary);
        Ok::<_, anyhow::Error>(member)
    })
    .await
    {
        Ok(Ok(member)) => Json(member).into_response(),
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

pub(in super::super) async fn chat_room_join_invite_join(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    let _body = match decode_guarded_room_body::<ChatRoomJoinInviteJoinBody>(body) {
        Ok(body) => body,
        Err((status, message)) => return (status, message).into_response(),
    };
    let _ = match require_home_launch_token_context(&state.data_dir, &headers, CHAT_ROOM_CAPSULE_ID)
    {
        Ok(context) => context,
        Err(err) => return room_service_error_response(err),
    };
    (
        StatusCode::CONFLICT,
        say!("server.room_join_claims_are_unavailable_through_this"),
    )
        .into_response()
}

/// The room as the person with `context` finds it.
pub(super) fn load_room_summary_with_identity(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<crate::room_service::RoomSummary> {
    let identity = room_service_runtime_identity_profile(data_dir);
    let mut summary = crate::room_service::load_summary(data_dir)?;
    if let Ok(hosted) = crate::browser_app_hosts::load_browser_app_hosted_endpoint(
        data_dir,
        crate::room_service::room_slug(),
    ) {
        summary.canonical_hosted_guest_url = hosted.canonical_url;
        summary.ephemeral_hosted_guest_url = hosted.ephemeral_url;
    }
    let access = match trusted_chat_room_profile_authority(data_dir, context) {
        Ok(person) => crate::room_service::LocalRuntimeAccess {
            runtime_did: identity.did,
            ..crate::room_service::access_of_person_here(data_dir, &person.document().profile_did)?
        },
        // Without a Profile they are nobody in the room. What this Home may do
        // as its owner is not theirs.
        Err(_) => crate::room_service::LocalRuntimeAccess {
            runtime_did: identity.did,
            block_reason: Some(
                say!("server.this_device_is_not_part_of_this_conversation").to_string(),
            ),
            ..Default::default()
        },
    };
    apply_room_access(&mut summary, access);
    Ok(summary)
}

#[derive(Debug, Clone, Default)]
pub(crate) struct GatewayIdentityProfile {
    pub did: Option<String>,
}

pub(crate) fn room_service_runtime_identity_profile(
    data_dir: &std::path::Path,
) -> GatewayIdentityProfile {
    let did = load_existing_gateway_runtime_did(data_dir);
    GatewayIdentityProfile { did }
}

pub(super) struct ChatRoomSessionGrant {
    pub(super) token: String,
    pub(super) display_name: String,
    pub(super) expires_at: u64,
    pub(super) max_age_secs: u64,
}

pub(super) fn start_chat_room_session(
    data_dir: &std::path::Path,
    person: &ChatPerson,
) -> anyhow::Result<ChatRoomSessionGrant> {
    let context = &person.context;
    let (did, handle) = trusted_local_chat_room_principal(data_dir, context)?;
    let session = crate::room_service::start_local_principal_runtime_session(
        data_dir,
        &did,
        context.principal_id(),
        &handle,
        "ElastOS shell",
        &room_session_authorization(person),
    )?;
    Ok(chat_room_session_grant(session))
}

pub(super) fn start_configured_chat_room_session(
    data_dir: &std::path::Path,
    person: &ChatPerson,
) -> anyhow::Result<ChatRoomSessionGrant> {
    let context = &person.context;
    let (did, handle) = trusted_configured_chat_profile(data_dir, context)?;
    let session = crate::room_service::start_configured_collaboration_principal_session(
        data_dir,
        &did,
        context.principal_id(),
        &handle,
        "ElastOS shell",
        &room_session_authorization(person),
    )?;
    Ok(chat_room_session_grant(session))
}

pub(super) fn room_session_authorization(
    person: &ChatPerson,
) -> crate::room_service::RoomSessionAuthorization {
    crate::room_service::RoomSessionAuthorization {
        principal_id: person.context.principal_id().to_string(),
        session_id: person.context.session_id().to_string(),
        proof_binding_id: person.context.proof_binding_id().map(str::to_string),
        grant_id: person.context.grant_id().to_string(),
        authority_actor: person.authority_app.clone(),
        launch_id: person.launch_id.clone(),
        expires_at: person.expires_at,
    }
}

/// The room session of the person for whom Home opened its own Chat app. It
/// stays in Home: the app never gets it.
pub(in super::super) fn room_token_for(
    state: &GatewayState,
    person: &ChatPerson,
) -> anyhow::Result<String> {
    let session = match state.collaboration_chat_product_port {
        Some(_) => start_configured_chat_room_session(&state.data_dir, person)?,
        None => start_chat_room_session(&state.data_dir, person)?,
    };
    Ok(session.token)
}

pub(super) fn trusted_local_chat_room_principal(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<(String, String)> {
    let profile = trusted_chat_room_profile_authority(data_dir, context)?;
    Ok((
        profile.document().profile_did.clone(),
        profile.document().display_name.clone(),
    ))
}

pub(super) fn trusted_configured_chat_profile(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<(String, String)> {
    let profile = trusted_chat_room_profile_authority(data_dir, context)?;
    Ok((
        profile.document().profile_did.clone(),
        profile.document().display_name.clone(),
    ))
}

pub(in super::super) fn trusted_chat_room_profile_authority(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument> {
    let localhost_root = context.root().localhost_root();
    crate::collaboration_profile_authority::load_profile_authority(
        data_dir,
        context.principal_id(),
        localhost_root,
    )?
    .ok_or_else(|| anyhow::anyhow!("signed Profile is unavailable"))
}

pub(super) fn chat_room_session_grant(
    session: crate::room_service::LocalRuntimeSessionOutput,
) -> ChatRoomSessionGrant {
    ChatRoomSessionGrant {
        max_age_secs: session.expires_at.saturating_sub(now_ts()),
        token: session.token,
        display_name: session.display_name,
        expires_at: session.expires_at,
    }
}

/// The first Admin who acts on a room without an owner becomes its owner.
pub(in super::super) fn ensure_local_room_owner_or_actor(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    profile: &crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
) -> anyhow::Result<String> {
    let did = profile.document().profile_did.clone();
    let control = crate::room_service::load_room_control(data_dir)?;
    if control.owner_did.is_none() {
        ensure_admin_context(data_dir, context)?;
        let _ = crate::room_service::seed_room_owner(
            data_dir,
            profile,
            crate::room_service::RoomOwnerSeedInput {
                title: "Chat".to_string(),
            },
        )?;
    }
    crate::room_service::admit_person_of_this_home(data_dir, &did)?;
    Ok(did)
}

pub(super) fn attach_runtime_token_blocking(
    client: &reqwest::blocking::Client,
    coords: &GatewayRuntimeCoords,
    scope: &str,
) -> Option<String> {
    let body: serde_json::Value = client
        .post(format!("{}/api/auth/attach", coords.api_url))
        .json(&serde_json::json!({
            "secret": coords.attach_secret,
            "scope": scope,
        }))
        .send()
        .ok()?
        .json()
        .ok()?;
    serde_json::from_value::<GatewayAttachResponse>(body)
        .ok()
        .map(|resp| resp.token)
}
