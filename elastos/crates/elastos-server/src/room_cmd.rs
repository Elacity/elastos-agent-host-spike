use serde::Serialize;
use std::path::Path;

use elastos_server::browser_app_hosts::load_browser_app_hosted_endpoint;
use elastos_server::notifications::sync_room_notifications;
use elastos_server::room_service::{
    approve_next_request, approve_request, deny_next_request, deny_request, load_summary,
    local_runtime_access, reset_room, room_root_uri, room_slug, ApprovalOutcome, DenyOutcome,
    PendingRequestView, RoomResetOutput, RoomRole, RoomSummary,
};
use elastos_server::sources::default_data_dir;

#[derive(Debug, Serialize)]
struct RoomShowOutput {
    room_root_uri: &'static str,
    #[serde(flatten)]
    summary: RoomSummary,
}

#[derive(Debug, Serialize)]
struct RoomPendingOutput {
    room_slug: &'static str,
    pending_requests: Vec<PendingRequestView>,
}

pub async fn run_room(cmd: crate::RoomCommand) -> anyhow::Result<()> {
    let data_dir = default_data_dir();
    match cmd {
        crate::RoomCommand::Show { json } => run_show(&data_dir, json).await,
        crate::RoomCommand::Pending { json } => run_pending(&data_dir, json).await,
        crate::RoomCommand::Approve { request_id, json } => {
            run_approve(&data_dir, request_id, json).await
        }
        crate::RoomCommand::Deny {
            request_id,
            reason,
            json,
        } => run_deny(&data_dir, request_id, reason, json).await,
        crate::RoomCommand::Open { addr } => run_open(&data_dir, addr).await,
        crate::RoomCommand::Reset { json } => run_reset(&data_dir, json).await,
    }
}

async fn run_show(data_dir: &Path, json: bool) -> anyhow::Result<()> {
    let summary = load_room_summary_with_local_context(data_dir).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&RoomShowOutput {
                room_root_uri: room_root_uri(),
                summary,
            })?
        );
        return Ok(());
    }

    tell!("cli.chat_title_2", title = summary.room_control.title);
    tell!("cli.slug_room_slug_2", room_slug = summary.room_slug);
    tell!("cli.root_room_root_uri_2", room_root_uri = room_root_uri());
    if let Some(role) = summary.local_runtime_role.as_ref() {
        tell!("cli.role_role_2", role = role_label(role));
    } else {
        tell!("cli.access_this_device_is_not_connected_to_this");
    }
    tell!(
        "cli.elastos_local_runtime_did",
        local_runtime_did = summary
            .local_runtime_did
            .as_deref()
            .unwrap_or(told!("cli.local_did_unavailable"))
    );
    tell!(
        "cli.guests_allow_guest_invites",
        allow_guest_invites = if summary.room_control.access_policy.allow_guest_invites {
            told!("cli.public_join_requests_enabled")
        } else {
            told!("cli.public_join_requests_disabled")
        }
    );
    tell!(
        "cli.elastos_allow_member_invites",
        allow_member_invites = if summary.room_control.access_policy.allow_member_invites {
            told!("cli.user_invites_enabled")
        } else {
            told!("cli.user_invites_disabled")
        }
    );
    tell!(
        "cli.approvals_allow_members_to_host_guests",
        allow_members_to_host_guests = if summary
            .room_control
            .access_policy
            .allow_members_to_host_guests
        {
            told!("cli.trusted_users_may_approve_web_guests")
        } else {
            told!("cli.conversation_managers_approve_web_guests")
        }
    );
    if let Some(url) = summary.canonical_hosted_guest_url.as_deref() {
        tell!("cli.public_url_url_2", url = url);
    }
    if let Some(url) = summary.ephemeral_hosted_guest_url.as_deref() {
        tell!("cli.quick_url_url_2", url = url);
    }
    tell!(
        "cli.people_member_count_trusted_active_member_2",
        member_count = summary.room_control.member_count,
        active_member_count = summary.room_control.active_member_count,
        admin_count = summary.room_control.admin_count
    );
    if summary.room_control.owner_did.is_none() {
        tell!("cli.owner_not_seeded_yet");
    }
    if summary.pending_requests.is_empty() {
        tell!("cli.pairing_no_pending_browser_requests");
    } else {
        tell!(
            "cli.pairing_pending_requests_pending_browser",
            pending_requests = summary.pending_requests.len()
        );
        for request in summary.pending_requests.iter().take(5) {
            tell!(
                "cli.display_name_on_device_label_id_request_id_2",
                display_name = request.display_name,
                device_label = request.device_label,
                request_id = request.request_id
            );
        }
    }
    if summary.room_control.pending_invites.is_empty() {
        tell!("cli.invites_none_pending");
    } else {
        tell!(
            "cli.invites_pending_invites_pending",
            pending_invites = summary.room_control.pending_invites.len()
        );
        for invite in summary.room_control.pending_invites.iter().take(5) {
            tell!(
                "cli.invited_did_as_role_id_invite_id",
                invited_did = invite.invited_did,
                role = role_label(&invite.role),
                invite_id = invite.invite_id
            );
        }
    }
    if summary.room_control.owner_did.is_none() {
        tell!("cli.hint_use_authenticated_people_or_chat_to");
    } else {
        tell!("cli.hint_use_authenticated_people_or_chat_to_2");
        tell!("cli.next_elastos_room_pending");
        tell!("cli.open_elastos_room_open_addr_0_0_0_0_8090");
    }
    Ok(())
}

