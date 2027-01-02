use super::*;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChatDirectMessageSendRequest {
    request_id: String,
    conversation_id: String,
    text: String,
    #[serde(default)]
    retry_existing: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChatDirectMessageReadOptions {
    #[serde(default)]
    retry_details: bool,
    #[serde(default)]
    mark_read: Option<bool>,
    /// How many of the newest messages; Chat asks for more than it gets by
    /// itself when the person wants earlier ones.
    #[serde(default)]
    count: usize,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChatDirectConversationReadOptions {
    #[serde(default)]
    community_status: bool,
    /// Also the newest message of each conversation. It reads all messages, so
    /// Chat asks for it when it starts and when something new is there.
    #[serde(default)]
    last_messages: bool,
}

fn direct_conversation_read_payload(
    conversations: Vec<crate::collaboration_direct_messages::DirectConversationSummary>,
    community_unread: Option<bool>,
) -> serde_json::Value {
    let mut payload = serde_json::json!({"conversations": conversations});
    if let Some(unread) = community_unread {
        payload["community_unread"] = serde_json::json!(unread);
    }
    payload
}

const DIRECT_DELIVERY_DETAILS_ACCEPT: &str = "application/json;elastos-direct-delivery-details=1";

fn direct_delivery_details(headers: &HeaderMap) -> bool {
    headers
        .get(axum::http::header::ACCEPT)
        .is_some_and(|value| value == DIRECT_DELIVERY_DETAILS_ACCEPT)
}

fn direct_message_read_payload(
    mut messages: Vec<crate::collaboration_direct_messages::DirectMessageSummary>,
    conversation_id: &str,
    retry_details: bool,
    delivery_details: bool,
) -> serde_json::Value {
    // Released Chat already opts into retry identity and rejects unknown
    // fields. Delivery diagnostics have their own opt-in on this endpoint.
    for message in &mut messages {
        if !retry_details {
            message.request_id = None;
        }
        if !delivery_details {
            message.delivery_issue = None;
        }
    }
    serde_json::json!({"conversation_id": conversation_id, "messages": messages})
}

pub(super) fn direct_api_error_response(
    error: crate::collaboration_direct_messages::DirectApiError,
) -> Response {
    use crate::collaboration_direct_messages::DirectApiError;
    let status = match error {
        DirectApiError::InvalidRequest => StatusCode::BAD_REQUEST,
        DirectApiError::ForbiddenConversation => StatusCode::FORBIDDEN,
        DirectApiError::IntentConflict => StatusCode::CONFLICT,
        DirectApiError::RetryExpired | DirectApiError::RetryUnavailable => StatusCode::GONE,
        DirectApiError::Authority => StatusCode::UNAUTHORIZED,
        DirectApiError::ServiceUnavailable => StatusCode::SERVICE_UNAVAILABLE,
        DirectApiError::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    };
    let mut body = serde_json::json!({"error": error.to_string()});
    match error {
        DirectApiError::RetryExpired => body["code"] = serde_json::json!("retry_expired"),
        DirectApiError::RetryUnavailable => body["code"] = serde_json::json!("retry_unavailable"),
        DirectApiError::ServiceUnavailable => {
            body["code"] = serde_json::json!("direct_service_unavailable")
        }
        _ => {}
    }
    (status, Json(body)).into_response()
}

#[cfg(test)]
mod direct_retry_wire_tests {
    use super::*;

    #[test]
    fn direct_retry_wire_modes_are_explicit_and_old_requests_keep_their_behavior() {
        let old = serde_json::json!({"request_id":"message:one", "conversation_id":"direct:one", "text":"hello"});
        assert!(
            !serde_json::from_value::<ChatDirectMessageSendRequest>(old.clone())
                .unwrap()
                .retry_existing
        );
        let mut retry = old.clone();
        retry["retry_existing"] = serde_json::json!(true);
        assert!(
            serde_json::from_value::<ChatDirectMessageSendRequest>(retry.clone())
                .unwrap()
                .retry_existing
        );
        retry["retry_existing"] = serde_json::json!("true");
        assert!(serde_json::from_value::<ChatDirectMessageSendRequest>(retry).is_err());
        assert!(
            !Query::<ChatDirectMessageReadOptions>::try_from_uri(&"/messages".parse().unwrap())
                .unwrap()
                .0
                .retry_details
        );
        assert!(
            Query::<ChatDirectMessageReadOptions>::try_from_uri(
                &"/messages?retry_details=true".parse().unwrap()
            )
            .unwrap()
            .0
            .retry_details
        );
        assert!(Query::<ChatDirectMessageReadOptions>::try_from_uri(
            &"/messages?retry_details=yes".parse().unwrap()
        )
        .is_err());
        // Accept's token-only parameter is CORS-safelisted. Both released
        // query parsing and opaque-origin preflight keep their existing shape.
        let options = Query::<ChatDirectMessageReadOptions>::try_from_uri(
            &"/messages?retry_details=true".parse().unwrap(),
        )
        .unwrap()
        .0;
        assert!(options.retry_details);
        let mut headers = HeaderMap::new();
        assert!(!direct_delivery_details(&headers));
        headers.insert(
            axum::http::header::ACCEPT,
            DIRECT_DELIVERY_DETAILS_ACCEPT.parse().unwrap(),
        );
        assert!(direct_delivery_details(&headers));
        headers.insert(
            axum::http::header::ACCEPT,
            "application/json".parse().unwrap(),
        );
        assert!(!direct_delivery_details(&headers));
    }

    #[test]
    fn chat_read_intent_and_community_status_are_explicit_without_changing_old_wire_shapes() {
        let old =
            Query::<ChatDirectMessageReadOptions>::try_from_uri(&"/messages".parse().unwrap())
                .unwrap()
                .0;
        assert!(old.mark_read.unwrap_or(true));
        assert_eq!(old.count, 0);
        assert_eq!(
            Query::<ChatDirectMessageReadOptions>::try_from_uri(
                &"/messages?count=400".parse().unwrap()
            )
            .unwrap()
            .0
            .count,
            400
        );
        for (query, expected) in [("false", false), ("true", true)] {
            let options = Query::<ChatDirectMessageReadOptions>::try_from_uri(
                &format!("/messages?retry_details=true&mark_read={query}")
                    .parse()
                    .unwrap(),
            )
            .unwrap()
            .0;
            assert!(options.retry_details);
            assert_eq!(options.mark_read, Some(expected));
        }
        assert!(Query::<ChatDirectMessageReadOptions>::try_from_uri(
            &"/messages?mark_read=yes".parse().unwrap()
        )
        .is_err());
        let old_poll: RoomPollBody =
            serde_json::from_value(serde_json::json!({"since": 7})).unwrap();
        assert!(!old_poll.mark_read);
        assert!(
            serde_json::from_value::<RoomPollBody>(serde_json::json!({"since":7,"mark_read":true}))
                .unwrap()
                .mark_read
        );
        assert!(
            serde_json::from_value::<RoomPollBody>(serde_json::json!({"mark_read":"true"}))
                .is_err()
        );
        let old_list = Query::<ChatDirectConversationReadOptions>::try_from_uri(
            &"/conversations".parse().unwrap(),
        )
        .unwrap()
        .0;
        assert!(!old_list.community_status);
        assert!(
            Query::<ChatDirectConversationReadOptions>::try_from_uri(
                &"/conversations?community_status=true".parse().unwrap()
            )
            .unwrap()
            .0
            .community_status
        );
        assert!(Query::<ChatDirectConversationReadOptions>::try_from_uri(
            &"/conversations?community_status=yes".parse().unwrap()
        )
        .is_err());
        assert_eq!(
            direct_conversation_read_payload(Vec::new(), None),
            serde_json::json!({"conversations":[]})
        );
        assert_eq!(
            direct_conversation_read_payload(Vec::new(), Some(true)),
            serde_json::json!({"conversations":[],"community_unread":true})
        );
    }

    #[test]
    fn delivery_profile_uses_the_released_uri_and_safelisted_accept_header() {
        let options = Query::<ChatDirectMessageReadOptions>::try_from_uri(
            &"/messages?retry_details=true&mark_read=false"
                .parse()
                .unwrap(),
        )
        .unwrap()
        .0;
        assert!(options.retry_details);
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::ACCEPT,
            "application/json;elastos-direct-delivery-details=1"
                .parse()
                .unwrap(),
        );
        assert!(
            direct_delivery_details(&headers),
            "delivery details must use the CORS-safelisted Accept profile"
        );
        headers.insert(
            axum::http::header::ACCEPT,
            "application/json".parse().unwrap(),
        );
        assert!(!direct_delivery_details(&headers));
    }

    #[test]
    fn old_direct_reads_omit_retry_identity_and_opt_in_reads_expose_only_outgoing_identity() {
        use crate::collaboration_direct_messages::DirectMessageSummary;
        let messages = vec![
            DirectMessageSummary {
                message_id: "message:out".into(),
                request_id: Some("request:out".into()),
                direction: "outgoing",
                text: "hello".into(),
                created_at: 10,
                delivery_state: "pending",
                delivery_issue: Some(
                    crate::collaboration_direct_messages::DirectDeliveryIssue::PeerUnreachable,
                ),
            },
            DirectMessageSummary {
                message_id: "message:in".into(),
                request_id: None,
                direction: "incoming",
                text: "hi".into(),
                created_at: 11,
                delivery_state: "received",
                delivery_issue: None,
            },
        ];
        let legacy = direct_message_read_payload(messages.clone(), "direct:one", false, false);
        for message in legacy["messages"].as_array().unwrap() {
            assert_eq!(
                message
                    .as_object()
                    .unwrap()
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>(),
                [
                    "created_at",
                    "delivery_state",
                    "direction",
                    "message_id",
                    "text"
                ]
            );
        }
        let retry = direct_message_read_payload(messages.clone(), "direct:one", true, false);
        assert_eq!(retry["messages"][0]["request_id"], "request:out");
        assert!(
            retry["messages"][0].get("delivery_issue").is_none(),
            "the released retry-details reader rejects new message fields"
        );
        assert!(retry["messages"][1].get("request_id").is_none());
        let detailed = direct_message_read_payload(messages, "direct:one", true, true);
        assert_eq!(
            detailed["messages"][0]["delivery_issue"],
            "peer_unreachable"
        );
        assert!(detailed["messages"][1].get("delivery_issue").is_none());
    }

    #[tokio::test]
    async fn terminal_retry_refusals_are_typed_gone_without_changing_other_errors() {
        use crate::collaboration_direct_messages::DirectApiError;
        for (error, code) in [
            (DirectApiError::RetryExpired, "retry_expired"),
            (DirectApiError::RetryUnavailable, "retry_unavailable"),
        ] {
            let response = direct_api_error_response(error);
            assert_eq!(response.status(), StatusCode::GONE);
            let body: serde_json::Value = serde_json::from_slice(
                &axum::body::to_bytes(response.into_body(), 1024)
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(
                body,
                serde_json::json!({"error":error.to_string(), "code":code})
            );
        }
        assert_eq!(
            direct_api_error_response(DirectApiError::IntentConflict).status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            direct_api_error_response(DirectApiError::Authority).status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            direct_api_error_response(DirectApiError::ForbiddenConversation).status(),
            StatusCode::FORBIDDEN
        );
    }
}

/// Who Chat runs for: a person of this Home with their session, and the app
/// that the session names for them.
#[derive(Clone)]
pub(super) struct ChatPerson {
    pub(super) context: HomeLaunchTokenContext,
    authority_app: String,
    launch_id: String,
    expires_at: u64,
}

impl ChatPerson {
    fn of(launch: &RequiredHomeLaunchToken) -> Self {
        Self {
            context: launch.context.clone(),
            authority_app: launch.launch_context.authority_actor.clone(),
            launch_id: launch.launch_id.clone(),
            expires_at: launch.expires_at,
        }
    }

    /// The person for whom Home opened its own Chat app, from Home's record of
    /// that launch. Their session is the one of Home itself.
    pub(super) fn who_opened(context: &HomeLaunchTokenContext, session_ends: u64) -> Self {
        Self {
            context: context.clone(),
            authority_app: HOME_CAPSULE_ID.to_string(),
            launch_id: "home-chat".into(),
            expires_at: session_ends,
        }
    }
}

pub(super) struct DirectAuthorityContext {
    pub(super) context: HomeLaunchTokenContext,
    pub(super) service: crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    pub(super) authority: super::gateway_home_system::ConfiguredContactAuthority,
    // The authority actor the validated launch token proved against the
    // session grant — "home" for browser chat windows.
    pub(super) authority_app: String,
}

pub(super) fn direct_authority(
    state: &GatewayState,
    headers: &HeaderMap,
) -> Result<DirectAuthorityContext, crate::collaboration_direct_messages::DirectApiError> {
    use crate::collaboration_direct_messages::DirectApiError;
    let required =
        require_home_launch_token_binding(&state.data_dir, headers, &[CHAT_ROOM_CAPSULE_ID])
            .map_err(|_| DirectApiError::Authority)?;
    direct_authority_for(state, &ChatPerson::of(&required))
}

pub(super) fn direct_authority_for(
    state: &GatewayState,
    person: &ChatPerson,
) -> Result<DirectAuthorityContext, crate::collaboration_direct_messages::DirectApiError> {
    use crate::collaboration_direct_messages::DirectApiError;
    let ChatPerson {
        context,
        authority_app,
        ..
    } = person.clone();
    let service = state
        .collaboration_discovery_service
        .clone()
        .ok_or(DirectApiError::ServiceUnavailable)?;
    let authority = super::gateway_home_system::load_configured_contact_authority_for_context(
        &state.data_dir,
        &context,
        Some(&service),
    )
    .map_err(|_| DirectApiError::Internal)?
    .ok_or(DirectApiError::Authority)?;
    keep_contact_sync(&service, &context, &authority);
    Ok(DirectAuthorityContext {
        context,
        service,
        authority,
        authority_app,
    })
}

pub(super) async fn chat_direct_conversations(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(options): Query<ChatDirectConversationReadOptions>,
) -> Response {
    match direct_authority(&state, &headers) {
        Ok(authority) => direct_conversations(&state, authority, options),
        Err(error) => direct_api_error_response(error),
    }
}

/// The person's conversations with their contacts, for Home's own Chat app.
#[cfg(unix)]
pub(super) fn direct_conversations_for(state: &GatewayState, person: &ChatPerson) -> Response {
    match direct_authority_for(state, person) {
        Ok(authority) => {
            let options = ChatDirectConversationReadOptions {
                community_status: true,
                last_messages: true,
            };
            direct_conversations(state, authority, options)
        }
        Err(error) => direct_api_error_response(error),
    }
}

fn direct_conversations(
    state: &GatewayState,
    authority: DirectAuthorityContext,
    options: ChatDirectConversationReadOptions,
) -> Response {
    let DirectAuthorityContext {
        context,
        service,
        authority,
        ..
    } = authority;
    match service
        .direct_message_service()
        .conversation_summaries(authority.store.as_ref())
    {
        Ok(mut conversations) => {
            let unread = crate::notifications::unread_direct_message_conversations(
                &state.data_dir,
                authority.store.local_profile_did(),
            )
            .unwrap_or_default();
            for conversation in &mut conversations {
                conversation.unread = unread.contains(&conversation.conversation_id);
            }
            use crate::collaboration_direct_messages::{
                CollaborationDirectMessageService as Messages, DirectApiError,
            };
            let messages = service
                .direct_message_service()
                .messages_of_the_list(authority.store.as_ref(), &authority.profile);
            if let Err(error) = &messages {
                tracing::warn!("Chat lists its conversations by name only: {error:#}");
            }
            Messages::sort_newest_first(
                &mut conversations,
                messages.as_deref().unwrap_or_default(),
            );
            if options.last_messages {
                let messages = messages.map_err(|_| DirectApiError::Internal);
                let added =
                    messages.and_then(|all| Messages::add_last_messages(&mut conversations, all));
                if let Err(error) = added {
                    return direct_api_error_response(error);
                }
            }
            let community_unread = if options.community_status {
                match state.community_reads(&context) {
                    Some(port) => {
                        match port.community_unread(&state.data_dir, &authority.profile, now_ts()) {
                            Ok(unread) => Some(unread),
                            Err(error) => return room_service_error_response(error),
                        }
                    }
                    None => Some(false),
                }
            } else {
                None
            };
            Json(direct_conversation_read_payload(
                conversations,
                community_unread,
            ))
            .into_response()
        }
        Err(error) => direct_api_error_response(error),
    }
}

/// What tells one state of a person's stored messages from another: when and
/// where each of their files was written.
#[cfg(unix)]
pub(super) type MessagesOnDisk = Vec<Option<(u64, i64, i64, u64)>>;

#[cfg(unix)]
pub(super) fn messages_on_disk(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> MessagesOnDisk {
    use std::os::unix::fs::MetadataExt as _;
    let stamp = |object: &&str| {
        let uri = format!("{}/{object}", context.root().localhost_root());
        let path = elastos_common::localhost::rooted_localhost_fs_path(data_dir, &uri)?;
        let file = std::fs::symlink_metadata(path).ok()?;
        Some((file.ino(), file.mtime(), file.mtime_nsec(), file.len()))
    };
    let objects = crate::collaboration_direct_messages::STORED_OBJECTS;
    objects.iter().map(stamp).collect()
}

/// The newest message of each conversation that this person may read.
#[cfg(unix)]
pub(super) fn newest_messages_for(
    state: &GatewayState,
    person: &ChatPerson,
) -> Option<
    Vec<(
        String,
        crate::collaboration_direct_messages::DirectLastMessage,
    )>,
> {
    let DirectAuthorityContext {
        service, authority, ..
    } = direct_authority_for(state, person).ok()?;
    let (messages, store) = (service.direct_message_service(), authority.store.as_ref());
    let mut conversations = messages.conversation_summaries(store).ok()?;
    let listed = messages.messages_of_the_list(store, &authority.profile);
    use crate::collaboration_direct_messages::CollaborationDirectMessageService as Messages;
    let read = listed.and_then(|all| Ok(Messages::add_last_messages(&mut conversations, all)?));
    if let Err(error) = read {
        tracing::warn!("Chat lists its conversations without their newest lines: {error:#}");
        return None;
    }
    let newest = conversations.into_iter();
    let newest = newest.filter_map(|row| Some((row.conversation_id, row.last?)));
    Some(newest.collect())
}

pub(super) async fn chat_direct_conversation_messages(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(conversation_id): Path<String>,
    Query(options): Query<ChatDirectMessageReadOptions>,
) -> Response {
    let details = direct_delivery_details(&headers);
    match direct_authority(&state, &headers) {
        Ok(authority) => direct_messages(&state, authority, &conversation_id, options, details)
            .await
            .map(Json)
            .into_response(),
        Err(error) => direct_api_error_response(error),
    }
}

async fn direct_messages(
    state: &GatewayState,
    authority: DirectAuthorityContext,
    conversation_id: &str,
    options: ChatDirectMessageReadOptions,
    delivery_details: bool,
) -> Result<serde_json::Value, Response> {
    let DirectAuthorityContext {
        context,
        service,
        authority,
        ..
    } = authority;
    let notice = if options.mark_read.unwrap_or(true) && state.keeps_reads(&context) {
        crate::notifications::direct_message_notice(
            &state.data_dir,
            authority.store.local_profile_did(),
            conversation_id,
        )
        .ok()
        .flatten()
    } else {
        None
    };
    // It reads and checks the whole store, off the threads that answer others.
    let read = {
        let (messages, store) = (service.direct_message_service(), authority.store.clone());
        let (profile, conversation) = (authority.profile.clone(), conversation_id.to_owned());
        let count = options.count;
        move || messages.newest_message_summaries(&store, &profile, &conversation, count, now_ts())
    };
    let read = tokio::task::spawn_blocking(read).await.unwrap_or(Err(
        crate::collaboration_direct_messages::DirectApiError::Internal,
    ));
    match read {
        Ok(messages) => {
            if let Some(notice) = notice {
                let _ = notice.resolve(&state.data_dir);
            }
            Ok(direct_message_read_payload(
                messages,
                conversation_id,
                options.retry_details,
                delivery_details,
            ))
        }
        Err(error) => Err(direct_api_error_response(error)),
    }
}

pub(super) async fn chat_direct_message_send(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    request: Result<Json<ChatDirectMessageSendRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let authority = match direct_authority(&state, &headers) {
        Ok(authority) => authority,
        Err(error) => return direct_api_error_response(error),
    };
    match request {
        Ok(Json(request)) => direct_send(authority, request).await,
        Err(_) => direct_api_error_response(
            crate::collaboration_direct_messages::DirectApiError::InvalidRequest,
        ),
    }
}

/// Sends one message, or tries one that is on its way again, for Home's own
/// Chat app.
pub(super) async fn direct_send_for(
    state: &GatewayState,
    person: &ChatPerson,
    conversation_id: &str,
    text: &str,
    request_id: &str,
    retry_existing: bool,
) -> Response {
    let request = ChatDirectMessageSendRequest {
        request_id: request_id.to_string(),
        conversation_id: conversation_id.to_string(),
        text: text.to_string(),
        retry_existing,
    };
    match direct_authority_for(state, person) {
        Ok(authority) => direct_send(authority, request).await,
        Err(error) => direct_api_error_response(error),
    }
}

async fn direct_send(
    authority: DirectAuthorityContext,
    request: ChatDirectMessageSendRequest,
) -> Response {
    let DirectAuthorityContext {
        context,
        service,
        authority,
        authority_app,
    } = authority;
    let now = now_ts();
    match service
        .direct_message_service()
        .send_text_authorized(
            crate::collaboration_direct_messages::DirectSendAuthority {
                contact_store: authority.store.clone(),
                profile: authority.profile.clone(),
                session_id: context.session_id(),
                proof_binding_id: context.proof_binding_id(),
                grant_id: context.grant_id(),
                authority_app: &authority_app,
            },
            crate::collaboration_direct_messages::DirectSendIntent {
                request_id: &request.request_id,
                conversation_id: &request.conversation_id,
                text: &request.text,
                retry_existing: request.retry_existing,
                now,
            },
        )
        .await
    {
        Ok(crate::collaboration_direct_messages::DirectDeliveryStatus::ReceiptSettled) => {
            Json(serde_json::json!({"status":"receipt_settled"})).into_response()
        }
        Ok(crate::collaboration_direct_messages::DirectDeliveryStatus::Pending) => (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({"status":"pending"})),
        )
            .into_response(),
        Err(error) => direct_api_error_response(error),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RoomPollBody {
    #[serde(default)]
    since: u64,
    #[serde(default)]
    mark_read: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RoomSendBody {
    request_id: String,
    body: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChatRoomAttachLibraryBody {
    uri: String,
    #[serde(default)]
    if_revision: Option<String>,
    request_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChatRoomAccessPolicyBody {
    pub(super) allow_guest_invites: bool,
    pub(super) allow_member_invites: bool,
    pub(super) allow_members_to_host_guests: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChatRoomMemberInviteBody {
    pub(super) contact_id: String,
    #[serde(default)]
    pub(super) role: Option<crate::room_service::RoomRole>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChatRoomMemberRemoveBody {
    pub(super) member_profile_did: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChatRoomInviteRevokeBody {
    pub(super) invite_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChatRoomJoinInviteCreateBody {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChatRoomJoinInviteJoinBody {
    #[serde(flatten)]
    _body: serde_json::Value,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChatRoomJoinInviteAcceptanceBody {
    acceptance: crate::room_service::SignedRoomAcceptEnvelope,
}

#[derive(Debug, Serialize)]
struct ChatRoomGuestKickResponse {
    status: String,
    display_name: String,
    device_label: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RoomUploadStartBody {
    file_name: String,
    #[serde(default)]
    mime_type: String,
    size_bytes: u64,
}

fn decode_guarded_room_body<T>(body: serde_json::Value) -> Result<T, (StatusCode, String)>
where
    T: serde::de::DeserializeOwned,
{
    serde_json::from_value(body).map_err(|err| (StatusCode::UNPROCESSABLE_ENTITY, err.to_string()))
}

async fn room_service_summary(state: GatewayState, context: HomeLaunchTokenContext) -> Response {
    let data_dir = state.data_dir.clone();
    let summary_result =
        tokio::task::spawn_blocking(move || load_room_summary_with_identity(&data_dir, &context))
            .await;
    match summary_result {
        Ok(Ok(mut summary)) => {
            summary.transport = room_transport_view(&state);
            Json(GatewayRoomSummary::from(summary)).into_response()
        }
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

fn hide_admin_chat_join_requests(summary: &mut GatewayRoomSummary) {
    summary.pending_count = 0;
    summary.latest_request_name = None;
    summary.latest_request_device = None;
    summary.pending_requests.clear();
}

pub(super) async fn chat_room_summary(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, CHAT_ROOM_CAPSULE_ID) {
            Ok(context) => context,
            Err(_) => {
                return (
                    StatusCode::FORBIDDEN,
                    "chat_room_summary_requires_chat_launch",
                )
                    .into_response();
            }
        };
    chat_summary_for(state, context).await
}

pub(super) async fn chat_summary_for(
    state: GatewayState,
    context: HomeLaunchTokenContext,
) -> Response {
    if state.collaboration_chat_product_port.is_none() {
        if ensure_admin_context(&state.data_dir, &context).is_ok() {
            return room_service_summary(state, context).await;
        }
        let data_dir = state.data_dir.clone();
        let summary_result = tokio::task::spawn_blocking(move || {
            load_room_summary_with_identity(&data_dir, &context)
        })
        .await;
        return match summary_result {
            Ok(Ok(mut summary)) => {
                summary.transport = room_transport_view(&state);
                let mut view = GatewayRoomSummary::from(summary);
                hide_admin_chat_join_requests(&mut view);
                Json(view).into_response()
            }
            Ok(Err(err)) => room_service_error_response(err),
            Err(err) => room_service_join_error_response(err),
        };
    }
    Json(serde_json::json!({
        "room_slug": crate::room_service::room_slug(),
        "pending_count": 0,
        "active_session_count": 0,
        "browser_access_allowed": false,
        "browser_access_block_reason": say!("server.configured_collaboration_chat_is_available"),
        "transport": room_transport_view(&state),
    }))
    .into_response()
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct CarrierBootstrapQuery {
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    scope: Option<String>,
}

pub(super) async fn gateway_carrier_bootstrap(
    State(state): State<GatewayState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    headers: HeaderMap,
    Query(query): Query<CarrierBootstrapQuery>,
) -> Response {
    let public =
        gateway_frontdoor::public_publisher_bootstrap(&state.data_dir, uri.path(), uri.query());
    if !public && gateway_home_token::require_gateway_launch(&state.data_dir, &headers).is_err() {
        return (
            StatusCode::FORBIDDEN,
            "Carrier bootstrap requires an authorized caller",
        )
            .into_response();
    }
    let publisher_bootstrap = carrier_bootstrap_query_requests_publisher(&query);
    let bootstrap = if publisher_bootstrap {
        match gateway_provider_carrier_bootstrap(&state).await {
            Ok(bootstrap) => bootstrap,
            Err(response) => return response,
        }
    } else {
        match managed_runtime_carrier_bootstrap(state.data_dir.clone()).await {
            Some(bootstrap) => bootstrap,
            None => match gateway_provider_carrier_bootstrap(&state).await {
                Ok(bootstrap) => bootstrap,
                Err(response) => return response,
            },
        }
    };
    let mut body = serde_json::json!({
        "schema": "elastos.carrier.bootstrap/v1", "transport": "carrier",
        "ticket": bootstrap.ticket, "node_id": bootstrap.node_id,
        "role": if publisher_bootstrap { "publisher" } else { "runtime" }, "generated_at": now_ts(),
    });
    if !public {
        body["did"] = serde_json::Value::String(
            load_existing_gateway_runtime_did(&state.data_dir).unwrap_or_default(),
        );
    }

    (StatusCode::OK, [(CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

fn carrier_bootstrap_query_requests_publisher(query: &CarrierBootstrapQuery) -> bool {
    query
        .role
        .as_deref()
        .or(query.scope.as_deref())
        .is_some_and(|value| matches!(value, "publisher" | "source" | "trusted-source"))
}

async fn gateway_provider_carrier_bootstrap(
    state: &GatewayState,
) -> Result<CarrierBootstrapTicket, Response> {
    let Some(registry) = state.provider_registry.as_ref().cloned() else {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "Collaboration bootstrap unavailable",
        )
            .into_response());
    };
    match crate::carrier::read_private_carrier_ticket(&registry, true).await {
        Ok(ticket) => Ok(CarrierBootstrapTicket {
            ticket: ticket.ticket,
            node_id: ticket.node_id,
        }),
        Err(err) => Err((
            StatusCode::SERVICE_UNAVAILABLE,
            format!("Collaboration bootstrap unavailable: {err}"),
        )
            .into_response()),
    }
}

#[derive(Debug, Clone)]
struct CarrierBootstrapTicket {
    ticket: String,
    node_id: String,
}

fn carrier_bootstrap_from_body(body: &serde_json::Value) -> Option<CarrierBootstrapTicket> {
    let data = body.get("data").unwrap_or(&serde_json::Value::Null);
    let ticket = data
        .get("ticket")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .trim();
    let node_id = data
        .get("node_id")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .trim();
    if ticket.is_empty() || node_id.is_empty() {
        return None;
    }
    Some(CarrierBootstrapTicket {
        ticket: ticket.to_string(),
        node_id: node_id.to_string(),
    })
}

async fn managed_runtime_carrier_bootstrap(
    data_dir: std::path::PathBuf,
) -> Option<CarrierBootstrapTicket> {
    if let Some(coords) = load_home_runtime_coords(&data_dir) {
        if let Some(bootstrap) = managed_runtime_carrier_bootstrap_from_coords(
            coords.api_url.clone(),
            coords.attach_secret.clone(),
        )
        .await
        {
            return Some(bootstrap);
        }
    }
    let coords = crate::runtime_control::ensure_runtime_for_chat(&data_dir)
        .await
        .ok()?;
    managed_runtime_carrier_bootstrap_from_coords(coords.api_url, coords.attach_secret).await
}

async fn managed_runtime_carrier_bootstrap_from_coords(
    api_url: String,
    attach_secret: String,
) -> Option<CarrierBootstrapTicket> {
    tokio::task::spawn_blocking(move || {
        let coords = GatewayRuntimeCoords {
            api_url,
            attach_secret,
        };
        let client = crate::tls_provider::reqwest_blocking_loopback_client_builder()
            .timeout(Duration::from_secs(3))
            .build()
            .ok()?;
        let shell_token = attach_runtime_token_blocking(&client, &coords, "shell")?;
        let body = private_carrier_request_blocking(
            &client,
            &coords.api_url,
            &shell_token,
            "get_ticket",
            serde_json::json!({ "exported": true }),
        )
        .ok()?;
        carrier_bootstrap_from_body(&body)
    })
    .await
    .ok()
    .flatten()
}

#[path = "gateway_room/owner_answers.rs"]
mod owner_answers;
pub(crate) use owner_answers::*;

fn private_carrier_request_blocking(
    client: &reqwest::blocking::Client,
    api: &str,
    shell_token: &str,
    op: &str,
    body: serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let response = client
        .post(format!("{api}/api/provider/peer/{op}"))
        .header(AUTHORIZATION, format!("Bearer {shell_token}"))
        .json(&body)
        .send()?;
    if !response.status().is_success() {
        anyhow::bail!("private Carrier request was refused");
    }
    let body: serde_json::Value = response.json()?;
    if body.get("status").and_then(|status| status.as_str()) == Some("error") {
        anyhow::bail!(
            "{}",
            body.get("message")
                .and_then(|message| message.as_str())
                .unwrap_or("unknown Carrier provider error")
        );
    }
    Ok(body)
}

pub(super) fn room_transport_view(state: &GatewayState) -> crate::room_service::RoomTransportView {
    state
        .collaboration_chat_product_port
        .as_ref()
        .map(|port| port.conversation_transport_view())
        .unwrap_or_else(|| crate::room_service::RoomTransportView {
            configured: false,
            available: false,
            community_joined: None,
            community_state: Some("isolated".to_string()),
            status: Some(say!("server.this_home_has_no_chats_with_other_people").to_string()),
            history: None,
        })
}

/// Profile DID → signed Profile display name, for shared-room attribution.
///
/// Sources, in authority order: the local principal's own signed Profile,
/// accepted contacts (head-superseded names), removed contacts (history keeps
/// its signed name after a relationship ends), and room membership profile
/// cards (the signed-profile projection recorded at admission — the source a
/// guest session can verify against). Presence heartbeats are deliberately
/// not a name source: they prove liveness, not identity.
#[cfg(test)]
pub(super) fn room_profile_attribution_names(
    contact_authority: Option<&gateway_home_system::ConfiguredContactAuthority>,
    room_summary: Option<&crate::room_service::RoomSummary>,
    local_identity: Option<(&str, &str)>,
) -> std::collections::HashMap<String, String> {
    let snapshot = contact_authority.and_then(|authority| authority.store.snapshot().ok());
    room_profile_attribution_names_from_snapshot(
        contact_authority,
        snapshot.as_ref(),
        room_summary,
        local_identity,
    )
}
fn room_profile_attribution_names_from_snapshot(
    contact_authority: Option<&gateway_home_system::ConfiguredContactAuthority>,
    snapshot: Option<&crate::collaboration_contact_store::CollaborationContactStoreSnapshot>,
    room_summary: Option<&crate::room_service::RoomSummary>,
    local_identity: Option<(&str, &str)>,
) -> std::collections::HashMap<String, String> {
    let mut names = std::collections::HashMap::new();
    if let Some(summary) = room_summary {
        for member in &summary.room_control.members {
            if let Some(card) = &member.profile_card {
                names.insert(member.member_did.clone(), card.display_name.clone());
            }
        }
    }
    if let Some(authority) = contact_authority {
        if let Some(snapshot) = snapshot {
            for removed in snapshot.removed() {
                names.insert(
                    removed.remote_profile_did().to_string(),
                    removed.display_name().to_string(),
                );
            }
            for contact in snapshot.contacts() {
                names.insert(
                    contact.remote_profile_did().to_string(),
                    contact.remote_display_name().to_string(),
                );
            }
        }
        names.insert(
            authority.profile.document().profile_did.clone(),
            authority.profile.document().display_name.clone(),
        );
    }
    // The polling principal's own signed Profile names its session identity
    // even before any contact store exists — a fresh configured home still
    // names its owner.
    if let Some((member_did, display_name)) = local_identity {
        names.insert(member_did.to_string(), display_name.to_string());
    }
    names
}

/// The polling principal's session member DID and signed Profile display
/// name, when both resolve. This is the launch-context half of the name map;
/// it never invents a name.
fn room_local_profile_identity(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> Option<(String, String)> {
    let (member_did, _) = trusted_configured_chat_profile(data_dir, context).ok()?;
    let card = gateway_home_system::home_room_profile_card_projection(data_dir, context).ok()??;
    Some((member_did, card.display_name))
}

/// Collects the relationship facts behind Community profile cards from this
/// principal's signed contact store.
pub(super) fn participant_card_directory(
    read_snapshot: Option<
        &crate::collaboration_contact_store::CollaborationContactReadSnapshot<'_>,
    >,
    presence_snapshot: Option<&crate::collaboration_presence::CollaborationPresenceSnapshot>,
    local_profile_did: Option<&str>,
) -> anyhow::Result<ParticipantCardDirectory> {
    let mut directory = ParticipantCardDirectory {
        local_profile_did: local_profile_did.map(str::to_string),
        ..ParticipantCardDirectory::default()
    };
    // Members whose Home announced Community presence; everyone else shows
    // their last Community message time instead.
    let now = now_ts();
    if let Some(snapshot) = presence_snapshot {
        for record in snapshot
            .records()
            .iter()
            .filter(|record| record.expires_at() > now)
        {
            directory
                .present
                .entry(record.sender_profile_did().to_string())
                .and_modify(|member: &mut PresentMember| {
                    if record.last_seen_at() > member.last_seen_at {
                        member.display_name = record.display_name().to_string();
                        member.last_seen_at = record.last_seen_at();
                    }
                })
                .or_insert_with(|| PresentMember {
                    display_name: record.display_name().to_string(),
                    last_seen_at: record.last_seen_at(),
                });
        }
    }
    if let Some(store) = read_snapshot {
        drop_removed_presence(&mut directory.present, &store.never_online()?);
        directory.relationships = gateway_home_system::contact_relationships(store, now);
    }
    Ok(directory)
}

/// The later presence of a removed contact, or of somebody who is blocked, does
/// not put them back in the Community participant list. A new contact request is
/// a separate ask.
fn drop_removed_presence(
    present: &mut std::collections::HashMap<String, PresentMember>,
    unseen: &std::collections::BTreeSet<String>,
) {
    present.retain(|profile_did, _| !unseen.contains(profile_did));
}

/// The signed Profile display names this Home holds for Community members,
/// by Profile DID: unexpired presence first (the newest name), then verified
/// Community posts. These are the people and names Chat profile cards show.
pub(super) async fn community_member_names(
    state: &GatewayState,
    now: u64,
) -> anyhow::Result<std::collections::HashMap<String, String>> {
    let mut names = std::collections::HashMap::new();
    if let Some(port) = state.collaboration_chat_product_port.as_ref() {
        let (network_id, conversation_id) = port.history_scope();
        let (network_id, conversation_id) = (network_id.to_string(), conversation_id.to_string());
        let data_dir = state.data_dir.clone();
        names.extend(
            tokio::task::spawn_blocking(move || {
                crate::room_service::collaboration_verified_members(
                    &data_dir,
                    &network_id,
                    &conversation_id,
                )
            })
            .await??,
        );
    }
    if let Some(port) = state.collaboration_presence_product_port.as_ref() {
        if let Ok(snapshot) = port.authorized_snapshot(now).await {
            for record in snapshot
                .records()
                .iter()
                .filter(|record| record.expires_at() > now)
            {
                names.insert(
                    record.sender_profile_did().to_string(),
                    record.display_name().to_string(),
                );
            }
        }
    }
    Ok(names)
}

/// The Profile DID behind a card's opaque reference, among the people the
/// card directory lists: verified posters in this Community and members
/// whose Home announced presence. Any other reference resolves to nothing,
/// so Chat acts only on people it shows.
pub(super) async fn resolve_participant_ref(
    state: &GatewayState,
    participant_ref: &str,
) -> anyhow::Result<Option<String>> {
    Ok(community_member_names(state, now_ts())
        .await?
        .into_keys()
        .find(|member_did| home_people_contact_id(member_did) == participant_ref))
}

pub(super) const PARTICIPANT_NOT_LISTED: &str =
    say!("server.this_person_is_no_longer_listed_in_community");

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChatRoomContactRequestBody {
    pub(super) participant_ref: String,
}

/// Sends a contact request to a Community participant chosen on their
/// profile card, with or without Discovery, and answers like People's
/// request by DID: `{status, message}`. They accept or decline it in
/// Inbox. Behind a Community node that does not carry requests by DID, a
/// person visible in Discovery gets the request bound to their listing.
pub(super) async fn chat_room_contact_request(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<ChatRoomContactRequestBody>,
) -> Response {
    // The Chat session comes first, so a refused caller learns nothing about
    // this Home's contacts.
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, CHAT_ROOM_CAPSULE_ID) {
            Ok(context) => context,
            Err(err) => return room_service_error_response(err),
        };
    chat_contact_request_for(&state, context, &body.participant_ref).await
}

pub(super) async fn chat_contact_request_for(
    state: &GatewayState,
    context: HomeLaunchTokenContext,
    participant_ref: &str,
) -> Response {
    let Some(service) = state.collaboration_discovery_service.clone() else {
        return (
            StatusCode::CONFLICT,
            say!("server.contacts_are_unavailable_on_this_home"),
        )
            .into_response();
    };
    let authority = match gateway_home_system::load_configured_contact_authority_for_context(
        &state.data_dir,
        &context,
        Some(&service),
    ) {
        Ok(Some(authority)) => authority,
        Ok(None) => {
            return (
                StatusCode::CONFLICT,
                say!("server.create_your_profile_before_adding_contacts"),
            )
                .into_response()
        }
        Err(err) => return room_service_error_response(err),
    };
    let now = now_ts();
    let status = match service.read_only_status(authority.store.as_ref(), &authority.profile, now) {
        Ok(status) => status,
        Err(err) => return room_service_error_response(err),
    };
    if status.community_paused() {
        return room_service_error_response(anyhow::anyhow!(
            crate::collaboration_release_network::COMMUNITY_LEFT_DETAIL
        ));
    }
    let community_names = match community_member_names(state, now).await {
        Ok(names) => names,
        Err(err) => return room_service_error_response(err),
    };
    let Some(member_did) = community_names
        .keys()
        .find(|member_did| home_people_contact_id(member_did) == participant_ref)
        .cloned()
    else {
        return (StatusCode::CONFLICT, PARTICIPANT_NOT_LISTED).into_response();
    };
    let addable =
        matches!(
        authority
            .store
            .read_only_snapshot()
            .and_then(|read| read.relationship_with(&member_did, now)),
        Ok(crate::collaboration_contact_store::CollaborationContactRelationship::None
            | crate::collaboration_contact_store::CollaborationContactRelationship::Removed { .. }
            | crate::collaboration_contact_store::CollaborationContactRelationship::Declined)
    );
    let listed = status
        .visible_people()
        .iter()
        .find(|person| person.profile_did() == member_did);
    service
        .check_profile_relay_support(authority.store.as_ref(), &authority.profile, now)
        .await;
    if let (true, Some(person), true) = (
        addable,
        listed,
        service.profile_contact_delivery_unavailable(),
    ) {
        return match service
            .send_contact_request(
                authority.store.as_ref(),
                person.advertisement_id(),
                &authority.profile,
                now,
            )
            .await
        {
            Ok(()) => contact_request_answer(
                &crate::collaboration_discovery_runtime::ProfileContactRequestOutcome::Requested,
                Some(person.display_name()),
            ),
            Err(err) => room_service_error_response(err),
        };
    }
    send_checked_contact_request(
        &service,
        state,
        &community_names,
        &context,
        &authority,
        (&member_did, None),
        now,
    )
    .await
}

/// Binds configured shared-room attribution to signed Profile identity.
/// A visible row must already carry a verified Profile+endpoint binding from
/// the room projection; this helper may refresh the display name from signed
/// Profile sources, but it never upgrades an unverified row. The plain room
/// keeps its server-stamped home-session and guest names.
pub(super) fn apply_profile_attribution_to_room_poll(
    poll: &mut crate::room_service::RoomPollView,
    names: &std::collections::HashMap<String, String>,
) {
    for object in &mut poll.objects {
        if object.sender_profile_verified != Some(true) {
            continue;
        }
        let Some(did) = object
            .sender_member_did
            .as_deref()
            .map(str::trim)
            .filter(|did| !did.is_empty())
        else {
            continue;
        };
        if let Some(display_name) = names.get(did) {
            object.sender = display_name.clone();
        }
    }
    apply_profile_attribution_to_participants(&mut poll.participants, names);
}

pub(super) fn apply_profile_attribution_to_participants(
    participants: &mut [crate::room_service::ParticipantView],
    names: &std::collections::HashMap<String, String>,
) {
    for participant in participants {
        if participant.profile_verified != Some(true) {
            continue;
        }
        let Some(did) = participant
            .member_did
            .as_deref()
            .map(str::trim)
            .filter(|did| !did.is_empty())
        else {
            continue;
        };
        if let Some(display_name) = names.get(did) {
            participant.display_name = display_name.clone();
        }
    }
}

fn validate_room_send_request_id(request_id: &str) -> anyhow::Result<()> {
    if request_id.is_empty()
        || request_id.len() > 160
        || request_id.trim() != request_id
        || !request_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':' | b'.'))
    {
        anyhow::bail!("Chat request_id must be a canonical bounded ASCII identifier");
    }
    Ok(())
}

fn configured_attachment_unsupported_response() -> Response {
    (
        StatusCode::CONFLICT,
        say!("server.attachments_are_not_supported_in_configured"),
    )
        .into_response()
}

pub(super) fn configured_legacy_room_control_unsupported_response() -> Response {
    (
        StatusCode::CONFLICT,
        say!("server.legacy_room_controls_are_unavailable_in"),
    )
        .into_response()
}

fn leave_configured_chat(
    data_dir: &std::path::Path,
    person: &ChatPerson,
) -> anyhow::Result<Option<crate::room_service::LocalRuntimeSessionOutput>> {
    let (did, _) = trusted_configured_chat_profile(data_dir, &person.context)?;
    crate::room_service::leave_configured_collaboration_principal_session(
        data_dir,
        &did,
        person.context.principal_id(),
        &room_session_authorization(person),
    )
}

/// Whether people without a Home may ask to join the room with its link. Only
/// an admin of this Home opens or closes that door.
pub(super) async fn chat_web_door_for(
    state: &GatewayState,
    context: HomeLaunchTokenContext,
    open: bool,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_legacy_room_control_unsupported_response();
    }
    let data_dir = state.data_dir.clone();
    match tokio::task::spawn_blocking(move || {
        ensure_admin_context(&data_dir, &context)?;
        // Guests come to a person, as those with an invitation do.
        let opener = open.then(|| {
            let profile = trusted_chat_room_profile_authority(&data_dir, &context)?;
            ensure_local_room_owner_or_actor(&data_dir, &context, &profile)
        });
        let opener = opener.transpose()?;
        let opener = opener.as_deref().map(|host| (host, context.principal_id()));
        let refused = crate::room_service::set_web_door(&data_dir, opener)?;
        // Inbox asks only about those who still wait. The door is set whether
        // or not that can be written now.
        if let Ok(summary) = crate::room_service::load_summary(&data_dir) {
            let _ = crate::notifications::sync_room_notifications(&data_dir, &summary);
        }
        Ok(refused)
    })
    .await
    {
        Ok(Ok(None)) => Json(serde_json::json!({ "open": open })).into_response(),
        Ok(Ok(Some(why))) => (StatusCode::CONFLICT, why).into_response(),
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

/// Home's own Chat app ended for this person.
#[cfg(unix)]
pub(super) fn chat_leave_for(state: &GatewayState, person: &ChatPerson) -> anyhow::Result<()> {
    if state.collaboration_chat_product_port.is_some() {
        return leave_configured_chat(&state.data_dir, person).map(|_| ());
    }
    crate::room_service::close_local_principal_runtime_session(
        &state.data_dir,
        person.context.principal_id(),
        &room_session_authorization(person),
    )
}

pub(super) async fn room_service_session_leave(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let secure = request_uses_tls(&headers);
    let data_dir = state.data_dir.clone();
    if state.collaboration_chat_product_port.is_some() {
        let launch = match gateway_home_token::require_home_launch_grant(
            &data_dir,
            &headers,
            CHAT_ROOM_CAPSULE_ID,
        ) {
            Ok(context) => context,
            Err(err) => return room_service_error_response(err),
        };
        let person = ChatPerson::of(&launch);
        let result =
            tokio::task::spawn_blocking(move || leave_configured_chat(&data_dir, &person)).await;
        return match result {
            Ok(Ok(_)) => {
                let mut response =
                    Json(serde_json::json!({"status": "disconnected"})).into_response();
                let clear_room_cookie = match clear_room_session_cookie_header(secure) {
                    Ok(value) => value,
                    Err(err) => return room_service_error_response(err),
                };
                let clear_browser_cookie = match clear_browser_session_cookie_header(secure) {
                    Ok(value) => value,
                    Err(err) => return room_service_error_response(err),
                };
                response.headers_mut().append(SET_COOKIE, clear_room_cookie);
                response
                    .headers_mut()
                    .append(SET_COOKIE, clear_browser_cookie);
                response
            }
            Ok(Err(err)) => room_service_error_response(err),
            Err(err) => room_service_join_error_response(err),
        };
    }
    let token = match chat_room_access_token_from_headers(&data_dir, &headers) {
        Ok(token) => token,
        Err(err) => return room_service_error_response(err),
    };
    let clear_guest = guest_cookie_header(&headers, &token, 0, secure);
    match tokio::task::spawn_blocking(move || crate::room_service::close_session(&data_dir, &token))
        .await
    {
        Ok(Ok(left)) => {
            let guest = left.is_some().then_some(clear_guest);
            let mut response = match left {
                Some(object) => Json(object).into_response(),
                None => Json(serde_json::json!({"status": "disconnected"})).into_response(),
            };
            let clear_room_cookie = match clear_room_session_cookie_header(secure) {
                Ok(value) => value,
                Err(err) => return room_service_error_response(err),
            };
            response.headers_mut().append(SET_COOKIE, clear_room_cookie);
            // Only the cookie of this very guest. This answer can come late, when the
            // browser has let somebody else in already.
            if let Some(cookie) = guest {
                match cookie {
                    Ok(value) => response.headers_mut().append(SET_COOKIE, value),
                    Err(err) => return room_service_error_response(err),
                };
            }
            response
        }
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

pub(super) async fn room_service_poll(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<RoomPollBody>,
) -> Response {
    let data_dir = state.data_dir.clone();
    let mut reader = None;
    let token = match state.collaboration_chat_product_port.as_ref() {
        Some(_) => {
            let launch = match gateway_home_token::require_home_launch_grant(
                &data_dir,
                &headers,
                CHAT_ROOM_CAPSULE_ID,
            ) {
                Ok(context) => context,
                Err(err) => return room_service_error_response(err),
            };
            let context = launch.context.clone();
            let profile = match trusted_chat_room_profile_authority(&data_dir, &context) {
                Ok(profile) => profile,
                Err(err) => return room_service_error_response(err),
            };
            let did = profile.document().profile_did.clone();
            reader = Some((context.clone(), profile));
            let session =
                match crate::room_service::resolve_configured_collaboration_principal_session(
                    &data_dir,
                    &did,
                    context.principal_id(),
                    &room_session_authorization(&ChatPerson::of(&launch)),
                ) {
                    Ok(session) => session,
                    Err(err) => return room_service_error_response(err),
                };
            match optional_configured_room_session_token_from_headers(&headers) {
                Ok(Some(provided)) if provided != session.token => {
                    return room_service_error_response(anyhow::anyhow!(
                        "invalid or expired session for configured Chat"
                    ));
                }
                Ok(_) => session.token,
                Err(err) => return room_service_error_response(err),
            }
        }
        None => match chat_room_access_token_from_headers(&data_dir, &headers) {
            Ok(token) => token,
            Err(err) => return room_service_error_response(err),
        },
    };
    let guest = reader.is_none().then(|| token.clone());
    let mut response = room_poll(&state, reader, token, body.since, body.mark_read).await;
    if let Some(token) = guest {
        crate::api::browser_sessions::name_guest_session(&mut response, &token);
        if body.since == 0 {
            for cookie in clear_ended_guests(&state.data_dir, &headers).await {
                response.headers_mut().append(SET_COOKIE, cookie);
            }
        }
    }
    response
}

/// The shared conversation, for Home's own Chat app.
#[cfg(unix)]
pub(super) async fn room_poll_for(
    state: &GatewayState,
    person: &ChatPerson,
    mark_read: bool,
) -> Response {
    let token = match room_token_for(state, person) {
        Ok(token) => token,
        Err(err) => return room_service_error_response(err),
    };
    let reader = match state.collaboration_chat_product_port.as_ref() {
        Some(_) => match trusted_chat_room_profile_authority(&state.data_dir, &person.context) {
            Ok(profile) => Some((person.context.clone(), profile)),
            Err(err) => return room_service_error_response(err),
        },
        None => None,
    };
    room_poll(state, reader, token, 0, mark_read).await
}

/// `reader` is the person with their signed Profile. The room of this Home
/// alone has none.
async fn room_poll(
    state: &GatewayState,
    reader: Option<(
        HomeLaunchTokenContext,
        crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
    )>,
    token: String,
    since: u64,
    mark_read: bool,
) -> Response {
    let data_dir = state.data_dir.clone();
    let transport = room_transport_view(state);
    let port = state.collaboration_chat_product_port.clone();
    let discovery_service = state.collaboration_discovery_service.clone();
    let presence_snapshot = match state.collaboration_presence_product_port.as_ref() {
        Some(port) => port.authorized_snapshot(now_ts()).await.ok(),
        None => None,
    };
    let (launch_context, reader_profile) = reader.unzip();
    let community_presence = launch_context.as_ref().and_then(|context| {
        gateway_collaboration_presence::community_presence_state(state, context)
    });
    match tokio::task::spawn_blocking(move || {
        let mut poll = match port {
            Some(port) => port.conversation_poll_with_read_intent(
                &data_dir,
                &token,
                since,
                reader_profile
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("Chat reader Profile is unavailable"))?,
                mark_read,
                now_ts(),
            )?,
            None => crate::room_service::room_poll(&data_dir, &token, since)?,
        };
        let mut cards = None;
        // The configured shared room refreshes only already-verified signed
        // Profile names here: contact authority plus room membership cards
        // may refresh the display name, but they never upgrade an unverified
        // row. The plain room keeps its server-stamped home-session and
        // guest names.
        if let Some(context) = launch_context.as_ref() {
            let profile = reader_profile
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("Chat reader Profile is unavailable"))?;
            let authority = match discovery_service.as_ref() {
                Some(service) => Some(
                    gateway_home_system::configured_contact_authority_from_profile(
                        &data_dir,
                        context,
                        service,
                        profile.clone(),
                    )?,
                ),
                None => None,
            };
            let read_snapshot = match authority.as_ref() {
                Some(authority) => Some(authority.store.read_only_snapshot()?),
                None => None,
            };
            let contact_snapshot = match read_snapshot.as_ref() {
                Some(snapshot) => Some(snapshot.snapshot()?),
                None => None,
            };
            let summary = crate::room_service::load_summary(&data_dir).ok();
            let local_identity = Some((
                profile.document().profile_did.clone(),
                profile.document().display_name.clone(),
            ));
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
        Ok::<_, anyhow::Error>((poll, cards))
    })
    .await
    {
        Ok(Ok((mut output, cards))) => {
            output.transport = transport;
            let mut view = GatewayRoomPollView::from(output);
            if let Some(cards) = cards.as_ref() {
                view.apply_participant_cards(cards);
            }
            view.community_presence = community_presence;
            Json(view).into_response()
        }
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

/// Everything that the shared conversation holds for this person now, as a poll
/// gives it. `None` while Chat has not opened it yet. Nothing is marked as read.
pub(super) fn shared_texts(
    state: &GatewayState,
    headers: &HeaderMap,
    launch: &RequiredHomeLaunchToken,
) -> Option<Vec<crate::room_service::ConversationObjectView>> {
    let data_dir = &state.data_dir;
    let poll = || -> anyhow::Result<_> {
        let Some(port) = state.collaboration_chat_product_port.as_ref() else {
            let token = chat_room_access_token_from_headers(data_dir, headers)?;
            return crate::room_service::room_poll(data_dir, &token, 0);
        };
        let profile = trusted_chat_room_profile_authority(data_dir, &launch.context)?;
        let session = crate::room_service::resolve_configured_collaboration_principal_session(
            data_dir,
            &profile.document().profile_did,
            launch.context.principal_id(),
            &room_session_authorization(&ChatPerson::of(launch)),
        )?;
        port.conversation_poll(data_dir, &session.token, 0)
    };
    poll().ok().map(|poll| poll.objects)
}

/// The same for the person who opened Home's own Chat app.
#[cfg(unix)]
pub(super) fn shared_texts_for(
    state: &GatewayState,
    person: &ChatPerson,
) -> Option<Vec<crate::room_service::ConversationObjectView>> {
    let data_dir = &state.data_dir;
    let poll = || -> anyhow::Result<_> {
        let token = room_token_for(state, person)?;
        match state.collaboration_chat_product_port.as_ref() {
            Some(port) => port.conversation_poll(data_dir, &token, 0),
            None => crate::room_service::room_poll(data_dir, &token, 0),
        }
    };
    poll().ok().map(|poll| poll.objects)
}

fn chat_send_now(data_dir: &std::path::Path) -> u64 {
    #[cfg(test)]
    if let Some(frozen) = crate::api::gateway::gateway_tests::seams::chat_send_clock(data_dir) {
        return frozen;
    }
    #[cfg(not(test))]
    let _ = data_dir;
    now_ts()
}

pub(super) async fn room_service_objects_send(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<RoomSendBody>,
) -> Response {
    if let Err(err) = validate_room_send_request_id(&body.request_id) {
        return room_service_error_response(err);
    }
    let data_dir = state.data_dir.clone();
    let launch = match state.collaboration_chat_product_port.as_ref() {
        Some(_) => {
            match gateway_home_token::require_home_launch_grant(
                &data_dir,
                &headers,
                CHAT_ROOM_CAPSULE_ID,
            ) {
                Ok(context) => Some(context),
                Err(err) => return room_service_error_response(err),
            }
        }
        None => None,
    };
    let sender = match launch.as_ref() {
        Some(launch) => RoomSender::Person(Box::new(ChatPerson::of(launch))),
        None => match chat_room_access_token_from_headers(&data_dir, &headers) {
            Ok(token) => RoomSender::Session {
                who: token.clone(),
                token,
            },
            Err(err) => return room_service_error_response(err),
        },
    };
    room_send(&state, sender, body).await
}

/// A message to the shared conversation, for Home's own Chat app.
#[cfg(unix)]
pub(super) async fn room_send_for(
    state: &GatewayState,
    person: &ChatPerson,
    text: &str,
    request_id: &str,
) -> Response {
    if let Err(err) = validate_room_send_request_id(request_id) {
        return room_service_error_response(err);
    }
    let body = RoomSendBody {
        request_id: request_id.to_string(),
        body: text.to_string(),
    };
    if state.collaboration_chat_product_port.is_some() {
        return room_send(state, RoomSender::Person(Box::new(person.clone())), body).await;
    }
    match room_token_for(state, person) {
        Ok(token) => {
            let who = person.context.principal_id().to_string();
            room_send(state, RoomSender::Session { token, who }, body).await
        }
        Err(err) => room_service_error_response(err),
    }
}

enum RoomSender {
    /// To Community, signed with their Profile.
    Person(Box<ChatPerson>),
    /// To the room of this Home alone, as whoever has this session. A person of
    /// this Home gets a new one now and then, and stays the same sender.
    Session { token: String, who: String },
}

/// Keep the last 512 answers in memory as before. The room itself also
/// recognizes each request for as long as it keeps the message.
fn append_once(
    data_dir: &std::path::Path,
    (token, who): (&str, &str),
    body: &RoomSendBody,
    append: impl FnOnce(&str) -> anyhow::Result<crate::room_service::ConversationObjectView>,
) -> anyhow::Result<crate::room_service::ConversationObjectView> {
    use crate::room_service::ConversationObjectView;
    const MOST: usize = 512;
    type Taken = std::collections::VecDeque<(String, String, ConversationObjectView)>;
    static TAKEN: std::sync::Mutex<Taken> = std::sync::Mutex::new(Taken::new());
    let name = format!("{} {who} {}", data_dir.display(), body.request_id);
    // Held while it is stored: the second of two at once finds the first.
    let mut taken = TAKEN.lock().unwrap_or_else(|error| error.into_inner());
    if let Some((_, text, object)) = taken.iter().find(|(known, ..)| *known == name) {
        anyhow::ensure!(
            *text == body.body,
            "this request_id was used for another message"
        );
        // Whoever was removed since then hears no more of the room.
        crate::room_service::room_poll(data_dir, token, object.seq)?;
        return Ok(object.clone());
    }
    let object = append(&body.body)?;
    if taken.len() >= MOST {
        taken.pop_front();
    }
    taken.push_back((name, body.body.clone(), object.clone()));
    Ok(object)
}

async fn room_send(state: &GatewayState, sender: RoomSender, body: RoomSendBody) -> Response {
    let data_dir = state.data_dir.clone();
    let port = state.collaboration_chat_product_port.clone();
    let context = match &sender {
        RoomSender::Person(person) => Some(person.context.clone()),
        RoomSender::Session { .. } => None,
    };
    let profile = match context.as_ref() {
        Some(context) => {
            match gateway_home_system::load_profile_authority_for_context(&data_dir, context) {
                Ok(Some(profile)) => Some(profile),
                Ok(None) => {
                    return room_service_error_response(anyhow::anyhow!(
                        "Chat requires a signed Profile"
                    ))
                }
                Err(err) => return room_service_error_response(err),
            }
        }
        None => None,
    };
    let (token, sender) = match sender {
        RoomSender::Person(person) => {
            match start_configured_chat_room_session(&data_dir, &person) {
                Ok(session) => (session.token, String::new()),
                Err(err) => return room_service_error_response(err),
            }
        }
        RoomSender::Session { token, who } => (token, who),
    };
    let now = chat_send_now(&data_dir);
    match tokio::task::spawn_blocking(move || match (port, context, profile) {
        (Some(port), Some(context), Some(profile)) => {
            let operation = crate::collaboration_product::chat_message_request_binding(
                &body.request_id,
                context.principal_id(),
                &body.body,
                &profile,
            )?;
            let prepared = port.prepare_message(operation, &body.body, &profile, now)?;
            port.project_prepared_message(&data_dir, &prepared, Some(&token))
        }
        (None, None, None) => append_once(&data_dir, (&token, &sender), &body, |text| {
            crate::room_service::append_requested(&data_dir, &token, text, &body.request_id)
        }),
        _ => anyhow::bail!("Chat collaboration authority is inconsistent"),
    })
    .await
    {
        Ok(Ok(object)) => Json(object).into_response(),
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

pub(super) async fn room_service_upload_start(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<RoomUploadStartBody>,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_attachment_unsupported_response();
    }
    let data_dir = state.data_dir.clone();
    let token = match chat_room_access_token_from_headers(&data_dir, &headers) {
        Ok(token) => token,
        Err(err) => return room_service_error_response(err),
    };
    match tokio::task::spawn_blocking(move || {
        crate::room_service::start_attachment_upload(
            &data_dir,
            &token,
            &body.file_name,
            &body.mime_type,
            body.size_bytes,
        )
    })
    .await
    {
        Ok(Ok(output)) => Json(output).into_response(),
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

pub(super) async fn room_service_upload_chunk(
    State(state): State<GatewayState>,
    Path(upload_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_attachment_unsupported_response();
    }
    let data_dir = state.data_dir.clone();
    let token = match chat_room_access_token_from_headers(&data_dir, &headers) {
        Ok(token) => token,
        Err(err) => return room_service_error_response(err),
    };
    let offset = match upload_offset_from_headers(&headers) {
        Ok(offset) => offset,
        Err(err) => return room_service_error_response(err),
    };
    let bytes = body.to_vec();
    match tokio::task::spawn_blocking(move || {
        crate::room_service::append_attachment_upload_chunk(
            &data_dir, &token, &upload_id, offset, &bytes,
        )
    })
    .await
    {
        Ok(Ok(output)) => Json(output).into_response(),
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

pub(super) async fn room_service_upload_finish(
    State(state): State<GatewayState>,
    Path(upload_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_attachment_unsupported_response();
    }
    let data_dir = state.data_dir.clone();
    let token = match chat_room_access_token_from_headers(&data_dir, &headers) {
        Ok(token) => token,
        Err(err) => return room_service_error_response(err),
    };
    match tokio::task::spawn_blocking(move || {
        crate::room_service::finish_attachment_upload(&data_dir, &token, &upload_id)
    })
    .await
    {
        Ok(Ok(output)) => Json(output.object).into_response(),
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

#[cfg(test)]
mod community_file_post_tests {
    #[test]
    fn file_post_sizes_match_shared_decimal_fixtures() {
        let cid = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";
        let cases: Vec<(u64, String)> = serde_json::from_str(include_str!(
            "../../../../../capsules/_shared/byte-format-cases.json"
        ))
        .unwrap();
        for (bytes, size) in cases {
            let (body, name) = super::file_post("notes.txt", bytes, cid);
            assert_eq!(body, format!("notes.txt · {size} · elastos://{cid}"));
            assert_eq!(name, "notes.txt");
        }
    }

    #[test]
    fn a_file_post_is_one_exact_line_within_the_body_limit() {
        let cid = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";
        let (body, name) = super::file_post("a\nb\tc.txt", 30, cid);
        assert_eq!(body, format!("a b c.txt · 30 B · elastos://{cid}"));
        assert_eq!(name, "a b c.txt");
        let long = "x".repeat(2_100);
        let (body, name) = super::file_post(&long, 3_565_158, cid);
        assert_eq!(
            body.chars().count(),
            crate::room_service::MAX_OBJECT_BODY_LEN
        );
        assert!(name.ends_with('…'));
        assert!(body.ends_with(&format!(" · 3.6 MB · elastos://{cid}")));
        let (body, _) = super::file_post(&"y".repeat(300), 1024, cid);
        assert_eq!(
            body,
            format!("{} · 1.0 KB · elastos://{cid}", "y".repeat(300))
        );
    }
}

/// The message for one file, in Community and to one person:
/// `<name> · <size> · elastos://<cid>`, one line, within the Chat body limit
/// (the name gives way).
pub(super) fn file_post(name: &str, size_bytes: u64, cid: &str) -> (String, String) {
    let name: String = name
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let name = if name.is_empty() {
        "file".to_string()
    } else {
        name
    };
    let tail = format!(
        " · {} · elastos://{cid}",
        format_shared_file_size(size_bytes)
    );
    let room = crate::room_service::MAX_OBJECT_BODY_LEN.saturating_sub(tail.chars().count());
    let name = if name.chars().count() > room {
        let mut short: String = name.chars().take(room.saturating_sub(1)).collect();
        short.push('…');
        short
    } else {
        name
    };
    (format!("{name}{tail}"), name)
}

/// Community attach: the sender's own Library file goes through the one
/// Library publish (pinned on this Home only, Published in Library, withdrawn
/// with Unpublish), then its link is posted through the normal signed Chat
/// send. A post that fails keeps the publication: the same `request_id` posts
/// it again without publishing anything new.
pub(super) async fn chat_room_attach_library(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<ChatRoomAttachLibraryBody>,
) -> Response {
    if let Err(err) = validate_room_send_request_id(&body.request_id) {
        return attach_library_response(
            StatusCode::BAD_REQUEST,
            None,
            attach_library_error_body("invalid_request", &err.to_string()),
        );
    }
    let data_dir = state.data_dir.clone();
    let (Some(port), Some(registry)) = (
        state.collaboration_chat_product_port.clone(),
        state.provider_registry.clone(),
    ) else {
        return attach_library_response(
            StatusCode::CONFLICT,
            None,
            attach_library_error_body(
                "unsupported",
                say!("server.files_can_be_posted_only_in_community"),
            ),
        );
    };
    let launch = match gateway_home_token::require_home_launch_grant(
        &data_dir,
        &headers,
        CHAT_ROOM_CAPSULE_ID,
    ) {
        Ok(context) => context,
        Err(err) => return attach_library_chat_error(err),
    };
    attach_library(&state, &ChatPerson::of(&launch), body, port, registry).await
}

/// Posts one of the person's own Library files to Community, for Home's own
/// Chat app.
#[cfg(unix)]
pub(super) async fn attach_library_for(
    state: &GatewayState,
    person: &ChatPerson,
    uri: &str,
    if_revision: Option<String>,
    request_id: &str,
) -> Response {
    if let Err(err) = validate_room_send_request_id(request_id) {
        return attach_library_response(
            StatusCode::BAD_REQUEST,
            None,
            attach_library_error_body("invalid_request", &err.to_string()),
        );
    }
    let (Some(port), Some(registry)) = (
        state.collaboration_chat_product_port.clone(),
        state.provider_registry.clone(),
    ) else {
        return attach_library_response(
            StatusCode::CONFLICT,
            None,
            attach_library_error_body(
                "unsupported",
                say!("server.files_can_be_posted_only_in_community"),
            ),
        );
    };
    let body = ChatRoomAttachLibraryBody {
        uri: uri.to_string(),
        if_revision,
        request_id: request_id.to_string(),
    };
    attach_library(state, person, body, port, registry).await
}

async fn attach_library(
    state: &GatewayState,
    person: &ChatPerson,
    body: ChatRoomAttachLibraryBody,
    port: crate::collaboration_product::CollaborationChatProductPort,
    registry: Arc<elastos_runtime::provider::ProviderRegistry>,
) -> Response {
    let data_dir = state.data_dir.clone();
    let context = person.context.clone();
    let profile = match gateway_home_system::load_profile_authority_for_context(&data_dir, &context)
    {
        Ok(Some(profile)) => profile,
        Ok(None) => {
            return attach_library_chat_error(anyhow::anyhow!("Chat requires a signed Profile"))
        }
        Err(err) => return attach_library_chat_error(err),
    };
    let token = match start_configured_chat_room_session(&data_dir, person) {
        Ok(session) => session.token,
        Err(err) => return attach_library_chat_error(err),
    };
    let ChatRoomAttachLibraryBody {
        uri,
        if_revision,
        request_id,
    } = body;
    // The request_id is checked against its saved binding before anything
    // happens: another file under the same id, or a publication withdrawn
    // since, is refused; a saved publication is posted as it was published;
    // a new one passes the send rate limit before it is published.
    let library =
        match crate::object_store::LibraryContext::existing(&data_dir, context.principal_id()) {
            Ok(library) => library,
            Err(err) => return attach_library_publish_error(err),
        };
    let publication = match crate::library::chat_attach_publication(
        &data_dir,
        &registry,
        &library,
        &request_id,
        &uri,
        if_revision.as_deref(),
        || port.check_message_allowed(&profile, chat_send_now(&data_dir)),
    )
    .await
    {
        Ok(publication) => publication,
        Err(err)
            if err
                .downcast_ref::<crate::collaboration_rate_limit::CommunitySendRateLimited>()
                .is_some() =>
        {
            return attach_library_chat_error(err)
        }
        Err(err) => return attach_library_publish_error(err),
    };
    let (post, name) = file_post(&publication.name, publication.size_bytes, &publication.cid);
    let size_bytes = publication.size_bytes;
    let principal_id = context.principal_id().to_string();
    let now = chat_send_now(&data_dir);
    let posted = tokio::task::spawn_blocking(move || {
        let operation = crate::collaboration_product::chat_message_request_binding(
            &request_id,
            &principal_id,
            &post,
            &profile,
        )?;
        let prepared = port.prepare_message(operation, &post, &profile, now)?;
        port.project_prepared_message(&data_dir, &prepared, Some(&token))
    })
    .await;
    let failure = match posted {
        Ok(Ok(_)) => {
            return Json(serde_json::json!({
                "status": "ok",
                "data": {
                    "publication": publication.data,
                    "posted": true,
                    "name": name,
                    "size_bytes": size_bytes,
                },
            }))
            .into_response()
        }
        Ok(Err(err)) => err,
        Err(err) => anyhow::anyhow!("group chat task failed: {err}"),
    };
    let (status, retry_after, _) = room_service_error_parts(&failure);
    let mut body = attach_library_error_body(
        "post_failed",
        say!("server.your_file_is_published_but_the_post_did_not"),
    );
    body["data"] = serde_json::json!({
        "publication": publication.data,
        "posted": false,
    });
    attach_library_response(status, retry_after, body)
}

fn attach_library_error_body(code: &str, message: &str) -> serde_json::Value {
    serde_json::json!({ "status": "error", "code": code, "message": message })
}

fn attach_library_response(
    status: StatusCode,
    retry_after: Option<u64>,
    body: serde_json::Value,
) -> Response {
    let mut response = (status, Json(body)).into_response();
    if let Some(secs) = retry_after {
        response
            .headers_mut()
            .insert("retry-after", axum::http::HeaderValue::from(secs));
    }
    response
}

/// A Chat authority or send refusal before anything is published.
fn attach_library_chat_error(err: anyhow::Error) -> Response {
    let (status, retry_after, message) = room_service_error_parts(&err);
    let code = if retry_after.is_some() {
        "rate_limited"
    } else {
        "chat_error"
    };
    attach_library_response(
        status,
        retry_after,
        attach_library_error_body(code, &message),
    )
}

fn attach_library_publish_error(err: anyhow::Error) -> Response {
    let refusal = crate::library::find_library_refusal(&err);
    let code = refusal.map_or("library_error", |refusal| refusal.code);
    let status = match code {
        "too_large" => StatusCode::PAYLOAD_TOO_LARGE,
        "stale_revision" | "changed_since_publish" | "request_id_reused" | "withdrawn" => {
            StatusCode::CONFLICT
        }
        "not_found" => StatusCode::NOT_FOUND,
        "unavailable" => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::BAD_REQUEST,
    };
    let mut body = attach_library_error_body(code, &err.to_string());
    if let Some(reason) = refusal.and_then(|refusal| refusal.reason) {
        body["reason"] = serde_json::Value::String(reason.to_string());
    }
    attach_library_response(status, None, body)
}

pub(super) async fn room_service_attachment_get(
    State(state): State<GatewayState>,
    Path(attachment_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if state.collaboration_chat_product_port.is_some() {
        return configured_attachment_unsupported_response();
    }
    let data_dir = state.data_dir.clone();
    let token = match chat_room_access_token_from_headers(&data_dir, &headers) {
        Ok(token) => token,
        Err(err) => return room_service_error_response(err),
    };
    match tokio::task::spawn_blocking(move || {
        crate::room_service::read_attachment(&data_dir, &token, &attachment_id)
    })
    .await
    {
        Ok(Ok((attachment, bytes))) => {
            let mut headers = HeaderMap::new();
            headers.insert(
                "content-type",
                HeaderValue::from_str(&attachment.mime_type)
                    .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
            );
            // A drawing can hold programs, so it is a file to save and never a
            // page of this Home. The policy below holds for all of them.
            let plain_media = attachment.is_audio
                || attachment.is_video
                || attachment.is_image && !attachment.mime_type.starts_with("image/svg");
            let disposition = if plain_media { "inline" } else { "attachment" };
            let content_disposition = format!(
                "{}; filename=\"{}\"",
                disposition,
                attachment.file_name.replace('"', "")
            );
            headers.insert(
                "content-disposition",
                HeaderValue::from_str(&content_disposition)
                    .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
            );
            headers.insert("cache-control", HeaderValue::from_static("no-store"));
            headers.insert(
                "x-content-type-options",
                HeaderValue::from_static("nosniff"),
            );
            headers.insert(
                "content-security-policy",
                HeaderValue::from_static("sandbox; default-src 'none'; media-src 'self'"),
            );
            (StatusCode::OK, headers, bytes).into_response()
        }
        Ok(Err(err)) => room_service_error_response(err),
        Err(err) => room_service_join_error_response(err),
    }
}

pub(crate) fn request_uses_tls(headers: &HeaderMap) -> bool {
    effective_gateway_origin(headers)
        .map(|origin| origin.secure())
        .unwrap_or(false)
}

pub(crate) fn set_room_session_cookie_header(
    token: &str,
    max_age_secs: u64,
    secure: bool,
) -> anyhow::Result<HeaderValue> {
    let mut value = format!(
        "{ROOM_SESSION_COOKIE}={token}; Max-Age={max_age_secs}; Path=/; HttpOnly; SameSite=Lax"
    );
    if secure {
        value.push_str("; Secure");
    }
    HeaderValue::from_str(&value).map_err(|err| anyhow::anyhow!("invalid Set-Cookie header: {err}"))
}

/// How the cookies of this Home's guests begin. A browser gives them to each Home on
/// the same computer, whatever its port.
fn guest_cookies(headers: &HeaderMap) -> anyhow::Result<String> {
    let home = gateway_home_token::home_session_cookie_name(headers)?;
    Ok(format!(
        "{BROWSER_SESSION_COOKIE}-{}-",
        &home[home.len() - 16..]
    ))
}

/// The cookie of this one guest, for the room alone. None at all when it has no time left.
pub(crate) fn guest_cookie_header(
    headers: &HeaderMap,
    token: &str,
    max_age_secs: u64,
    secure: bool,
) -> anyhow::Result<HeaderValue> {
    let begins = guest_cookies(headers)?;
    let session = crate::room_service::session_public_id(token);
    let token = if max_age_secs == 0 { "" } else { token };
    let mut value = format!(
        "{begins}{session}={token}; Max-Age={max_age_secs}; Path=/api/apps/chat-room; HttpOnly; SameSite=Lax"
    );
    if secure {
        value.push_str("; Secure");
    }
    HeaderValue::from_str(&value).map_err(|err| anyhow::anyhow!("invalid Set-Cookie header: {err}"))
}

/// Takes away the cookies of guests whose session is over. When nobody can say which
/// those are, all stay.
async fn clear_ended_guests(data_dir: &std::path::Path, headers: &HeaderMap) -> Vec<HeaderValue> {
    let Ok(begins) = guest_cookies(headers) else {
        return Vec::new();
    };
    let tokens = cookies(headers).filter(|(name, _)| name.starts_with(&begins));
    let tokens: Vec<_> = tokens.map(|(_, token)| token.to_string()).collect();
    let data_dir = data_dir.to_path_buf();
    let ended = tokio::task::spawn_blocking(move || {
        crate::room_service::ended_sessions(&data_dir, tokens).unwrap_or_default()
    });
    let secure = request_uses_tls(headers);
    let clear = |token: &String| guest_cookie_header(headers, token, 0, secure).ok();
    ended
        .await
        .unwrap_or_default()
        .iter()
        .filter_map(clear)
        .collect()
}

pub(crate) fn set_browser_session_cookie_header(
    token: &str,
    max_age_secs: u64,
    secure: bool,
) -> anyhow::Result<HeaderValue> {
    let mut value = format!(
        "{BROWSER_SESSION_COOKIE}={token}; Max-Age={max_age_secs}; Path=/; HttpOnly; SameSite=Lax"
    );
    if secure {
        value.push_str("; Secure");
    }
    HeaderValue::from_str(&value).map_err(|err| anyhow::anyhow!("invalid Set-Cookie header: {err}"))
}

pub(crate) fn clear_room_session_cookie_header(secure: bool) -> anyhow::Result<HeaderValue> {
    let mut value = format!("{ROOM_SESSION_COOKIE}=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax");
    if secure {
        value.push_str("; Secure");
    }
    HeaderValue::from_str(&value).map_err(|err| anyhow::anyhow!("invalid Set-Cookie header: {err}"))
}

pub(crate) fn clear_browser_session_cookie_header(secure: bool) -> anyhow::Result<HeaderValue> {
    let mut value = format!("{BROWSER_SESSION_COOKIE}=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax");
    if secure {
        value.push_str("; Secure");
    }
    HeaderValue::from_str(&value).map_err(|err| anyhow::anyhow!("invalid Set-Cookie header: {err}"))
}

/// The session of a call. One of a guest's page is for the guest that the page names, or
/// for nobody, whoever else is signed in or let in from this browser. A page that is
/// opened anew names nobody yet: it is the guest who was let in last.
pub(super) fn room_session_token_from_headers(headers: &HeaderMap) -> anyhow::Result<String> {
    if let Some(named) = headers.get(crate::api::browser_sessions::GUEST_SESSION) {
        let named = named.to_str().unwrap_or_default();
        let own = format!("{}{named}", guest_cookies(headers)?);
        return [own.as_str(), BROWSER_SESSION_COOKIE]
            .iter()
            .filter_map(|name| cookie_value_from_headers(headers, name))
            .find(|token| {
                named.is_empty() || crate::room_service::session_public_id(token) == named
            })
            .ok_or_else(|| anyhow::anyhow!("invalid or expired session"));
    }
    if let Ok(token) = bearer_token_from_headers(headers) {
        return Ok(token);
    }
    if let Some(token) = cookie_value_from_headers(headers, ROOM_SESSION_COOKIE) {
        return Ok(token);
    }
    if let Some(token) = cookie_value_from_headers(headers, BROWSER_SESSION_COOKIE) {
        return Ok(token);
    }
    anyhow::bail!(
        "missing room session. Expected Authorization: Bearer <token> or room/browser session cookie"
    )
}

fn optional_configured_room_session_token_from_headers(
    headers: &HeaderMap,
) -> anyhow::Result<Option<String>> {
    if headers.contains_key(AUTHORIZATION) {
        return bearer_token_from_headers(headers)
            .map(Some)
            .map_err(|_| anyhow::anyhow!("invalid or expired session for configured Chat"));
    }
    Ok(cookie_value_from_headers(headers, ROOM_SESSION_COOKIE))
}

fn chat_room_access_token_from_headers(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> anyhow::Result<String> {
    if headers.contains_key("x-elastos-home-token") {
        let launch =
            gateway_home_token::require_home_launch_grant(data_dir, headers, CHAT_ROOM_CAPSULE_ID)?;
        return Ok(start_chat_room_session(data_dir, &ChatPerson::of(&launch))?.token);
    }
    room_session_token_from_headers(headers)
}

/// A connection may bring its cookies in several headers.
fn cookies(headers: &HeaderMap) -> impl Iterator<Item = (&str, &str)> {
    let all = headers.get_all(COOKIE).iter();
    all.filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|entry| entry.split_once('='))
        .map(|(name, value)| (name.trim(), value.trim()))
}

pub(crate) fn cookie_value_from_headers(headers: &HeaderMap, name: &str) -> Option<String> {
    let value = cookies(headers).find(|(key, _)| *key == name)?.1;
    (!value.is_empty()).then(|| value.to_string())
}

fn bearer_token_from_headers(headers: &HeaderMap) -> anyhow::Result<String> {
    headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(|value| value.to_string())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing Authorization header. Expected: Bearer <token>"))
}

fn upload_offset_from_headers(headers: &HeaderMap) -> anyhow::Result<u64> {
    headers
        .get("x-elastos-upload-offset")
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| anyhow::anyhow!("missing x-elastos-upload-offset header"))?
        .parse::<u64>()
        .map_err(|_| anyhow::anyhow!("invalid x-elastos-upload-offset header"))
}

pub(super) fn room_service_error_response(err: anyhow::Error) -> Response {
    match room_service_error_parts(&err) {
        (status, Some(retry_after), text) => {
            (status, [("retry-after", retry_after.to_string())], text).into_response()
        }
        (status, None, text) => (status, text).into_response(),
    }
}

/// The HTTP status, any retry-after seconds, and the plain words for a Chat
/// room failure.
fn room_service_error_parts(err: &anyhow::Error) -> (StatusCode, Option<u64>, String) {
    if let Some(limited) =
        err.downcast_ref::<crate::collaboration_rate_limit::CommunitySendRateLimited>()
    {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Some(limited.retry_after_secs),
            limited.to_string(),
        );
    }
    if let Some(refusal) =
        err.downcast_ref::<crate::collaboration_discovery_runtime::ProfileContactRequestRefusal>()
    {
        use crate::collaboration_discovery_runtime::ProfileContactRequestRefusal;
        let status = match refusal {
            ProfileContactRequestRefusal::InvalidProfileId
            | ProfileContactRequestRefusal::OwnDeviceId
            | ProfileContactRequestRefusal::OtherHomeDeviceId => StatusCode::BAD_REQUEST,
            ProfileContactRequestRefusal::TooManyWaiting
            | ProfileContactRequestRefusal::Blocked
            | ProfileContactRequestRefusal::CommunityLeft
            | ProfileContactRequestRefusal::ClockWentBack
            | ProfileContactRequestRefusal::Undeliverable => StatusCode::CONFLICT,
        };
        return (status, None, refusal.to_string());
    }
    let profile_required = gateway_home_system::profile_required_message(err);
    let text = profile_required
        .map(str::to_string)
        .unwrap_or_else(|| err.to_string());
    let status = if err.is::<elastos_common::NotEnoughFreeSpace>() {
        StatusCode::INSUFFICIENT_STORAGE
    } else if text.contains("not found") {
        StatusCode::NOT_FOUND
    } else if text.contains("invalid or expired session")
        || text.contains("missing room session")
        || text.contains("home launch token")
    {
        StatusCode::UNAUTHORIZED
    } else if profile_required.is_some()
        || text == crate::collaboration_release_network::COMMUNITY_LEFT_DETAIL
    {
        StatusCode::CONFLICT
    } else if text.contains("not an active member")
        || text.contains("admin passkey required")
        || text.contains("not part of this conversation")
        || text.contains("no longer active in this room")
        || text.contains("no longer an active member")
        || text.contains("not permitted in this room")
        || text.contains("cannot pair")
    {
        StatusCode::FORBIDDEN
    } else if text.contains("must not be empty")
        || text == crate::room_service::EMPTY_FILE_REFUSAL
        || text.contains("characters or fewer")
        || text.contains("exceeds")
        || text.contains("request_id")
        || text.contains("request binding")
    {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    (status, None, text)
}

pub(super) fn room_service_join_error_response(err: tokio::task::JoinError) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("group chat task failed: {}", err),
    )
        .into_response()
}

/// R2 rows: the chat-room profile authority reads the root the launch context
/// resolved, so a principal with no stored record is refused instead of served
/// from the principal-id rule.
#[cfg(test)]
mod stored_root_tests {
    use super::*;

    fn stored_context(data_dir: &std::path::Path, principal_id: &str) -> HomeLaunchTokenContext {
        let root =
            crate::auth::ResolvedPrincipalRoot::resolve(data_dir, data_dir, principal_id).unwrap();
        HomeLaunchTokenContext::resolved(root, "session".to_string(), None, "grant".to_string())
    }

    #[test]
    fn an_unstored_room_principal_is_refused_instead_of_served_from_the_id_rule_root() {
        let temp = tempfile::tempdir().unwrap();
        let principal_id = "person:local:room-no-stored-record";
        let context = HomeLaunchTokenContext::for_test(
            principal_id,
            "session",
            None,
            "grant",
            crate::auth::PrincipalKind::Human,
        );
        assert!(
            crate::auth::principal_stored_localhost_root(Some(temp.path()), principal_id).is_err(),
            "the fixture principal has no stored record"
        );
        let id_rule_root = crate::auth::principal_localhost_root(principal_id);
        assert!(
            crate::collaboration_profile_authority::profile_authority_path(
                temp.path(),
                &id_rule_root
            )
            .is_ok(),
            "the id rule names a root this Home accepts"
        );
        let err = trusted_chat_room_profile_authority(temp.path(), &context).unwrap_err();
        assert!(
            format!("{err:#}").contains("invalid profile authority root"),
            "the fixture root has no stored record: {err:#}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_stored_room_principal_keeps_todays_profile_decision() {
        let temp = tempfile::tempdir().unwrap();
        let principal_id = "person:local:room-stored-record";
        let record = crate::auth::store_test_human_principal(temp.path(), principal_id);
        let context = stored_context(temp.path(), &record.principal_id);
        assert_eq!(
            trusted_chat_room_profile_authority(temp.path(), &context)
                .unwrap_err()
                .to_string(),
            "signed Profile is unavailable"
        );
    }
}

#[cfg(test)]
mod removed_presence_name_tests {
    use super::*;

    #[test]
    fn a_removed_contact_keeps_the_name_recorded_at_removal() {
        let mut present = std::collections::HashMap::new();
        present.insert(
            "did:key:zbob".to_string(),
            PresentMember {
                display_name: "Bob Renamed".to_string(),
                last_seen_at: 10,
            },
        );
        present.insert(
            "did:key:zalice".to_string(),
            PresentMember {
                display_name: "Alice".to_string(),
                last_seen_at: 11,
            },
        );
        drop_removed_presence(&mut present, &["did:key:zbob".to_string()].into());
        assert!(!present.contains_key("did:key:zbob"));
        assert_eq!(present["did:key:zalice"].display_name, "Alice");
        assert_eq!(present["did:key:zalice"].last_seen_at, 11);
        let source = include_str!("gateway_room.rs");
        let start = source
            .find("pub(super) fn participant_card_directory(")
            .expect("participant_card_directory");
        let end = source
            .find("fn drop_removed_presence(")
            .expect("drop_removed_presence");
        assert!(
            source[start..end].contains("drop_removed_presence("),
            "Community cards drop a removed contact from the present list"
        );
    }
}
