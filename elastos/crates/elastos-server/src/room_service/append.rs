//! Local room sends. Keep the request and its object in one locked write.
use super::*;

pub(crate) fn append_requested(
    data_dir: &Path,
    token: &str,
    body: &str,
    request: &str,
) -> anyhow::Result<ConversationObjectView> {
    Ok(append(data_dir, token, body, Some(request))?.object)
}

pub fn append_object(
    data_dir: &Path,
    token: &str,
    body: &str,
) -> anyhow::Result<ConversationObjectView> {
    Ok(append_object_with_transport(data_dir, token, body)?.object)
}

pub fn append_object_with_transport(
    data_dir: &Path,
    token: &str,
    body: &str,
) -> anyhow::Result<AppendedConversationObject> {
    append(data_dir, token, body, None)
}

fn append(
    data_dir: &Path,
    token: &str,
    body: &str,
    request: Option<&str>,
) -> anyhow::Result<AppendedConversationObject> {
    let draft = classify_object_body(body)?;
    with_locked_state(data_dir, |paths, state| {
        let (sender, sender_member_did, sender_actor_id, current_session, is_guest) = {
            let session = validate_session(data_dir, state, token)?;
            session.last_seen_at = now_ts();
            (
                session.display_name.clone(),
                session.member_did.clone(),
                session.actor_id.clone(),
                current_session_identity(session),
                is_guest_session(session),
            )
        };
        // A local person's actor survives session rotation. A web guest who comes back
        // is somebody new, and sends again what nobody confirmed the last time: their
        // page's random name for it says that it is the same message. While the first
        // sender is still here, that is somebody else's. Neither a token nor the request
        // goes on the wire.
        let whose = match is_guest {
            true => "web guest",
            false => sender_actor_id.as_str(),
        };
        let is_here = |actor: &str| state.sessions.iter().any(|it| it.actor_id == actor);
        let local_request = if let Some(request) = request {
            let name = room_envelope_sha256(&(whose, request))?;
            let words = room_envelope_sha256(&body)?;
            for known in state.objects.iter().rev() {
                let Some((id, text)) = &known.local_request else {
                    continue;
                };
                let same = known.sender_actor_id == sender_actor_id
                    || is_guest && !is_here(&known.sender_actor_id);
                if id == &name && same {
                    anyhow::ensure!(
                        text == &words,
                        "this request_id was used for another message"
                    );
                    return Ok(AppendedConversationObject {
                        object: object_view_from_record(known.clone(), Some(&current_session)),
                        sender_member_did,
                        transport_envelope: None,
                    });
                }
            }
            Some((name, words))
        } else {
            None
        };
        let created_at = now_ts();
        let object = push_object(
            state,
            ConversationObjectRecord {
                local_request,
                delivery_state: None,
                seq: 0,
                event_id: new_object_event_id(),
                collaboration_scope: None,
                sender,
                sender_member_did: sender_member_did.clone(),
                sender_profile: None,
                sender_actor_id,
                kind: draft.kind,
                body: draft.body,
                emoji: draft.emoji,
                link: draft.link,
                attachment: None,
                created_at,
            },
        );
        let transport_envelope = transport_envelope_from_record(paths, state, &object);
        Ok(AppendedConversationObject {
            object: object_view_from_record(object, Some(&current_session)),
            sender_member_did,
            transport_envelope,
        })
    })
}
