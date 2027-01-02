use std::path::Path;

use anyhow::Context;

use elastos_server::operator_control::{
    gather_local_node_status, grantable_actions, remove_peer, request_remote_room_approve,
    request_remote_room_deny, request_remote_room_open, request_remote_room_read,
    request_remote_status, request_remote_update_apply, request_remote_update_check, upsert_peer,
    OperatorPeer, OperatorPeerIpfs, OperatorRoomOpen,
};
use elastos_server::room_service::{ApprovalOutcome, DenyOutcome, RoomSummary};
use elastos_server::sources::default_data_dir;

pub async fn run_node(cmd: crate::NodeCommand) -> anyhow::Result<()> {
    let data_dir = default_data_dir();

    match cmd {
        crate::NodeCommand::Info { json } => run_info(&data_dir, json).await,
        crate::NodeCommand::Peer(cmd) => run_peer(&data_dir, cmd).await,
        crate::NodeCommand::Room(cmd) => run_room(&data_dir, cmd).await,
        crate::NodeCommand::Status { peer, json } => run_status(&data_dir, &peer, json).await,
        crate::NodeCommand::Update {
            peer,
            check,
            apply,
            yes,
            json,
        } => run_update(&data_dir, &peer, check, apply, yes, json).await,
    }
}

async fn run_room(data_dir: &Path, cmd: crate::NodeRoomCommand) -> anyhow::Result<()> {
    match cmd {
        crate::NodeRoomCommand::Show { peer, json } => {
            let (peer_config, _) = require_operator_target(data_dir, &peer).await?;
            let summary = request_remote_room_read(data_dir, &peer_config).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&summary)?);
                return Ok(());
            }
            print_remote_room_summary(&peer, &summary);
            Ok(())
        }
        crate::NodeRoomCommand::Pending { peer, json } => {
            let (peer_config, _) = require_operator_target(data_dir, &peer).await?;
            let summary = request_remote_room_read(data_dir, &peer_config).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&summary.pending_requests)?
                );
                return Ok(());
            }
            print_remote_room_pending(&peer, &summary);
            Ok(())
        }
        crate::NodeRoomCommand::Approve {
            peer,
            request_id,
            json,
        } => {
            let (peer_config, _) = require_operator_target(data_dir, &peer).await?;
            let outcome =
                request_remote_room_approve(data_dir, &peer_config, request_id.as_deref()).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&outcome)?);
                return Ok(());
            }
            print_remote_room_approve(&peer, request_id.as_deref(), outcome);
            Ok(())
        }
        crate::NodeRoomCommand::Deny {
            peer,
            request_id,
            reason,
            json,
        } => {
            let (peer_config, _) = require_operator_target(data_dir, &peer).await?;
            let reason = reason.unwrap_or_else(|| "Denied from remote operator CLI".to_string());
            let outcome =
                request_remote_room_deny(data_dir, &peer_config, request_id.as_deref(), &reason)
                    .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&outcome)?);
                return Ok(());
            }
            print_remote_room_deny(&peer, request_id.as_deref(), outcome);
            Ok(())
        }
        crate::NodeRoomCommand::Open { peer, addr, json } => {
            let (peer_config, _) = require_operator_target(data_dir, &peer).await?;
            let opened = request_remote_room_open(data_dir, &peer_config, &addr).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&opened)?);
                return Ok(());
            }
            print_remote_room_open(&peer, &opened);
            Ok(())
        }
    }
}

async fn run_info(data_dir: &Path, json: bool) -> anyhow::Result<()> {
    let status = gather_local_node_status(data_dir).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&status)?);
        return Ok(());
    }

    tell!("cli.local_operator_node");
    tell!("cli.did_did", did = status.did);
    tell!(
        "cli.runtime_runtime_running",
        runtime_running = if status.runtime_running {
            told!("cli.running")
        } else {
            told!("cli.not_running")
        }
    );
    if let Some(version) = status.runtime_version.as_deref() {
        tell!("cli.version_version", version = version);
    }
    if let Some(kind) = status.runtime_kind.as_deref() {
        tell!("cli.runtime_kind_kind", kind = kind);
    }
    if let Some(ticket) = status.connect_ticket.as_deref() {
        tell!("cli.connect_ticket_ticket", ticket = ticket);
    } else if status.runtime_running {
        tell!("cli.connect_ticket_unavailable");
    }
    if let Some(source) = status.source.as_ref() {
        tell!(
            "cli.trusted_source_name_installed_version_channel",
            name = source.name,
            installed_version = display_version(&source.installed_version),
            channel = source.channel
        );
    }
    if let Some(note) = status.note.as_deref() {
        tell!("cli.note_note", note = note);
    }
    Ok(())
}

