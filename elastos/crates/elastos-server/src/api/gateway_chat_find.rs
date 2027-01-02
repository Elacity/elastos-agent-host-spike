//! Chat looks for words in the chats of its person.
//!
//! Only Chat asks this, with its own launch token. Home's Search has no way to
//! a message. It opens Chat with the word, and then Chat looks.

use super::*;
use crate::collaboration_direct_messages::DirectApiError;
use crate::library::search::Asked;
use serde_json::json;

pub(super) const REQUEST_LIMIT: usize = 4096;
/// Newest first. More words find fewer.
const MOST: usize = 100;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChatFindRequest {
    text: String,
}

#[derive(Serialize)]
struct Found {
    /// The message as Chat's page has it: the id of a direct message, the
    /// number of one in Community. Two messages may have the same words.
    id: String,
    /// The conversation. Community has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    conversation_id: Option<String>,
    chat: String,
    /// Who wrote it. Empty for the person's own words.
    from: String,
    mine: bool,
    /// The part of the message where the words stand.
    text: String,
    at: u64,
}

/// `POST /api/apps/chat-room/find`. Finding a message does not mark it as read.
pub(super) async fn chat_room_find(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(request): Json<ChatFindRequest>,
) -> Response {
    let launch = match gateway_home_token::require_home_launch_grant(
        &state.data_dir,
        &headers,
        CHAT_ROOM_CAPSULE_ID,
    ) {
        Ok(launch) => launch,
        Err(err) => return room_service_error_response(err),
    };
    let direct = gateway_room::direct_authority(&state, &headers);
    find(direct, &request.text, move || {
        gateway_room::shared_texts(&state, &headers, &launch)
    })
    .await
}

/// The same for the person who opened Home's own Chat app.
#[cfg(unix)]
pub(super) async fn chat_find_for(
    state: &GatewayState,
    person: &gateway_room::ChatPerson,
    text: &str,
) -> Response {
    let direct = gateway_room::direct_authority_for(state, person);
    let (state, person) = (state.clone(), person.clone());
    find(direct, text, move || {
        gateway_room::shared_texts_for(&state, &person)
    })
    .await
}

async fn find(
    direct: Result<gateway_room::DirectAuthorityContext, DirectApiError>,
    text: &str,
    shared: impl FnOnce() -> Option<Vec<crate::room_service::ConversationObjectView>> + Send + 'static,
) -> Response {
    let asked = Asked::new(text);
    let direct = match direct {
        Ok(direct) => Some(direct),
        // Somebody without a Profile has no contacts, and so no messages.
        Err(DirectApiError::Authority | DirectApiError::ServiceUnavailable) => None,
        Err(error) => return gateway_room::direct_api_error_response(error),
    };
    let looked = tokio::task::spawn_blocking(move || {
        let mut found = Vec::new();
        if asked.is_empty() {
            return Ok((found, true));
        }
        if let Some(direct) = direct {
            let service = direct.service.direct_message_service();
            let store = direct.authority.store.as_ref();
            let messages = service
                .messages_with(store, &direct.authority.profile, |text| asked.is_in(text))?;
            found.extend(messages.into_iter().map(|message| Found {
                id: message.message_id,
                from: match message.incoming {
                    true => message.display_name.clone(),
                    false => String::new(),
                },
                conversation_id: Some(message.conversation_id),
                chat: message.display_name,
                mine: !message.incoming,
                text: asked.part_of(&message.text),
                at: message.created_at,
            }));
        }
        let shared = shared();
        let shared_is_open = shared.is_some();
        for object in shared.unwrap_or_default() {
            if let Some(text) = object.body.filter(|text| asked.is_in(text)) {
                let mine = object.from_current_session;
                found.push(Found {
                    id: object.seq.to_string(),
                    conversation_id: None,
                    chat: "Community".to_string(),
                    from: if mine { String::new() } else { object.sender },
                    mine,
                    text: asked.part_of(&text),
                    at: object.created_at,
                });
            }
        }
        Ok::<_, DirectApiError>((found, shared_is_open))
    });
    match looked.await {
        Ok(Ok((mut found, shared_is_open))) => {
            found.sort_by_key(|message| std::cmp::Reverse(message.at));
            let count = found.len();
            found.truncate(MOST);
            Json(json!({
                "schema": "elastos.chat.found/v1",
                "found": count,
                // Chat opens Community a moment after its window. Ask again then.
                "community": shared_is_open,
                "messages": found,
            }))
            .into_response()
        }
        Ok(Err(error)) => gateway_room::direct_api_error_response(error),
        Err(error) => room_service_join_error_response(error),
    }
}
