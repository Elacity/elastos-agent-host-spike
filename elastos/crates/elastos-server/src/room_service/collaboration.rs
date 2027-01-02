//! The texts of a shared conversation in the room and their delivery.

use super::*;

/// Product direction is durable; the local session supplies only UI attribution.
pub(crate) enum CollaborationTextOrigin<'a> {
    Incoming,
    Outgoing {
        local_session_token: Option<&'a str>,
    },
}

/// Outgoing rows keep delivery state independently of a local Chat session.
pub(crate) fn project_collaboration_text(
    data_dir: &Path,
    scope: (&str, &str),
    envelope_sha256: &str,
    sender_profile: &RoomProfileCardView,
    body: &str,
    issued_at: u64,
    origin: CollaborationTextOrigin<'_>,
) -> anyhow::Result<ConversationObjectView> {
    let (outgoing, local_session_token) = match origin {
        CollaborationTextOrigin::Incoming => (false, None),
        CollaborationTextOrigin::Outgoing {
            local_session_token,
        } => (true, local_session_token),
    };
    let CollaborationTextProjection {
        scope,
        event_id,
        sender_member_did,
        sender,
        sender_profile,
        body,
    } = collaboration_text_projection(scope, envelope_sha256, sender_profile, body)?;
    let object = with_locked_state(data_dir, |_, state| {
        let current_session = match local_session_token {
            Some(token) => {
                let session = validate_session_for_collaboration(data_dir, state, token)?;
                if session.member_did.as_deref() != Some(sender_member_did.as_str()) {
                    anyhow::bail!(
                        "room session does not match the collaboration sender Profile DID"
                    );
                }
                Some(current_session_identity(session))
            }
            None => None,
        };

        if let Some(existing) = state
            .objects
            .iter_mut()
            .find(|object| object.event_id == event_id)
        {
            if existing.collaboration_scope.as_ref() != Some(&scope)
                || existing.sender != sender
                || existing.sender_member_did.as_deref() != Some(sender_member_did.as_str())
                || existing.sender_profile.as_ref() != Some(&sender_profile)
                || existing.kind != ConversationObjectKind::Text
                || existing.body.as_deref() != Some(body.as_str())
                || existing.emoji.is_some()
                || existing.link.is_some()
                || existing.attachment.is_some()
                || existing.created_at != issued_at
            {
                anyhow::bail!("collaboration projection event conflicts with stored Chat object");
            }
            if outgoing && existing.delivery_state.is_none() {
                existing.delivery_state = Some(CommunityDeliveryState::Sending);
            }
            return Ok(object_view_from_record(
                existing.clone(),
                current_session.as_ref(),
            ));
        }

        let object = push_object(
            state,
            ConversationObjectRecord {
                local_request: None,
                delivery_state: outgoing.then_some(CommunityDeliveryState::Sending),
                seq: 0,
                event_id,
                collaboration_scope: Some(scope),
                sender,
                sender_member_did: Some(sender_member_did),
                sender_profile: Some(sender_profile),
                sender_actor_id: current_session
                    .as_ref()
                    .map(|session| session.actor_id.clone())
                    .unwrap_or_default(),
                kind: ConversationObjectKind::Text,
                body: Some(body),
                emoji: None,
                link: None,
                attachment: None,
                created_at: issued_at,
            },
        );
        Ok(object_view_from_record(object, current_session.as_ref()))
    })?;
    // Persist newly created Room ancestors before history or Core ACK advances.
    // Retry also checks this boundary when the exact row already exists.
    let paths = storage_paths(data_dir)?;
    #[cfg(test)]
    check_collaboration_projection_write_fault(
        &paths.objects_path,
        CollaborationProjectionWriteFault::BeforeAncestorSync,
    )?;
    let mut directory = paths.root_dir;
    loop {
        anyhow::ensure!(
            directory.starts_with(data_dir),
            "Room directory escaped its data root"
        );
        fs::File::open(&directory)?.sync_all()?;
        if directory == data_dir {
            break;
        }
        directory = directory
            .parent()
            .context("Room directory has no owned parent")?
            .to_path_buf();
    }
    Ok(object)
}