async fn run_peer(data_dir: &Path, cmd: crate::NodePeerCommand) -> anyhow::Result<()> {
    match cmd {
        crate::NodePeerCommand::Add {
            did,
            label,
            ticket,
            allow,
            provides,
            ipfs_peer_id,
            ipfs_addr,
            json,
        } => {
            // A multiaddr without the PeerID it belongs to cannot be turned
            // into a peering entry, and guessing the identity from an address
            // is exactly the mistake this rejects.
            let ipfs_peer = match (ipfs_peer_id, ipfs_addr.is_empty()) {
                (Some(id), _) => Some(OperatorPeerIpfs {
                    id,
                    addrs: ipfs_addr,
                }),
                (None, true) => None,
                (None, false) => {
                    anyhow::bail!(say!("cli.ipfs_addr_needs_the_node_it_belongs_to_re_run"))
                }
            };
            let peer = upsert_peer(
                data_dir,
                OperatorPeer {
                    did,
                    label: label.unwrap_or_default(),
                    connect_ticket: ticket.unwrap_or_default(),
                    allow,
                    provides,
                    ipfs_peer,
                },
            )?;
            if json {
                println!("{}", serde_json::to_string_pretty(&peer)?);
                return Ok(());
            }
            print_peer_summary(say!("cli.saved_operator_peer"), &peer);
            Ok(())
        }
        crate::NodePeerCommand::List { json } => {
            let config = elastos_server::operator_control::load_operator_control(data_dir)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&config.peers)?);
                return Ok(());
            }
            if config.peers.is_empty() {
                tell!("cli.no_operator_peers_configured");
                return Ok(());
            }
            for peer in &config.peers {
                print_peer_summary("Peer", peer);
                println!();
            }
            Ok(())
        }
        crate::NodePeerCommand::Remove { did, json } => {
            let removed = remove_peer(data_dir, &did)?;
            let peer =
                removed.with_context(|| format!("operator peer '{}' is not configured", did))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&peer)?);
                return Ok(());
            }
            print_peer_summary(say!("cli.removed_operator_peer"), &peer);
            Ok(())
        }
    }
}

async fn run_status(data_dir: &Path, did: &str, json: bool) -> anyhow::Result<()> {
    let peer = load_peer(data_dir, did)?;
    let status = request_remote_status(data_dir, &peer).await?;

    if json {
        println!("{}", serde_json::to_string_pretty(&status)?);
        return Ok(());
    }

    tell!("cli.remote_node");
    tell!("cli.peer_did_did", did = status.did);
    tell!(
        "cli.runtime_runtime_running",
        runtime_running = if status.runtime_running {
            told!("cli.running")
        } else {
            told!("cli.not_running")
        }
    );
    if let Some(version) = status.runtime_version.as_deref() {
        tell!("cli.version_version", version = version);
    }
    if let Some(kind) = status.runtime_kind.as_deref() {
        tell!("cli.runtime_kind_kind", kind = kind);
        if kind != "operator" {
            tell!(
                "cli.note_target_did_is_currently_served_by_kind",
                kind = kind
            );
        }
    }
    if let Some(source) = status.source.as_ref() {
        tell!(
            "cli.trusted_source_name_installed_version_channel",
            name = source.name,
            installed_version = display_version(&source.installed_version),
            channel = source.channel
        );
    }
    if let Some(peer_count) = status.peer_count {
        tell!("cli.carrier_peers_peer_count", peer_count = peer_count);
    }
    if !status.running_capsules.is_empty() {
        tell!(
            "cli.capsules_running_capsules",
            running_capsules = status.running_capsules.join(", ")
        );
    }
    if let Some(ticket) = status.connect_ticket.as_deref() {
        tell!("cli.connect_ticket_ticket", ticket = ticket);
    }
    if let Some(note) = status.note.as_deref() {
        tell!("cli.note_note", note = note);
    }
    Ok(())
}

