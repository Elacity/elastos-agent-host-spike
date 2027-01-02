use super::*;

impl From<crate::room_service::RoomSummary> for GatewayRoomSummary {
    fn from(summary: crate::room_service::RoomSummary) -> Self {
        Self {
            room_slug: summary.room_slug,
            pending_count: summary.pending_count,
            active_session_count: summary.active_session_count,
            latest_request_name: summary.latest_request_name,
            latest_request_device: summary.latest_request_device,
            pending_requests: summary.pending_requests,
            active_sessions: summary
                .active_sessions
                .into_iter()
                .map(GatewayActiveSessionSummary::from)
                .collect(),
            room_control: GatewayRoomControlSummary::from(summary.room_control),
            local_runtime_role: summary.local_runtime_role,
            canonical_hosted_guest_url: summary.canonical_hosted_guest_url,
            ephemeral_hosted_guest_url: summary.ephemeral_hosted_guest_url,
            browser_access_allowed: summary.browser_access_allowed,
            browser_access_block_reason: summary.browser_access_block_reason,
            transport: summary.transport,
        }
    }
}

impl From<crate::room_service::ActiveSessionView> for GatewayActiveSessionSummary {
    fn from(session: crate::room_service::ActiveSessionView) -> Self {
        Self {
            session_id: session.session_id,
            display_name: session.display_name,
            device_label: session.device_label,
            approved_at: session.approved_at,
            expires_at: session.expires_at,
            last_seen_at: session.last_seen_at,
            capabilities: session.capabilities,
            member_bound: session.member_did.is_some(),
        }
    }
}

impl From<crate::room_service::RoomControlSummary> for GatewayRoomControlSummary {
    fn from(summary: crate::room_service::RoomControlSummary) -> Self {
        Self {
            access_policy: summary.access_policy,
            members: summary
                .members
                .into_iter()
                .map(GatewayRoomMemberSummary::from)
                .collect(),
            pending_invites: summary
                .pending_invites
                .into_iter()
                .map(GatewayRoomInviteSummary::from)
                .collect(),
        }
    }
}

impl From<crate::room_service::RoomMemberView> for GatewayRoomMemberSummary {
    fn from(view: crate::room_service::RoomMemberView) -> Self {
        Self {
            role: gateway_room_role_label(view.role),
            added_at: view.added_at,
            profile_card: view.profile_card.map(GatewayRoomProfileCardSummary::from),
        }
    }
}

impl From<crate::room_service::RoomProfileCardView> for GatewayRoomProfileCardSummary {
    fn from(view: crate::room_service::RoomProfileCardView) -> Self {
        Self {
            display_name: view.display_name,
        }
    }
}

impl From<crate::room_service::RoomInviteView> for GatewayRoomInviteSummary {
    fn from(view: crate::room_service::RoomInviteView) -> Self {
        Self {
            invite_id: view.invite_id,
            role: gateway_room_role_label(view.role),
            created_at: view.created_at,
            expires_at: view.expires_at,
        }
    }
}

impl From<crate::room_service::RoomPollView> for GatewayRoomPollView {
    fn from(view: crate::room_service::RoomPollView) -> Self {
        Self {
            room_slug: view.room_slug,
            display_name: view.display_name,
            latest_seq: view.latest_seq,
            participants: view
                .participants
                .into_iter()
                .map(GatewayParticipantView::from)
                .collect(),
            objects: view
                .objects
                .into_iter()
                .map(GatewayConversationObjectView::from)
                .collect(),
            transport: view.transport,
            own_delivery: view.own_delivery,
            community_presence: None,
        }
    }
}

impl From<crate::room_service::ConversationObjectView> for GatewayConversationObjectView {
    fn from(view: crate::room_service::ConversationObjectView) -> Self {
        Self {
            seq: view.seq,
            message_id: view.message_id,
            conversation_id: view.conversation_id,
            sender: view.sender,
            sender_member_did: view.sender_member_did,
            sender_ref: None,
            sender_profile_verified: view.sender_profile_verified,
            from_current_session: view.from_current_session,
            kind: view.kind,
            body: view.body,
            emoji: view.emoji,
            link: view.link,
            attachment: view.attachment,
            created_at: view.created_at,
            delivery_state: view.delivery_state,
        }
    }
}

impl From<crate::room_service::ParticipantView> for GatewayParticipantView {
    fn from(view: crate::room_service::ParticipantView) -> Self {
        Self {
            member_did: view.member_did,
            card: None,
            display_name: view.display_name,
            profile_verified: view.profile_verified,
            device_label: view.device_label,
            last_seen_at: view.last_seen_at,
            role: view.role.map(gateway_room_role_label),
            local_session_count: view.local_session_count,
            is_current_session: view.is_current_session,
        }
    }
}

fn gateway_room_role_label(role: crate::room_service::RoomRole) -> String {
    match role {
        crate::room_service::RoomRole::Owner => "owner",
        crate::room_service::RoomRole::Admin => "admin",
        crate::room_service::RoomRole::Member => "member",
    }
    .to_string()
}