pub(super) struct CollaborationTextProjection {
    pub(super) scope: CollaborationObjectScope,
    pub(super) event_id: String,
    pub(super) sender_member_did: String,
    pub(super) sender: String,
    pub(super) sender_profile: RoomProfileCardView,
    pub(super) body: String,
}

/// Admission and projection share every deterministic Room input check.
pub(crate) fn validate_collaboration_text(
    scope: (&str, &str),
    envelope_sha256: &str,
    sender_profile: &RoomProfileCardView,
    body: &str,
) -> anyhow::Result<()> {
    collaboration_text_projection(scope, envelope_sha256, sender_profile, body).map(|_| ())
}

pub(super) fn collaboration_text_projection(
    scope: (&str, &str),
    envelope_sha256: &str,
    sender_profile: &RoomProfileCardView,
    body: &str,
) -> anyhow::Result<CollaborationTextProjection> {
    let scope = collaboration_object_scope(scope.0, scope.1)?;
    let event_id = normalize_collaboration_envelope_sha256(envelope_sha256)?;
    let sender_member_did = normalize_member_did(&sender_profile.profile_id)?;
    if sender_profile.profile_id != sender_member_did {
        anyhow::bail!("collaboration sender Profile DID is not canonical");
    }
    let sender = normalize_display_name(&sender_profile.display_name)?;
    let sender_profile = RoomProfileCardView {
        schema: sender_profile.schema.clone(),
        profile_id: sender_member_did.clone(),
        display_name: sender.clone(),
        handle: sender_profile.handle.clone(),
        updated_at: sender_profile.updated_at,
    };
    let normalized_body = normalize_object_body(body)?;
    if normalized_body != body {
        anyhow::bail!("collaboration Chat body is not canonical");
    }
    Ok(CollaborationTextProjection {
        scope,
        event_id,
        sender_member_did,
        sender,
        sender_profile,
        body: normalized_body,
    })
}

/// Internal metadata reads use the exact Runtime-owned collaboration scope
/// and verified Profile attribution. They leave the account's read state alone.
pub(crate) fn collaboration_latest_remote_message_seq(
    data_dir: &Path,
    network_id: &str,
    conversation_id: &str,
    reader_profile_did: &str,
) -> anyhow::Result<u64> {
    let scope = collaboration_object_scope(network_id, conversation_id)?;
    let reader = normalize_member_did(reader_profile_did)?;
    with_expired_read_state(data_dir, |state| {
        Ok(state
            .objects
            .iter()
            .filter(|item| {
                item.collaboration_scope.as_ref() == Some(&scope)
                    && item.sender_member_did.as_deref() != Some(reader.as_str())
                    && verified_collaboration_sender_profile(item).is_some()
            })
            .map(|item| item.seq)
            .max()
            .unwrap_or(0))
    })
}

/// The verified people a configured Community poll lists, without a session,
/// as (Profile DID, signed Profile display name): the people a Chat profile
/// card can act on, named as the card names them.
pub(crate) fn collaboration_verified_members(
    data_dir: &Path,
    network_id: &str,
    conversation_id: &str,
) -> anyhow::Result<Vec<(String, String)>> {
    let scope = collaboration_object_scope(network_id, conversation_id)?;
    with_expired_read_state(data_dir, |state| {
        Ok(participant_views_from_state(state, None, Some(&scope))
            .into_iter()
            .filter_map(|participant| Some((participant.member_did?, participant.display_name)))
            .collect())
    })
}

/// One verified Community text row, found by its envelope id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CollaborationTextRow {
    pub(crate) sender_profile_did: String,
    pub(crate) sender_display_name: String,
    pub(crate) body: String,
}