async fn run_update(
    data_dir: &Path,
    did: &str,
    check: bool,
    apply: bool,
    yes: bool,
    json: bool,
) -> anyhow::Result<()> {
    let (peer, _status) = require_operator_target(data_dir, did).await?;
    match (check, apply) {
        (true, false) => {
            let update = request_remote_update_check(data_dir, &peer).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&update)?);
                return Ok(());
            }

            tell!("cli.remote_update_check");
            tell!("cli.peer_did_did_2", did = did);
            tell!(
                "cli.trusted_source_source_name",
                source_name = update.source_name
            );
            tell!("cli.channel_channel", channel = update.channel);
            tell!(
                "cli.installed_current_version",
                current_version = display_version(&update.current_version)
            );
            tell!(
                "cli.latest_latest_version",
                latest_version = display_version(&update.latest_version)
            );
            tell!(
                "cli.update_available_update_available",
                update_available = if update.update_available {
                    told!("cli.yes")
                } else {
                    told!("cli.no")
                }
            );
            tell!("cli.discovery_discovery", discovery = update.discovery);
            Ok(())
        }
        (false, true) => {
            if !yes {
                anyhow::bail!(say!("cli.remote_update_apply_is_mutating_re_run_with"));
            }

            let update = request_remote_update_apply(data_dir, &peer).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&update)?);
                return Ok(());
            }

            tell!("cli.remote_update_apply");
            tell!("cli.peer_did_did_3", did = did);
            tell!(
                "cli.trusted_source_source_name_2",
                source_name = update.source_name
            );
            tell!("cli.channel_channel_2", channel = update.channel);
            tell!(
                "cli.previous_previous_version",
                previous_version = display_version(&update.previous_version)
            );
            tell!(
                "cli.installed_installed_version",
                installed_version = display_version(&update.installed_version)
            );
            tell!(
                "cli.changed_changed",
                changed = if update.changed {
                    told!("cli.yes")
                } else {
                    told!("cli.no")
                }
            );
            tell!(
                "cli.runtime_running_runtime_running",
                runtime_running = if update.runtime_running {
                    told!("cli.yes")
                } else {
                    told!("cli.no")
                }
            );
            if let Some(version) = update.runtime_version.as_deref() {
                tell!("cli.runtime_version_version", version = version);
            }
            tell!(
                "cli.restart_required_restart_required",
                restart_required = if update.restart_required {
                    told!("cli.yes")
                } else {
                    told!("cli.no")
                }
            );
            if let Some(note) = update.note.as_deref() {
                tell!("cli.note_note_2", note = note);
            }
            Ok(())
        }
        (false, false) => {
            anyhow::bail!(say!("cli.choose_one_explicit_operator_action_check_or"))
        }
        (true, true) => anyhow::bail!(say!("cli.choose_only_one_of_check_or_apply")),
    }
}

async fn require_operator_target(
    data_dir: &Path,
    did: &str,
) -> anyhow::Result<(
    OperatorPeer,
    elastos_server::operator_control::OperatorNodeStatus,
)> {
    let peer = load_peer(data_dir, did)?;
    let status = request_remote_status(data_dir, &peer).await?;
    let runtime_kind = status.runtime_kind.as_deref().unwrap_or("unknown");
    if runtime_kind != "operator" {
        anyhow::bail!(
            say!("cli.operator_peer_did_is_currently_served_by"),
            did = did,
            runtime_kind = runtime_kind
        );
    }
    if !status.runtime_running {
        anyhow::bail!(
            say!("cli.operator_peer_did_is_not_running_start"),
            did = did
        );
    }
    Ok((peer, status))
}

fn load_peer(data_dir: &Path, did: &str) -> anyhow::Result<OperatorPeer> {
    let config = elastos_server::operator_control::load_operator_control(data_dir)?;
    config
        .peers
        .into_iter()
        .find(|peer| peer.did == did)
        .with_context(|| {
            format!(
                say!("cli.operator_peer_did_is_not_configured_add_it"),
                did = did,
                grantable_actions = grantable_actions().join(", ")
            )
        })
}

fn display_version(version: &str) -> &str {
    if version.trim().is_empty() {
        "unknown"
    } else {
        version
    }
}

fn print_peer_summary(prefix: &str, peer: &OperatorPeer) {
    println!("{}", elastos_server::words::again(prefix));
    tell!("cli.did_did", did = peer.did);
    if !peer.label.is_empty() {
        tell!("cli.label_label", label = peer.label);
    }
    tell!(
        "cli.route_connect_ticket",
        connect_ticket = if peer.connect_ticket.is_empty() {
            told!("cli.none")
        } else {
            told!("cli.ticket_configured")
        }
    );
    tell!(
        "cli.allow_allow",
        allow = if peer.allow.is_empty() {
            told!("cli.none").to_string()
        } else {
            peer.allow.join(", ")
        }
    );
    tell!(
        "cli.provides_provides",
        provides = if peer.provides.is_empty() {
            told!("cli.not_declared").to_string()
        } else {
            peer.provides.join(", ")
        }
    );
    if let Some(ipfs_peer) = peer.ipfs_peer.as_ref() {
        tell!("cli.ipfs_peer_id_id", id = ipfs_peer.id);
        tell!(
            "cli.ipfs_addrs_addrs",
            addrs = if ipfs_peer.addrs.is_empty() {
                told!("cli.none_peer_by_id").to_string()
            } else {
                ipfs_peer.addrs.join(", ")
            }
        );
    }
}