async fn run_pending(data_dir: &Path, json: bool) -> anyhow::Result<()> {
    let summary = load_room_summary_with_local_context(data_dir).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&RoomPendingOutput {
                room_slug: room_slug(),
                pending_requests: summary.pending_requests,
            })?
        );
        return Ok(());
    }

    if summary.pending_requests.is_empty() {
        tell!("cli.no_pending_room_browser_requests");
        return Ok(());
    }

    tell!(
        "cli.pending_room_browser_requests_pending",
        pending_requests = summary.pending_requests.len()
    );
    for request in &summary.pending_requests {
        tell!(
            "cli.display_name_on_device_label_id_request_id",
            display_name = request.display_name,
            device_label = request.device_label,
            request_id = request.request_id,
            requested_at = request.requested_at
        );
    }
    tell!("cli.approve_elastos_room_approve");
    tell!("cli.deny_elastos_room_deny_reason_denied_from_cli");
    Ok(())
}

async fn run_approve(
    data_dir: &Path,
    request_id: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let outcome = match request_id.as_deref() {
        Some(request_id) => approve_request(data_dir, request_id)?,
        None => approve_next_request(data_dir)?,
    };

    let summary = load_room_summary_with_local_context(data_dir).await?;
    sync_room_notifications(data_dir, &summary)?;

    if json {
        println!("{}", serde_json::to_string_pretty(&outcome)?);
        return Ok(());
    }

    match outcome {
        Some(ApprovalOutcome {
            request_id,
            display_name,
            device_label,
            expires_at,
        }) => {
            tell!("cli.approved_chat_web_guest_request");
            tell!("cli.request_request_id_2", request_id = request_id);
            tell!(
                "cli.web_guest_display_name_on_device_label_2",
                display_name = display_name,
                device_label = device_label
            );
            tell!("cli.expires_expires_at_2", expires_at = expires_at);
        }
        None => {
            if let Some(request_id) = request_id {
                tell!(
                    "cli.that_chat_web_guest_request_is_no_longer_2",
                    request_id = request_id
                );
            } else {
                tell!("cli.no_pending_chat_web_guest_requests");
            }
        }
    }
    Ok(())
}

async fn run_deny(
    data_dir: &Path,
    request_id: Option<String>,
    reason: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let reason = reason.unwrap_or_else(|| "Denied from CLI".to_string());
    let outcome = match request_id.as_deref() {
        Some(request_id) => deny_request(data_dir, request_id, &reason)?,
        None => deny_next_request(data_dir, &reason)?,
    };

    let summary = load_room_summary_with_local_context(data_dir).await?;
    sync_room_notifications(data_dir, &summary)?;

    if json {
        println!("{}", serde_json::to_string_pretty(&outcome)?);
        return Ok(());
    }

    match outcome {
        Some(DenyOutcome {
            request_id,
            display_name,
            device_label,
            reason,
        }) => {
            tell!("cli.denied_chat_web_guest_request");
            tell!("cli.request_request_id_2", request_id = request_id);
            tell!(
                "cli.web_guest_display_name_on_device_label_2",
                display_name = display_name,
                device_label = device_label
            );
            tell!("cli.reason_reason_2", reason = reason);
        }
        None => {
            if let Some(request_id) = request_id {
                tell!(
                    "cli.that_chat_web_guest_request_is_no_longer_2",
                    request_id = request_id
                );
            } else {
                tell!("cli.no_pending_chat_web_guest_requests");
            }
        }
    }
    Ok(())
}

