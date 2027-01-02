//! Chat between friends over HTTP: ticks, answers, photos and files, deleting
//! for oneself, a search in one chat, unread marks and quiet hours.
//!
//! These routes only read a request and write an answer. What a chat is and may
//! do lies in `collaboration_direct_messages`, where Home's Chat app asks too.

use super::gateway_room::{direct_api_error_response, direct_authority, DirectAuthorityContext};
#[cfg(unix)]
use super::gateway_room::{direct_authority_for, ChatPerson};
use super::*;
use crate::collaboration_direct_messages::content::DirectFile;
use crate::collaboration_direct_messages::files::FileSizeRefused;
use crate::collaboration_direct_messages::notes::QuietHours;
use crate::collaboration_direct_messages::view::{ChatFile, ChatOverview, FriendChat};
use crate::collaboration_direct_messages::waiting::DirectExtras;
use crate::collaboration_direct_messages::{
    DirectApiError, DirectDeliveryStatus, DirectSendAuthority, DirectSendIntent,
};
use futures_util::StreamExt as _;

pub(super) const MAX_FILE_BYTES: usize =
    crate::collaboration_direct_messages::content::MAX_FILE_BYTES as usize;

type JsonBody<T> = Result<Json<T>, axum::extract::rejection::JsonRejection>;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DetailsOptions {
    #[serde(default)]
    around: Option<String>,
    /// How many messages Chat shows. Without it, the newest that it gets first.
    #[serde(default)]
    count: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SearchOptions {
    words: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FileOptions {
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LibraryFileBody {
    uri: String,
    #[serde(default)]
    if_revision: Option<String>,
}

/// One change to the marks of a chat. Each names what it does.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case", tag = "do")]
pub(super) enum MarkBody {
    Read,
    UnreadFrom { message_id: String },
    Delete { message_id: String },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SendBody {
    pub(super) request_id: String,
    #[serde(default)]
    pub(super) text: String,
    #[serde(default)]
    pub(super) reply_to: Option<String>,
    #[serde(default)]
    pub(super) files: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct QuietHoursBody {
    hours: Option<QuietHours>,
}

fn failed(what: impl std::fmt::Display) -> Response {
    tracing::warn!(%what, "a chat request failed");
    direct_api_error_response(DirectApiError::Internal)
}

/// Runs `ask` on the chat that this person may read, off the async threads.
async fn on_chat<T: Send + 'static>(
    state: &GatewayState,
    headers: &HeaderMap,
    conversation_id: String,
    ask: impl FnOnce(FriendChat) -> Result<T, DirectApiError> + Send + 'static,
) -> Result<T, Response> {
    ask_chat(direct_authority(state, headers), conversation_id, ask).await
}

/// The same for the person who opened Home's own Chat app.
#[cfg(unix)]
pub(super) async fn on_chat_of<T: Send + 'static>(
    state: &GatewayState,
    person: &ChatPerson,
    conversation_id: &str,
    ask: impl FnOnce(FriendChat) -> Result<T, DirectApiError> + Send + 'static,
) -> Result<T, Response> {
    let authority = direct_authority_for(state, person);
    ask_chat(authority, conversation_id.to_string(), ask).await
}

async fn ask_chat<T: Send + 'static>(
    authority: Result<DirectAuthorityContext, DirectApiError>,
    conversation_id: String,
    ask: impl FnOnce(FriendChat) -> Result<T, DirectApiError> + Send + 'static,
) -> Result<T, Response> {
    let DirectAuthorityContext {
        service, authority, ..
    } = authority.map_err(direct_api_error_response)?;
    let asked = tokio::task::spawn_blocking(move || {
        let messages = service.direct_message_service();
        let chat = messages.chat(
            authority.store.as_ref(),
            &authority.profile,
            &conversation_id,
        )?;
        ask(chat)
    });
    match asked.await {
        Ok(answer) => answer.map_err(direct_api_error_response),
        Err(error) => Err(failed(error)),
    }
}

fn answered<T: Serialize>(answer: Result<T, Response>) -> Response {
    match answer {
        Ok(answer) => Json(answer).into_response(),
        Err(refusal) => refusal,
    }
}

pub(super) async fn overview(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    let found = overview_of(direct_authority(&state, &headers));
    answered(found.map_err(direct_api_error_response))
}

pub(super) fn overview_of(
    authority: Result<DirectAuthorityContext, DirectApiError>,
) -> Result<ChatOverview, DirectApiError> {
    let DirectAuthorityContext {
        service, authority, ..
    } = authority?;
    service
        .direct_message_service()
        .chat_overview(authority.store.as_ref(), &authority.profile)
}

pub(super) async fn set_quiet_hours(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    body: JsonBody<QuietHoursBody>,
) -> Response {
    let authority = direct_authority(&state, &headers);
    match body {
        Ok(Json(QuietHoursBody { hours })) => set_quiet_hours_of(authority, hours),
        Err(_) => direct_api_error_response(DirectApiError::InvalidRequest),
    }
}

pub(super) fn set_quiet_hours_of(
    authority: Result<DirectAuthorityContext, DirectApiError>,
    hours: Option<QuietHours>,
) -> Response {
    let DirectAuthorityContext {
        service, authority, ..
    } = match authority {
        Ok(authority) => authority,
        Err(error) => return direct_api_error_response(error),
    };
    answered(
        service
            .direct_message_service()
            .set_quiet_hours(authority.store.as_ref(), &authority.profile, hours)
            .map(|()| serde_json::json!({"quiet_hours": hours}))
            .map_err(direct_api_error_response),
    )
}

pub(super) async fn details(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(conversation_id): Path<String>,
    Query(options): Query<DetailsOptions>,
) -> Response {
    answered(
        on_chat(&state, &headers, conversation_id, move |chat| {
            chat.details_of(options.around.as_deref(), options.count, now_ts())
        })
        .await,
    )
}

pub(super) async fn search(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(conversation_id): Path<String>,
    Query(options): Query<SearchOptions>,
) -> Response {
    answered(
        on_chat(&state, &headers, conversation_id, move |chat| {
            chat.search(&options.words)
        })
        .await,
    )
}

pub(super) async fn mark(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(conversation_id): Path<String>,
    body: JsonBody<MarkBody>,
) -> Response {
    let Ok(Json(body)) = body else {
        return direct_api_error_response(DirectApiError::InvalidRequest);
    };
    answered(
        on_chat(&state, &headers, conversation_id, move |chat| {
            match body {
                MarkBody::Read => chat.mark_read(),
                MarkBody::UnreadFrom { message_id } => chat.mark_unread_from(&message_id),
                MarkBody::Delete { message_id } => chat.delete(&message_id),
            }?;
            Ok(serde_json::json!({"status": "ok"}))
        })
        .await,
    )
}

pub(super) async fn send(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(conversation_id): Path<String>,
    body: JsonBody<SendBody>,
) -> Response {
    let authority = direct_authority(&state, &headers);
    match body {
        Ok(Json(body)) => send_of(authority, &conversation_id, body).await,
        Err(_) => direct_api_error_response(DirectApiError::InvalidRequest),
    }
}

/// Sends a message with what the person put to it: an answer, photos, files.
pub(super) async fn send_of(
    authority: Result<DirectAuthorityContext, DirectApiError>,
    conversation_id: &str,
    body: SendBody,
) -> Response {
    let DirectAuthorityContext {
        context,
        service,
        authority,
        authority_app,
    } = match authority {
        Ok(authority) => authority,
        Err(error) => return direct_api_error_response(error),
    };
    let sent = service
        .direct_message_service()
        .send_authorized(
            DirectSendAuthority {
                contact_store: authority.store.clone(),
                profile: authority.profile.clone(),
                session_id: context.session_id(),
                proof_binding_id: context.proof_binding_id(),
                grant_id: context.grant_id(),
                authority_app: &authority_app,
            },
            DirectSendIntent {
                request_id: &body.request_id,
                conversation_id,
                text: &body.text,
                retry_existing: false,
                now: now_ts(),
            },
            DirectExtras {
                reply_to: body.reply_to.as_deref(),
                files: &body.files,
            },
        )
        .await;
    match sent {
        Ok(DirectDeliveryStatus::ReceiptSettled) => {
            Json(serde_json::json!({"status": "arrived"})).into_response()
        }
        Ok(DirectDeliveryStatus::Pending) => (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({"status": "waiting"})),
        )
            .into_response(),
        Err(error) => direct_api_error_response(error),
    }
}

fn file_refusal(code: &str, status: StatusCode, message: &str) -> Response {
    let body = serde_json::json!({"error": message, "code": code});
    (status, Json(body)).into_response()
}

pub(super) fn kept_file(file: anyhow::Result<DirectFile>) -> Response {
    match file {
        Ok(file) => Json(ChatFile::of(&file)).into_response(),
        Err(error) if error.is::<FileSizeRefused>() => file_refusal(
            "file_size",
            StatusCode::PAYLOAD_TOO_LARGE,
            say!("server.a_file_in_a_chat_has_1_byte_to_100_mb"),
        ),
        Err(error) => match error.downcast_ref::<DirectApiError>() {
            Some(error) => direct_api_error_response(*error),
            None => failed(format!("{error:#}")),
        },
    }
}

/// Keeps a photo or a file from the person's device for this chat. It is sent
/// only by a message that names it.
pub(super) async fn keep_file(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(conversation_id): Path<String>,
    Query(options): Query<FileOptions>,
    body: axum::body::Body,
) -> Response {
    // Refused before the first byte is read.
    let chat = match on_chat(&state, &headers, conversation_id, Ok).await {
        Ok(chat) => chat,
        Err(refusal) => return refusal,
    };
    let length = headers
        .get(axum::http::header::CONTENT_LENGTH)
        .and_then(|length| length.to_str().ok()?.parse::<usize>().ok());
    if length.is_some_and(|length| length > MAX_FILE_BYTES) {
        return kept_file(Err(FileSizeRefused.into()));
    }
    let (parts, mut arriving) = tokio::sync::mpsc::channel::<Option<axum::body::Bytes>>(4);
    let keeping = tokio::task::spawn_blocking(move || -> anyhow::Result<DirectFile> {
        let mut file = chat.begin_file(&options.name, now_ts())?;
        loop {
            match arriving.blocking_recv() {
                Some(Some(bytes)) => file.push(&bytes)?,
                Some(None) => return file.finish(),
                None => anyhow::bail!("the file did not arrive in full"),
            }
        }
    });
    let mut stream = body.into_data_stream();
    let mut whole = true;
    while let Some(part) = stream.next().await {
        let Ok(bytes) = part else {
            whole = false;
            break;
        };
        if parts.send(Some(bytes)).await.is_err() {
            break;
        }
    }
    if whole {
        let _ = parts.send(None).await;
    }
    drop(parts);
    match keeping.await {
        Ok(file) => kept_file(file),
        Err(error) => failed(error),
    }
}

/// Keeps a copy of a file that the person chose in Library. It is published
/// nowhere and stays in Library as it is.
pub(super) async fn keep_library_file(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(conversation_id): Path<String>,
    body: JsonBody<LibraryFileBody>,
) -> Response {
    let authority = direct_authority(&state, &headers);
    let Ok(Json(LibraryFileBody { uri, if_revision })) = body else {
        return direct_api_error_response(DirectApiError::InvalidRequest);
    };
    keep_library_file_of(&state, authority, conversation_id, uri, if_revision).await
}

pub(super) async fn keep_library_file_of(
    state: &GatewayState,
    authority: Result<DirectAuthorityContext, DirectApiError>,
    conversation_id: String,
    uri: String,
    if_revision: Option<String>,
) -> Response {
    let data_dir = state.data_dir.clone();
    let person = authority.as_ref().ok();
    let principal = person.map(|it| it.context.principal_id().to_string());
    let principal = principal.unwrap_or_default();
    let kept = ask_chat(authority, conversation_id, move |chat| {
        let keep = || -> anyhow::Result<DirectFile> {
            let (name, bytes) = crate::library::file_for_a_friend(
                &data_dir,
                &principal,
                &uri,
                if_revision.as_deref(),
                MAX_FILE_BYTES as u64,
            )?;
            let mut file = chat.begin_file(&name, now_ts())?;
            file.push(&bytes)?;
            file.finish()
        };
        Ok(keep())
    })
    .await;
    match kept {
        Err(refusal) => refusal,
        Ok(Err(error)) => match crate::library::find_library_refusal(&error) {
            Some(refusal) => {
                let (code, status) = match refusal.code {
                    "too_large" | "empty_file" => ("file_size", StatusCode::PAYLOAD_TOO_LARGE),
                    "not_found" => ("not_found", StatusCode::NOT_FOUND),
                    "stale_revision" => ("changed", StatusCode::CONFLICT),
                    _ => ("not_allowed_here", StatusCode::BAD_REQUEST),
                };
                file_refusal(
                    code,
                    status,
                    say!("server.this_library_file_cannot_go_into_a_chat"),
                )
            }
            None => kept_file(Err(error)),
        },
        Ok(kept) => kept_file(kept),
    }
}

/// A photo or a file of one message. Home told its kind from the bytes. What is
/// no photo is only ever handed over to be saved.
pub(super) async fn read_file(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path((conversation_id, message_id, file_id)): Path<(String, String, String)>,
) -> Response {
    let opened = on_chat(&state, &headers, conversation_id, move |chat| {
        chat.open_file(&message_id, &file_id)
    });
    let file = match opened.await {
        Ok(file) => file,
        Err(refusal) => return refusal,
    };
    let (kind, size) = (file.media_type.clone(), file.file.size);
    let photo = crate::collaboration_direct_messages::content::is_photo_type(&kind);
    let parts = futures_util::stream::unfold(0, move |index| {
        let file = file.clone();
        async move {
            if index >= file.parts() {
                return None;
            }
            let part = tokio::task::spawn_blocking(move || file.read(index)).await;
            let part = match part {
                Ok(Ok(part)) => Ok(part),
                Ok(Err(error)) => Err(std::io::Error::other(format!("{error:#}"))),
                Err(error) => Err(std::io::Error::other(error)),
            };
            // After a fault the stream breaks off, so no part looks whole.
            let next = if part.is_ok() { index + 1 } else { u32::MAX };
            Some((part, next))
        }
    });
    let mut response = axum::body::Body::from_stream(parts).into_response();
    let answer = response.headers_mut();
    let mut put = |name: &'static str, value: &str| {
        if let Ok(value) = HeaderValue::from_str(value) {
            answer.insert(name, value);
        }
    };
    put("content-type", &kind);
    put("content-length", &size.to_string());
    put("x-content-type-options", "nosniff");
    put("content-security-policy", "default-src 'none'; sandbox");
    put("cache-control", "no-store");
    put(
        "content-disposition",
        if photo { "inline" } else { "attachment" },
    );
    response
}