/// The verified Community text row `message_id` in this scope, when one exists
/// and its sender's Profile attribution verifies.
pub(crate) fn collaboration_text_row(
    data_dir: &Path,
    network_id: &str,
    conversation_id: &str,
    message_id: &str,
) -> anyhow::Result<Option<CollaborationTextRow>> {
    let scope = collaboration_object_scope(network_id, conversation_id)?;
    with_expired_read_state(data_dir, |state| {
        Ok(state
            .objects
            .iter()
            .filter(|item| {
                item.collaboration_scope.as_ref() == Some(&scope)
                    && item.event_id == message_id
                    && item.kind == ConversationObjectKind::Text
            })
            .find_map(|item| {
                let profile = verified_collaboration_sender_profile(item)?;
                Some(CollaborationTextRow {
                    sender_profile_did: item.sender_member_did.clone()?,
                    sender_display_name: profile.display_name.clone(),
                    body: item.body.clone()?,
                })
            }))
    })
}

pub(crate) fn collaboration_room_poll(
    data_dir: &Path,
    token: &str,
    network_id: &str,
    conversation_id: &str,
    since: u64,
) -> anyhow::Result<RoomPollView> {
    let scope = collaboration_object_scope(network_id, conversation_id)?;
    with_expired_read_state(data_dir, |state| {
        collaboration_poll_from_state(data_dir, state, token, &scope, since)
    })
}

/// Core records terminal outcomes before it prunes their signed evidence.
/// Existing Chat rows keep those outcomes while Chat is closed or restarted.
/// Matching Core originals also repair legacy rows with an empty delivery state.
pub(crate) fn persist_collaboration_delivery(
    data_dir: &Path,
    scope: (&str, &str),
    sender_profile_did: &str,
    delivery: &[crate::collaboration_core::OutgoingChatDeliveryEvidence],
    now: u64,
) -> anyhow::Result<()> {
    let scope = collaboration_object_scope(scope.0, scope.1)?;
    let sender = normalize_member_did(sender_profile_did)?;
    let paths = storage_paths(data_dir)?;
    let lockfile = match fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&paths.lock_path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    let lock = lock_state_file(lockfile)?;
    let result = (|| {
        let mut state = load_state(&paths)?;
        let evidence = delivery
            .iter()
            .map(|entry| (entry.envelope_sha256.as_str(), entry))
            .collect::<std::collections::HashMap<_, _>>();
        let mut needs_sync = false;
        for object in &mut state.objects {
            if object.collaboration_scope.as_ref() != Some(&scope)
                || object.sender_member_did.as_deref() != Some(sender.as_str())
                || verified_collaboration_sender_profile(object).is_none()
            {
                continue;
            }
            let next = match evidence.get(object.event_id.as_str()) {
                Some(entry) if entry.accepted => CommunityDeliveryState::Accepted,
                Some(entry) if entry.expires_at <= now => match object.delivery_state {
                    Some(CommunityDeliveryState::Accepted) => CommunityDeliveryState::Accepted,
                    _ => CommunityDeliveryState::Expired,
                },
                _ => continue,
            };
            object.delivery_state = Some(next);
            // A prior poll may have written this outcome without syncing it.
            // Its matching snapshot still needs durability before Core prune.
            needs_sync = true;
        }
        if needs_sync {
            write_json_atomic_with_sync(&paths.objects_path, &state.objects)?;
        }
        Ok(())
    })();
    unlock_state_file(lock)?;
    result
}