fn print_remote_room_summary(peer_did: &str, summary: &RoomSummary) {
    tell!("cli.remote_chat");
    tell!("cli.peer_did_peer_did", peer_did = peer_did);
    tell!("cli.chat_title", title = summary.room_control.title);
    tell!("cli.slug_room_slug", room_slug = summary.room_slug);
    tell!(
        "cli.root_room_root_uri",
        room_root_uri = elastos_server::room_service::room_root_uri()
    );
    if let Some(role) = summary.local_runtime_role.as_ref() {
        tell!("cli.role_role", role = role_label(role));
    } else {
        tell!("cli.access_remote_device_is_not_connected_to_this");
    }
    tell!(
        "cli.elastos_did_local_runtime_did",
        local_runtime_did = summary
            .local_runtime_did
            .as_deref()
            .unwrap_or(told!("cli.local_did_unavailable"))
    );
    tell!(
        "cli.people_member_count_trusted_active_member",
        member_count = summary.room_control.member_count,
        active_member_count = summary.room_control.active_member_count,
        admin_count = summary.room_control.admin_count
    );
    tell!(
        "cli.participants_active_participants_in_chat",
        active_participants = summary.active_participants.len()
    );
    tell!(
        "cli.join_requests_pending_requests_pending",
        pending_requests = summary.pending_requests.len()
    );
    if let Some(url) = summary.canonical_hosted_guest_url.as_deref() {
        tell!("cli.public_url_url", url = url);
    }
    if let Some(url) = summary.ephemeral_hosted_guest_url.as_deref() {
        tell!("cli.quick_url_url", url = url);
    }
    if let Some(status) = summary.transport.status.as_deref() {
        tell!("cli.transport_status", status = status);
    }
}

fn print_remote_room_pending(peer_did: &str, summary: &RoomSummary) {
    if summary.pending_requests.is_empty() {
        tell!(
            "cli.no_pending_chat_web_guest_requests_on_peer",
            peer_did = peer_did
        );
        return;
    }
    tell!(
        "cli.pending_chat_web_guest_requests_on_peer_did",
        peer_did = peer_did,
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
}

fn print_remote_room_approve(
    peer_did: &str,
    requested_id: Option<&str>,
    outcome: Option<ApprovalOutcome>,
) {
    match outcome {
        Some(outcome) => {
            tell!("cli.approved_remote_chat_web_guest_request");
            tell!("cli.peer_did_peer_did", peer_did = peer_did);
            tell!("cli.request_request_id", request_id = outcome.request_id);
            tell!(
                "cli.web_guest_display_name_on_device_label",
                display_name = outcome.display_name,
                device_label = outcome.device_label
            );
            tell!("cli.expires_expires_at", expires_at = outcome.expires_at);
        }
        None => {
            if let Some(request_id) = requested_id {
                tell!(
                    "cli.that_remote_chat_web_guest_request_is_no",
                    request_id = request_id
                );
            } else {
                tell!("cli.no_pending_remote_chat_web_guest_requests");
            }
        }
    }
}

fn print_remote_room_deny(
    peer_did: &str,
    requested_id: Option<&str>,
    outcome: Option<DenyOutcome>,
) {
    match outcome {
        Some(outcome) => {
            tell!("cli.denied_remote_chat_web_guest_request");
            tell!("cli.peer_did_peer_did", peer_did = peer_did);
            tell!("cli.request_request_id", request_id = outcome.request_id);
            tell!(
                "cli.web_guest_display_name_on_device_label",
                display_name = outcome.display_name,
                device_label = outcome.device_label
            );
            tell!("cli.reason_reason", reason = outcome.reason);
        }
        None => {
            if let Some(request_id) = requested_id {
                tell!(
                    "cli.that_remote_chat_web_guest_request_is_no",
                    request_id = request_id
                );
            } else {
                tell!("cli.no_pending_remote_chat_web_guest_requests");
            }
        }
    }
}

fn print_remote_room_open(peer_did: &str, opened: &OperatorRoomOpen) {
    tell!("cli.remote_room_gateway");
    tell!("cli.peer_did_peer_did", peer_did = peer_did);
    tell!("cli.bind_bind_addr", bind_addr = opened.bind_addr);
    if let Some(room_url) = opened.room_urls.first() {
        tell!("cli.room_room_url", room_url = room_url);
    }
    for extra in opened.room_urls.iter().skip(1) {
        tell!("cli.also_extra", extra = extra);
    }
}

fn role_label(role: &elastos_server::room_service::RoomRole) -> &'static str {
    match role {
        elastos_server::room_service::RoomRole::Owner => "owner",
        elastos_server::room_service::RoomRole::Admin => "admin",
        elastos_server::room_service::RoomRole::Member => "member",
    }
}