async fn run_open(data_dir: &Path, addr: String) -> anyhow::Result<()> {
    let opened =
        elastos_server::operator_control::start_local_room_gateway(data_dir, &addr).await?;
    print_local_room_open(&opened);
    Ok(())
}

async fn run_reset(data_dir: &Path, json: bool) -> anyhow::Result<()> {
    let reset = reset_room(data_dir)?;
    let summary = load_room_summary_with_local_context(data_dir).await?;
    sync_room_notifications(data_dir, &summary)?;

    if json {
        #[derive(Serialize)]
        struct ResetOutput {
            reset: RoomResetOutput,
            summary: RoomSummary,
        }

        println!(
            "{}",
            serde_json::to_string_pretty(&ResetOutput { reset, summary })?
        );
        return Ok(());
    }

    tell!("cli.reset_room_live_activity");
    tell!(
        "cli.cleared_requests_cleared_requests",
        cleared_requests = reset.cleared_requests
    );
    tell!(
        "cli.cleared_sessions_cleared_sessions",
        cleared_sessions = reset.cleared_sessions
    );
    tell!(
        "cli.cleared_objects_cleared_objects",
        cleared_objects = reset.cleared_objects
    );
    tell!(
        "cli.cleared_uploads_cleared_uploads",
        cleared_uploads = reset.cleared_uploads
    );
    tell!(
        "cli.cleared_attachments_cleared_attachments",
        cleared_attachments = reset.cleared_attachments
    );
    tell!(
        "cli.preserved_members_active_member_count_active",
        active_member_count = summary.room_control.active_member_count,
        owner_did = summary
            .room_control
            .owner_did
            .as_deref()
            .unwrap_or(told!("cli.unseeded"))
    );
    Ok(())
}

async fn load_room_summary_with_local_context(data_dir: &Path) -> anyhow::Result<RoomSummary> {
    let mut summary = load_summary(data_dir)?;
    let runtime_did = load_room_runtime_did(data_dir).await.ok();
    let access = local_runtime_access(data_dir, runtime_did.as_deref())?;
    let hosted = load_browser_app_hosted_endpoint(data_dir, room_slug())?;
    summary.local_runtime_did = access.runtime_did;
    summary.local_runtime_role = access.member_role;
    summary.browser_access_allowed = access.browser_access_allowed;
    summary.browser_access_block_reason = access.block_reason;
    summary.canonical_hosted_guest_url = hosted.canonical_url;
    summary.ephemeral_hosted_guest_url = hosted.ephemeral_url;
    Ok(summary)
}

async fn load_room_runtime_did(data_dir: &Path) -> anyhow::Result<String> {
    if let Ok(profile) = crate::identity_cmd::load_identity_profile(data_dir).await {
        if let Some(did) = profile.did.filter(|did| !did.trim().is_empty()) {
            return Ok(did);
        }
    }

    load_persisted_room_identity_did(data_dir)
}

fn load_persisted_room_identity_did(data_dir: &Path) -> anyhow::Result<String> {
    let key_path = data_dir.join("identity").join("device.key");
    let bytes = std::fs::read(&key_path).map_err(|err| {
        anyhow::anyhow!(
            "missing room identity device key at {}: {}",
            key_path.display(),
            err
        )
    })?;
    if bytes.len() != 32 {
        anyhow::bail!(
            "room identity device key at {} has invalid length {} (expected 32)",
            key_path.display(),
            bytes.len()
        );
    }

    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes);
    let (_signing_key, did) = elastos_identity::derive_did(&key);
    Ok(did)
}

fn print_local_room_open(opened: &elastos_server::operator_control::OperatorRoomOpen) {
    tell!("cli.local_room_gateway");
    tell!("cli.bind_bind_addr_2", bind_addr = opened.bind_addr);
    if let Some(room_url) = opened.room_urls.first() {
        tell!("cli.room_room_url_2", room_url = room_url);
    }
    for extra in opened.room_urls.iter().skip(1) {
        tell!("cli.also_extra_2", extra = extra);
    }
}

fn role_label(role: &RoomRole) -> &'static str {
    match role {
        RoomRole::Owner => "owner",
        RoomRole::Admin => "admin",
        RoomRole::Member => "member",
    }
}