/// Refresh only this authenticated Profile's original rows. The snapshot is
/// independent of the feed cursor, so receipt/expiry changes preserve seq.
pub(crate) fn collaboration_room_poll_with_delivery(
    data_dir: &Path,
    token: &str,
    scope: (&str, &str),
    since: u64,
    reader_profile_did: &str,
    delivery: &[crate::collaboration_core::OutgoingChatDeliveryEvidence],
    now: u64,
) -> anyhow::Result<RoomPollView> {
    let scope = collaboration_object_scope(scope.0, scope.1)?;
    let reader = normalize_member_did(reader_profile_did)?;
    let paths = storage_paths(data_dir)?;
    let lockfile = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&paths.lock_path)?;
    let lock = lock_state_file(lockfile)?;
    let result = (|| {
        let mut state = load_state(&paths)?;
        let _ = expire_state_in_place(data_dir, &mut state);
        let session = validate_session_for_collaboration_read(data_dir, &state, token)?;
        if session.member_did.as_deref() != Some(reader.as_str()) {
            anyhow::bail!("Chat delivery reader does not match the room Profile");
        }
        let evidence = delivery
            .iter()
            .map(|entry| (entry.envelope_sha256.as_str(), entry))
            .collect::<std::collections::HashMap<_, _>>();
        let mut changed = false;
        for object in &mut state.objects {
            if object.collaboration_scope.as_ref() != Some(&scope)
                || object.sender_member_did.as_deref() != Some(reader.as_str())
                || verified_collaboration_sender_profile(object).is_none()
            {
                continue;
            }
            let next = match evidence.get(object.event_id.as_str()) {
                Some(entry) if entry.accepted => Some(CommunityDeliveryState::Accepted),
                // Core evidence was read before this Room lock. Preserve the
                // terminal outcome already saved by another poll or prune.
                Some(_)
                    if matches!(
                        object.delivery_state,
                        Some(CommunityDeliveryState::Accepted | CommunityDeliveryState::Expired)
                    ) =>
                {
                    object.delivery_state
                }
                Some(entry) if entry.expires_at <= now => Some(CommunityDeliveryState::Expired),
                Some(_) => Some(CommunityDeliveryState::Sending),
                // An empty Core snapshot may precede this row's prepare or
                // projection ACK. Only old, genuinely missing evidence can
                // downgrade Sending after the signed Chat lifetime plus skew.
                None
                    if object.delivery_state == Some(CommunityDeliveryState::Sending)
                        && object
                            .created_at
                            .saturating_add(crate::collaboration_product::CHAT_MESSAGE_TTL_SECS)
                            .saturating_add(
                                elastos_common::collaboration_protocol::MAX_COLLABORATION_CLOCK_SKEW_SECS,
                            )
                            < now =>
                {
                    Some(CommunityDeliveryState::Unknown)
                }
                None => object.delivery_state,
            };
            if object.delivery_state != next {
                object.delivery_state = next;
                changed = true;
            }
        }
        if changed {
            write_json_atomic_with_sync(&paths.objects_path, &state.objects)?;
        }
        collaboration_poll_from_state(data_dir, &state, token, &scope, since)
    })();
    unlock_state_file(lock)?;
    result
}

pub(super) fn collaboration_poll_from_state(
    data_dir: &Path,
    state: &RoomState,
    token: &str,
    scope: &CollaborationObjectScope,
    since: u64,
) -> anyhow::Result<RoomPollView> {
    let session = validate_session_for_collaboration_read(data_dir, state, token)?;
    let current_session = current_session_identity(session);
    let participants = participant_views_from_state(state, Some(&current_session), Some(scope));
    let scoped = state.objects.iter().filter(|item| {
        item.collaboration_scope.as_ref() == Some(scope)
            && verified_collaboration_sender_profile(item).is_some()
    });
    let own_delivery = scoped
        .clone()
        .filter(|item| item.sender_member_did.as_deref() == current_session.member_did.as_deref())
        .filter_map(|item| {
            item.delivery_state.map(|delivery| CommunityDeliveryView {
                seq: item.seq,
                state: delivery,
            })
        })
        .collect();
    let objects = scoped
        .filter(|item| item.seq > since)
        .cloned()
        .map(|item| object_view_from_record(item, Some(&current_session)))
        .collect::<Vec<_>>();
    Ok(RoomPollView {
        room_slug: state.room_slug.clone(),
        display_name: session.display_name.clone(),
        expires_at: session.expires_at,
        latest_seq: objects.last().map(|item| item.seq).unwrap_or(since),
        participants,
        objects,
        transport: RoomTransportView::default(),
        own_delivery,
    })
}
