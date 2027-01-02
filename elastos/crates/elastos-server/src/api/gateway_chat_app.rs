//! What Home's own Chat app may ask, and Home's answers.
//!
//! The app runs apart, without messages, contacts and keys. Its calls come
//! through the private door between Home's two processes, which knows who
//! opened the app. The answers come from the same functions that the
//! `/api/apps/chat-room` routes use, so there is one way to send a message.
//!
//! Lists come in blocks. [`ChatCall::News`] says how many rows a list has and
//! gives each block a mark that changes with it. The app reads a block with
//! [`ChatCall::Rows`] when it needs it and its mark is another one.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use axum::response::Response;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

use super::gateway_room as room;
use super::gateway_room_friends as room_friends;
use super::people_service::{plain, technical};
use super::{GatewayState, HomeLaunchTokenContext};
use crate::collaboration_direct_messages::notes::QuietHours;

#[path = "gateway_chat_app_friends.rs"]
mod friends;
#[path = "gateway_chat_app_language.rs"]
mod language;
#[path = "gateway_chat_app_unsent.rs"]
mod unsent;

pub(super) use language::browser_speaks;

/// The name of the app in Home's release. No other app can be installed with it.
pub(crate) const NAME: &str = "chat-room";
/// The conversation that every member of Community shares. On a Home without
/// Community it is the room of that Home. All others are `direct:…`.
const SHARED: &str = "community";
const CHATS: &str = "chats";
const PEOPLE: &str = "people";
/// Rows of one block. A message has up to 8 KiB of text, which can take twice
/// that in an answer, and one answer has to fit through the door.
const MESSAGES_IN_BLOCK: usize = 8;
const NAMES_IN_BLOCK: usize = 100;
/// What one answer brings of the blocks after the first.
const BLOCKS_BYTES: usize = 96 * 1024;
/// Each window shows one conversation.
const MAX_OPEN: usize = 8;
/// How long Home waits for something new before it says that nothing is.
const WAIT: Duration = Duration::from_secs(25);
const LOOK_AGAIN: Duration = Duration::from_secs(1);
/// Nobody has the app in front of them. It still shows how many are unread.
const LOOK_AGAIN_UNSEEN: Duration = Duration::from_secs(5);
/// Community shows a person as there for 45 seconds.
const HEARTBEAT: Duration = Duration::from_secs(15);
/// One part of a file, in or out.
const PART: usize = crate::room_service::ATTACHMENT_UPLOAD_CHUNK_BYTES / 2;
const ANSWER_MAX: usize = 16 * 1024 * 1024;
/// Home tries a message that waits again every 15 seconds. After a minute the
/// first tries have failed, and the person hears why it still waits.
const NOTE_AFTER_SECS: u64 = 60;
/// Files that were put into Library for a post, until the post is made.
const MAX_KEPT: usize = 64;

/// A conversation that a window of the app shows.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Shown {
    pub id: String,
    /// Somebody has it in front of them, so what is new there is read.
    pub looks: bool,
    /// They opened it just now. The app says so once.
    #[serde(default)]
    pub opened: bool,
}

/// Which file a post is about.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Chosen {
    /// The person chose it in Library. The app gives the grant it got, and the
    /// host of the app puts the name of the object in its place.
    Object(String),
    /// The app brought it with `file_part`.
    Upload(String),
}

/// The closed list. What a call may do is decided by who the app runs for, and
/// a field that is not listed here refuses the call.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ChatCall {
    /// Whether this is Home's own Chat app. Home asks it for the app's right.
    Opened {},
    /// The picture of now. With `seen`, the name of a picture that the app has,
    /// Home answers when there is another one, or after [`WAIT`].
    News {
        #[serde(default)]
        seen: Option<String>,
        open: Vec<Shown>,
        /// Only conversations with this in their name.
        #[serde(default)]
        find: String,
    },
    /// Blocks of `chats`, of `people`, or of a conversation: the one named,
    /// and up to `more` after it, as many as fit into one answer.
    Rows {
        list: String,
        block: u32,
        #[serde(default)]
        more: u32,
        /// For `chats` a part of the name, for `people` whom Home names so.
        #[serde(default)]
        find: String,
    },
    Send {
        conversation: String,
        text: String,
        request: String,
        /// The message with this name is there already and has not arrived.
        #[serde(default)]
        again: bool,
        /// The message of a friend's chat that this one answers.
        #[serde(default)]
        answers: Option<String>,
        /// Files that [`ChatCall::FriendFile`] kept for this chat.
        #[serde(default)]
        files: Vec<String>,
    },
    /// What the person wrote and did not send. Home gives it back when Chat is
    /// opened again in the same sign-in.
    Unsent {},
    /// The text that stands in this conversation now; an empty one is none.
    KeepText {
        conversation: String,
        text: String,
        /// Home may have got it under this name.
        #[serde(default)]
        request: Option<String>,
        /// Or only a part of it, and the person wrote on.
        #[serde(default)]
        tried: Option<unsent::Tried>,
        /// A press of Send left words there, and Chat says so again.
        #[serde(default)]
        left: bool,
        /// A photo, a file or an answer went out under that name, too.
        #[serde(default)]
        beside: bool,
    },
    /// Messages with these words, in all conversations or in one.
    Find {
        text: String,
        #[serde(default)]
        conversation: Option<String>,
    },
    /// Which row of its conversation a message is.
    Place {
        conversation: String,
        message: String,
    },
    /// This message of a friend and all after it count as unread.
    MarkUnread {
        conversation: String,
        message: String,
    },
    /// Deletes a message from this Home. The friend keeps theirs.
    DeleteMessage {
        conversation: String,
        message: String,
    },
    /// When a friend's message makes no notice. Without hours, never.
    QuietHours {
        #[serde(default)]
        from: Option<u16>,
        #[serde(default)]
        to: Option<u16>,
    },
    /// Asks somebody from Community to be a contact.
    AddContact {
        person: String,
    },
    /// The public ID of somebody from Community, to copy it.
    PersonId {
        person: String,
    },
    /// The person wants to be shown in Community. The question is in Inbox.
    ShowMe {},
    FileStart {
        name: String,
        media_type: String,
        size: u64,
        /// It goes into the chat with this friend, and not into the room.
        #[serde(default)]
        conversation: Option<String>,
    },
    FilePart {
        upload: String,
        from: u64,
        data: String,
    },
    /// The whole file is there: put it into the room of this Home.
    FileSend {
        upload: String,
    },
    /// Keeps a file for a chat with a friend, until a message takes it along.
    FriendFile {
        conversation: String,
        file: Chosen,
        #[serde(default)]
        revision: Option<String>,
    },
    /// Whether the chosen file is one that Community can get.
    FileLook {
        file: Chosen,
    },
    /// Shares the file from the person's Library and posts its link.
    FilePost {
        file: Chosen,
        #[serde(default)]
        revision: Option<String>,
        request: String,
    },
    /// A part of a file that somebody put into the room of this Home, or that
    /// came with this message of a friend's chat.
    FileRead {
        file: String,
        from: u64,
        #[serde(default)]
        conversation: Option<String>,
        #[serde(default)]
        message: Option<String>,
    },
    /// Puts such a file into the person's Library, to open it there.
    FileKeep {
        file: String,
        #[serde(default)]
        conversation: Option<String>,
        #[serde(default)]
        message: Option<String>,
    },
    /// What Home knows about a file whose link is in a message. Without the
    /// message, as for a person's own post, only whether the file is here.
    SharedLook {
        #[serde(default)]
        conversation: Option<String>,
        #[serde(default)]
        message: Option<String>,
        link: String,
    },
    /// Gets that file from the Home of whoever wrote the message.
    SharedGet {
        look: String,
    },
    /// Who may come into the room of this Home, and who is there.
    Access {},
    /// Whether people without a Home may ask to join with the link.
    WebDoor {
        open: bool,
    },
    AccessChange {
        guests: bool,
        members: bool,
        hosts: bool,
    },
    AccessLink {},
    RefuseGuest {
        request: String,
    },
    RemoveGuest {
        session: String,
    },
    CancelInvite {
        invite: String,
    },
}

impl ChatCall {
    /// An app's operation with its parameters. The question about the app
    /// itself is Home's and no operation.
    pub(crate) fn read(operation: &str, params: Value) -> Option<Self> {
        let call = serde_json::from_value(json!({ operation: params })).ok()?;
        (!matches!(call, Self::Opened {})).then_some(call)
    }

    pub(in crate::api) fn changes(&self) -> bool {
        !matches!(
            self,
            Self::Opened {}
                | Self::News { .. }
                | Self::Rows { .. }
                | Self::PersonId { .. }
                | Self::FileLook { .. }
                | Self::FilePart { .. }
                | Self::FileRead { .. }
                | Self::SharedLook { .. }
                | Self::Access {}
                | Self::Unsent {}
                | Self::KeepText { .. }
                | Self::Find { .. }
                | Self::Place { .. }
        )
    }

    /// A part of a file, or of a text while it is written. There are many of
    /// them, so they count apart.
    pub(in crate::api) fn is_part(&self) -> bool {
        matches!(
            self,
            Self::FilePart { .. } | Self::FileRead { .. } | Self::KeepText { .. }
        )
    }

    /// Whether Home may need as long as it takes to share a large file.
    pub(in crate::api) fn takes_long(&self) -> bool {
        matches!(
            self,
            Self::FilePost { .. }
                | Self::SharedGet { .. }
                | Self::FriendFile { .. }
                | Self::FileKeep { .. }
        )
    }

    /// What the app says when Home had this call and gave no answer in time.
    pub(in crate::api) fn no_answer(&self) -> &'static str {
        match self.changes() {
            true => say!("server.home_needs_longer_than_usual_look_here_again"),
            false => say!("server.home_did_not_answer_try_again"),
        }
    }
}

fn refused(code: &str, message: impl Into<String>) -> Value {
    json!({ "status": "error", "code": code, "message": message.into() })
}

fn done(data: Value) -> Value {
    json!({ "status": "ok", "data": data })
}

/// A page's response as the app hears it.
struct Told {
    status: StatusCode,
    body: Value,
    words: String,
}

impl Told {
    async fn of(response: Response) -> Self {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), ANSWER_MAX).await;
        let bytes = bytes.unwrap_or_default();
        let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        let said = |field: &str| body[field].as_str().unwrap_or_default().trim().to_string();
        let words = [
            said("error"),
            said("message"),
            String::from_utf8_lossy(&bytes).trim().to_string(),
        ];
        let words = words.into_iter().find(|words| !words.is_empty());
        Self {
            status,
            body,
            words: words.unwrap_or_default(),
        }
    }

    /// A refusal that is meant for the person says so by its status. Others
    /// describe Home's own parts and stay in its log.
    fn refusal(&self, instead: &str) -> Value {
        let code = self.body["code"].as_str();
        let code = code.filter(|code| ["retry_expired", "retry_unavailable"].contains(code));
        let code = code.unwrap_or(match self.status.as_u16() {
            401 => "denied",
            403 => "gone",
            404 => "not_found",
            429 => "busy",
            400 | 409 => "refused",
            _ => "unavailable",
        });
        let speaks = matches!(self.status.as_u16(), 400 | 409 | 429)
            && !self.words.is_empty()
            && !self.words.starts_with('{')
            && !technical(&self.words);
        if !speaks {
            tracing::warn!(status = %self.status, "Chat could not do what was asked");
        }
        match speaks {
            true => refused(code, plain(&self.words)),
            false => refused(code, instead),
        }
    }

    /// The answer when all went well, or the refusal.
    fn or_refusal(self, instead: &str, answer: impl FnOnce(Value) -> Value) -> Value {
        match self.status.is_success() {
            true => done(answer(self.body)),
            false => self.refusal(instead),
        }
    }
}

const AGAIN: &str = say!("server.could_not_complete_that_try_again");
const NOT_SENT: &str = say!("server.the_message_could_not_be_sent_try_again");
const NOT_LOADED: &str = say!("server.chat_could_not_load_try_again");
const NO_CONTACTS: &str = say!("server.your_conversations_with_contacts_could_not");
const NO_FILE: &str = say!("server.this_file_is_no_longer_there");
const CHOOSE_AGAIN: &str = say!("server.choose_the_file_again");
const NOT_KEPT: &str = say!("server.home_could_not_save_this_file_try_again");

/// `over` says that the app no longer waits.
pub(in crate::api) async fn answer(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    session_ends: u64,
    call: &ChatCall,
    since: Instant,
    over: impl Fn() -> bool,
) -> Value {
    let mut answer = in_english(state, context, session_ends, call, since, over).await;
    language::say_again(state, context, &mut answer);
    answer
}

async fn in_english(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    session_ends: u64,
    call: &ChatCall,
    since: Instant,
    over: impl Fn() -> bool,
) -> Value {
    if matches!(call, ChatCall::Opened {}) {
        return done(Value::Null);
    }
    // Reading marks what is read, so the page is closed to a visitor too.
    if !state.keeps_reads(context) {
        return refused(
            "visitor",
            say!("server.visitors_cannot_use_chat_on_this_home"),
        );
    }
    let person = &room::ChatPerson::who_opened(context, session_ends);
    let told = |response| Told::of(response);
    match call {
        ChatCall::Opened {} => done(Value::Null),
        ChatCall::News { seen, open, find } => {
            if open.len() > MAX_OPEN {
                return refused(
                    "invalid",
                    say!("server.chat_shows_at_most_8_conversations_at_once"),
                );
            }
            news(state, person, seen.as_deref(), open, find, since, over).await
        }
        ChatCall::Rows {
            list,
            block,
            more,
            find,
        } => rows(state, person, list, (*block, *more), find).await,
        ChatCall::Send {
            conversation,
            text,
            request,
            again,
            answers,
            files,
        } => {
            let body = room_friends::SendBody {
                request_id: request.clone(),
                text: text.trim().to_string(),
                reply_to: answers.clone(),
                files: files.clone(),
            };
            let sent = send(state, person, conversation, body, *again).await;
            if sent["status"] == "ok" {
                unsent::sent(state, person, conversation, request);
            }
            sent
        }
        ChatCall::Unsent {} => done(unsent::kept(state, person)),
        ChatCall::KeepText {
            conversation,
            text,
            request,
            tried,
            left,
            beside,
        } => {
            let text = unsent::Text {
                text: text.clone(),
                request: request.clone(),
                tried: tried.clone(),
                left: *left,
                beside: *beside,
            };
            unsent::keep(state, person, conversation, text)
        }
        ChatCall::Find { text, conversation } => {
            find_messages(state, person, text, conversation.as_deref()).await
        }
        ChatCall::Place {
            conversation,
            message,
        } => place(state, person, conversation, message).await,
        ChatCall::MarkUnread {
            conversation,
            message,
        } => {
            let change = friends::Change::UnreadFrom;
            friends::change(state, person, conversation, message, change).await
        }
        ChatCall::DeleteMessage {
            conversation,
            message,
        } => {
            let change = friends::Change::Delete;
            friends::change(state, person, conversation, message, change).await
        }
        ChatCall::QuietHours { from, to } => {
            let hours = from.zip(*to).map(|(from, to)| QuietHours { from, to });
            friends::quiet_hours(state, person, hours).await
        }
        ChatCall::AddContact { person: who } => {
            let asked = room::chat_contact_request_for(state, context.clone(), who).await;
            let instead = say!("server.could_not_send_the_request_try_again");
            told(asked).await.or_refusal(instead, |answer| {
                let words = plain(answer["message"].as_str().unwrap_or_default());
                json!({ "status": answer["status"], "message": words })
            })
        }
        ChatCall::PersonId { person: who } => {
            let id = super::gateway_people_contacts::chat_contact_profile_id_for(state, who).await;
            let answer = |answer: Value| json!({ "id": answer["profile_id"] });
            told(id).await.or_refusal(AGAIN, answer)
        }
        ChatCall::ShowMe {} => {
            let asked = super::gateway_collaboration_presence::request_community_presence(
                state, context, true,
            )
            .await;
            match asked {
                Ok(()) => done(json!({})),
                Err(error) => {
                    tracing::warn!("Community presence could not be asked for: {error:#}");
                    refused("unavailable", AGAIN)
                }
            }
        }
        ChatCall::FileStart {
            name,
            size,
            conversation: Some(conversation),
            ..
        } => friends::begin(state, person, conversation, name, *size).await,
        ChatCall::FileStart {
            name,
            media_type,
            size,
            conversation: None,
        } => {
            let (name, media_type, size) = (name.clone(), media_type.clone(), *size);
            let community = state.collaboration_chat_product_port.is_some();
            in_room(state, person, move |dir, token| {
                let started = crate::room_service::start_upload_with_policy(
                    dir,
                    token,
                    &name,
                    &media_type,
                    size,
                    community,
                )?;
                Ok(json!({ "upload": started.upload_id, "part": PART }))
            })
            .await
        }
        ChatCall::FilePart { upload, from, data } => {
            let engine = base64::engine::general_purpose::STANDARD;
            let Ok(bytes) = engine.decode(data) else {
                return refused("invalid", CHOOSE_AGAIN);
            };
            if friends::is_for_a_friend(upload) {
                return friends::part(state, person, upload, *from, bytes).await;
            }
            if bytes.len() > PART {
                return refused("invalid", CHOOSE_AGAIN);
            }
            let (upload, from) = (upload.clone(), *from);
            let community = state.collaboration_chat_product_port.is_some();
            in_room(state, person, move |dir, token| {
                let taken = crate::room_service::append_upload_chunk_with_policy(
                    dir, token, &upload, from, &bytes, community,
                )?;
                Ok(json!({ "from": taken.received_bytes }))
            })
            .await
        }
        ChatCall::FileSend { upload } => {
            if state.collaboration_chat_product_port.is_some() {
                return refused("refused", say!("server.files_go_to_community_from_library"));
            }
            let upload = upload.clone();
            in_room(state, person, move |dir, token| {
                crate::room_service::finish_attachment_upload(dir, token, &upload)
                    .map(|_| json!({}))
            })
            .await
        }
        ChatCall::FriendFile {
            conversation,
            file,
            revision,
        } => friends::keep(state, person, conversation, file, revision.clone()).await,
        ChatCall::FileLook { file } => file_look(state, person, file).await,
        ChatCall::FilePost {
            file,
            revision,
            request,
        } => file_post(state, person, file, revision.clone(), request).await,
        ChatCall::FileRead {
            file,
            from,
            conversation: Some(conversation),
            message: Some(message),
        } => {
            let named = friends::Named {
                conversation,
                message,
                file,
            };
            friends::read(state, person, &named, *from).await
        }
        ChatCall::FileKeep {
            file,
            conversation,
            message,
        } => {
            let named = conversation.as_deref().zip(message.as_deref());
            file_keep(state, person, file, named).await
        }
        ChatCall::FileRead { file, from, .. } => {
            let (file, from) = (file.clone(), *from);
            in_room(state, person, move |dir, token| {
                let (size, part) =
                    crate::room_service::read_attachment_part(dir, token, &file, from, PART)?;
                let data = base64::engine::general_purpose::STANDARD.encode(part);
                Ok(json!({ "size": size, "data": data }))
            })
            .await
        }
        ChatCall::SharedLook {
            conversation,
            message,
            link,
        } => {
            let cited = conversation.clone().zip(message.clone());
            let looked = super::gateway_home_shared_content::shared_content_look_for(
                state, context, cited, link,
            );
            let instead = say!("server.home_could_not_check_this_file_try_again");
            told(looked.await).await.or_refusal(instead, |found| {
                json!({
                    "state": found["state"], "look": found["check_id"], "size": found["size_bytes"],
                    "sender": found["sender_display_name"], "cid": found["cid"],
                })
            })
        }
        ChatCall::SharedGet { look } => {
            let got =
                super::gateway_home_shared_content::shared_content_get_for(state, context, look);
            let instead = say!("server.home_could_not_get_this_file_try_again");
            let answer = |got: Value| json!({ "state": got["state"] });
            told(got.await).await.or_refusal(instead, answer)
        }
        ChatCall::Access {} => access(state, context).await,
        ChatCall::WebDoor { open } => {
            let changed = room::chat_web_door_for(state, context.clone(), *open).await;
            let instead = say!("server.only_an_admin_of_this_home_can_change_this");
            told(changed).await.or_refusal(instead, |door| door)
        }
        ChatCall::AccessChange {
            guests,
            members,
            hosts,
        } => {
            let body = room::ChatRoomAccessPolicyBody {
                allow_guest_invites: *guests,
                allow_member_invites: *members,
                allow_members_to_host_guests: *hosts,
            };
            let changed = room::chat_access_policy_for(state, context.clone(), body).await;
            told(changed).await.or_refusal(AGAIN, |_| json!({}))
        }
        ChatCall::AccessLink {} => {
            let link = room::chat_join_link_for(state, context.clone()).await;
            told(link).await.or_refusal(
                AGAIN,
                |link| json!({ "link": link["invite_url"], "ends": link["expires_at"] }),
            )
        }
        ChatCall::RefuseGuest { request } => {
            let refused = room::chat_request_deny_for(state, context.clone(), request.clone());
            told(refused.await).await.or_refusal(AGAIN, |_| json!({}))
        }
        ChatCall::RemoveGuest { session } => {
            let gone = room::chat_guest_kick_for(state, context.clone(), session.clone());
            told(gone.await).await.or_refusal(AGAIN, |_| json!({}))
        }
        ChatCall::CancelInvite { invite } => {
            let body = room::ChatRoomInviteRevokeBody {
                invite_id: invite.clone(),
            };
            let gone = room::chat_invite_revoke_for(state, context.clone(), body).await;
            told(gone).await.or_refusal(AGAIN, |_| json!({}))
        }
    }
}

/// Chat was closed: the person's session in the shared conversation ends. They
/// come back to the same messages.
#[cfg(unix)]
pub(in crate::api) async fn closed(state: &GatewayState, context: &HomeLaunchTokenContext) {
    unsent::forget_what_is_over();
    let ends = super::home_session_expiry(&state.data_dir, context).unwrap_or_default();
    let person = room::ChatPerson::who_opened(context, ends);
    let state = state.clone();
    let left = tokio::task::spawn_blocking(move || room::chat_leave_for(&state, &person));
    if let Ok(Err(error)) = left.await {
        tracing::debug!("Chat had no session to end: {error:#}");
    }
}

/// Does something with the room session of this person, away from the calls of
/// others: it reads and writes files.
async fn in_room(
    state: &GatewayState,
    person: &room::ChatPerson,
    act: impl FnOnce(&std::path::Path, &str) -> anyhow::Result<Value> + Send + 'static,
) -> Value {
    let (state, person) = (state.clone(), person.clone());
    let acted = tokio::task::spawn_blocking(move || {
        let token = room::room_token_for(&state, &person)?;
        act(&state.data_dir, &token)
    });
    match acted.await {
        Ok(Ok(data)) => done(data),
        Ok(Err(error)) => {
            let told = Told::of(room::room_service_error_response(error)).await;
            told.refusal(if told.status == StatusCode::NOT_FOUND {
                NO_FILE
            } else {
                AGAIN
            })
        }
        Err(_) => refused("unavailable", AGAIN),
    }
}

// -- what the app shows ------------------------------------------------------

/// Everything that one look at Home finds.
struct Found {
    chats: Vec<Value>,
    people: Vec<Value>,
    messages: BTreeMap<String, Vec<Value>>,
    /// The facts that belong to no list.
    facts: Value,
}

fn mark(rows: &[Value]) -> String {
    let mut hash = Sha256::new();
    for row in rows {
        hash.update(row.to_string().as_bytes());
        hash.update([0]);
    }
    hex::encode(&hash.finalize()[..8])
}

fn block_of(list: &str) -> usize {
    match list {
        CHATS | PEOPLE => NAMES_IN_BLOCK,
        _ => MESSAGES_IN_BLOCK,
    }
}

fn marks(list: &str, rows: &[Value]) -> Value {
    let size = block_of(list);
    let blocks: Vec<String> = rows.chunks(size).map(mark).collect();
    json!({ "total": rows.len(), "in_block": size, "blocks": blocks })
}

async fn news(
    state: &GatewayState,
    person: &room::ChatPerson,
    seen: Option<&str>,
    open: &[Shown],
    find: &str,
    since: Instant,
    over: impl Fn() -> bool,
) -> Value {
    let looks = open.iter().any(|shown| shown.looks);
    let pause = match looks {
        true => LOOK_AGAIN,
        false => LOOK_AGAIN_UNSEEN,
    };
    let community = open.iter().find(|shown| shown.id == SHARED);
    if community.is_some_and(|shown| shown.looks)
        && super::gateway_collaboration_presence::community_presence_state(state, &person.context)
            .is_none()
    {
        // Home asks once, when Community is opened. A refusal or an open
        // question is kept.
        let _ = super::gateway_collaboration_presence::request_community_presence(
            state,
            &person.context,
            false,
        )
        .await;
    }
    loop {
        if over() {
            return refused("stopped", say!("server.chat_is_closing"));
        }
        if community.is_some_and(|shown| shown.looks) && heartbeat_is_due(state, person) {
            super::gateway_collaboration_presence::community_is_open(state, &person.context).await;
        }
        let picture = match look(state, person, open, find).await {
            Ok(found) => picture(&found),
            Err(refusal) => return refusal,
        };
        if seen != picture["seen"].as_str() {
            return done(picture);
        }
        // They opened it once, and the app says so until it has an answer. What
        // they mark as unread from now on stays so, wherever they do it.
        let heard = open.iter().any(|shown| shown.opened);
        if heard || since.elapsed() + pause > WAIT {
            return done(json!({ "seen": seen }));
        }
        tokio::time::sleep(pause).await;
    }
}

/// What the app shows, under a name that changes with it.
fn picture(found: &Found) -> Value {
    let mut picture = found.facts.clone();
    picture["chats"] = marks(CHATS, &found.chats);
    picture["people"] = marks(PEOPLE, &found.people);
    let messages = found
        .messages
        .iter()
        .map(|(id, rows)| (id.clone(), marks(id, rows)));
    picture["messages"] = Value::Object(messages.collect());
    let seen = Sha256::digest(picture.to_string().as_bytes());
    picture["seen"] = Value::String(hex::encode(seen));
    picture
}

/// `true` at most every [`HEARTBEAT`] for one person's session.
fn heartbeat_is_due(state: &GatewayState, person: &room::ChatPerson) -> bool {
    static LAST: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());
    let who = format!(
        "{} {}",
        state.data_dir.display(),
        person.context.session_id()
    );
    let mut last = lock(&LAST);
    last.retain(|_, beat| beat.elapsed() < HEARTBEAT);
    match last.contains_key(&who) {
        true => false,
        false => {
            last.insert(who, Instant::now());
            true
        }
    }
}

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|error| error.into_inner())
}

/// The start of every name in memory that belongs to this Home.
fn of_home(data_dir: &std::path::Path) -> String {
    let home = crate::auth_state_files::home_key(data_dir);
    format!("{}\n", home.display())
}

/// This person in this sign-in, on this Home.
fn whose(state: &GatewayState, person: &room::ChatPerson) -> String {
    let session = person.context.session_id();
    format!("{}{session}", of_home(&state.data_dir))
}

type Lines = (room::MessagesOnDisk, BTreeMap<String, Value>);

/// The newest line of each conversation, for each person.
fn newest() -> MutexGuard<'static, BTreeMap<String, Lines>> {
    static KNOWN: Mutex<BTreeMap<String, Lines>> = Mutex::new(BTreeMap::new());
    lock(&KNOWN)
}

/// Home is locked: what Chat has of its people in memory goes. That is text
/// that was not sent, the newest lines, files that are open or on their way,
/// and the Library names of files kept for a post. Only a sign-in would end
/// them otherwise, and that outlives a lock.
pub(crate) fn forget_home(data_dir: &std::path::Path) {
    let home = of_home(data_dir);
    unsent::forget_home(&home);
    newest().retain(|who, _| !who.starts_with(&home));
    friends::forget_home(&home);
    kept().retain(|(who, _)| !who.starts_with(&home));
}

/// How much of a Home is in memory: texts, newest lines, open files, files
/// on their way, and Library names kept for a post.
#[cfg(test)]
pub(crate) fn remembers(data_dir: &std::path::Path) -> [usize; 5] {
    let home = of_home(data_dir);
    let lines = newest();
    let lines = lines.keys().filter(|who| who.starts_with(&home));
    let [open, coming] = friends::remembers(&home);
    let kept = kept();
    let kept = kept.iter().filter(|(who, _)| who.starts_with(&home));
    [
        unsent::remembers(&home),
        lines.count(),
        open,
        coming,
        kept.count(),
    ]
}

/// For a call that was under way when Home was locked, after it has put
/// something into memory: `true` when all of it is gone again.
fn was_locked(state: &GatewayState) -> bool {
    let locked = crate::home_key_custody::apps_locked(&state.data_dir);
    if locked {
        forget_home(&state.data_dir);
    }
    locked
}

async fn look(
    state: &GatewayState,
    person: &room::ChatPerson,
    open: &[Shown],
    find: &str,
) -> Result<Found, Value> {
    let configured = state.collaboration_chat_product_port.is_some();
    let mut direct = direct_chats(state, person).await;
    let mut messages = BTreeMap::new();
    // Whose conversations are open, also when the list shows others.
    let mut opened = json!({});
    let mut gone = Vec::new();
    let mut unreadable = Vec::new();
    let mut people = Vec::new();
    let mut facts = json!({
        "community": configured,
        "me": me(state, person),
        "find": find.trim(),
        // Unknown is not "none": the app keeps the number that it has.
        "unread": (!direct.failed).then_some(direct.unread),
        "chats_failed": direct.failed,
        "quiet": direct.quiet,
        "language": language::of(state, &person.context),
        // There is no way from this Home to other people.
        "alone": state.collaboration_discovery_service.is_none(),
    });
    let transport = room::room_transport_view(state);
    facts["state"] = json!(room_state(&transport));
    facts["detail"] = json!(plain_status(&transport));
    let history = transport.history.as_ref();
    let history = history.filter(|history| history.status == "unavailable");
    facts["notice"] = json!(history.map(|history| history.detail.trim()));
    for shown in open {
        if messages.contains_key(&shown.id) {
            continue;
        }
        if shown.id != SHARED {
            let known = direct.chats.iter().find(|chat| chat["id"] == shown.id);
            match friends::talk(state, person, shown, known).await {
                Ok(talk) => {
                    messages.insert(shown.id.clone(), talk.rows);
                    let mut known = known.cloned().unwrap_or_default();
                    if known.is_object() {
                        known["first_unread"] = json!(talk.first_unread);
                    }
                    opened[&shown.id] = known;
                }
                Err(response) if response.status() == StatusCode::UNAUTHORIZED => {
                    return Err(Told::of(response).await.refusal(NOT_LOADED));
                }
                Err(response) if matches!(response.status().as_u16(), 400 | 403 | 404) => {
                    gone.push(shown.id.clone())
                }
                // One that cannot be read now takes nothing from the others.
                Err(response) => {
                    tracing::warn!(status = %response.status(), "Chat could not read a conversation");
                    unreadable.push(shown.id.clone());
                }
            }
            continue;
        }
        // Until the person has answered Home's question, it stands in this room.
        let asked =
            super::gateway_collaboration_presence::community_presence_state(state, &person.context);
        let reads = shown.looks && asked != Some("requested");
        let told = Told::of(room::room_poll_for(state, person, reads).await).await;
        if !told.status.is_success() {
            // A Home where this person has no Profile yet, or a room that is
            // closed to them: the other conversations are still there.
            let refusal = told.refusal(NOT_LOADED);
            if refusal["code"] == "denied" {
                return Err(refusal);
            }
            facts["closed"] = refusal["message"].clone();
            messages.insert(SHARED.to_string(), Vec::new());
            continue;
        }
        people = person_rows(&told.body, configured);
        facts["presence"] = told.body["community_presence"].clone();
        messages.insert(SHARED.to_string(), shared_rows(&told.body, configured));
    }
    if transport.community_joined == Some(false) {
        people.clear();
    }
    facts["gone"] = json!(gone);
    facts["unreadable"] = json!(unreadable);
    facts["open"] = opened;
    if !configured {
        let told = Told::of(room::chat_summary_for(state.clone(), person.context.clone()).await);
        let summary = told.await.body;
        facts["access"] = json!({
            "waiting": summary["pending_requests"].as_array().map_or(0, Vec::len),
            "mark": mark(&[access_facts(state, &person.context, &summary)]),
        });
    }
    let shared = json!({
        "id": SHARED, "name": if configured { "Community" } else { "Chat" },
        "shared": true, "unread": direct.community_unread,
    });
    let wanted = find.trim().to_lowercase();
    let named = |row: &Value| {
        let name = row["name"].as_str().unwrap_or_default();
        name.to_lowercase().contains(&wanted)
    };
    // People first. The room of everybody stands below them.
    let all = std::mem::take(&mut direct.chats)
        .into_iter()
        .chain([shared]);
    let chats: Vec<Value> = all.filter(named).collect();
    Ok(Found {
        chats,
        people,
        messages,
        facts,
    })
}

fn me(state: &GatewayState, person: &room::ChatPerson) -> Option<String> {
    let profile = room::trusted_chat_room_profile_authority(&state.data_dir, &person.context);
    Some(profile.ok()?.document().display_name.clone())
}

fn room_state(transport: &crate::room_service::RoomTransportView) -> &'static str {
    let joining = transport.community_state.as_deref();
    match (
        transport.configured,
        transport.community_joined,
        transport.available,
    ) {
        (false, ..) => "here",
        (_, Some(false), _) => "left",
        (_, Some(true), true) => "live",
        (_, Some(true), false) => match joining {
            Some("starting") => "starting",
            Some("waiting_for_peers") => "waiting",
            _ => "reconnecting",
        },
        _ => "not_joined",
    }
}

/// What Home says about the way to Community, when a person can read it.
fn plain_status(transport: &crate::room_service::RoomTransportView) -> Option<String> {
    let status = transport.status.as_deref()?.trim();
    // A number that counts down would be news every second, and be read out.
    let counts = status.bytes().any(|byte| byte.is_ascii_digit());
    let shown = !status.is_empty() && !technical(status) && !counts;
    shown.then(|| plain(status))
}

#[cfg(test)]
#[test]
fn method_examples_room_view() {
    let transport = crate::room_service::RoomTransportView {
        configured: true,
        community_joined: Some(true),
        available: true,
        ..Default::default()
    };
    let reply = picture(&Found {
        chats: vec![],
        people: vec![],
        messages: BTreeMap::new(),
        facts: json!({"state": room_state(&transport), "detail": plain_status(&transport)}),
    });
    assert_eq!(reply.get("detail"), Some(&Value::Null));
    crate::api::method_examples::check_output("chat-room/app/room.view", &[reply]);
}

struct Direct {
    chats: Vec<Value>,
    /// How many conversations have something new, for the number at the icon.
    unread: usize,
    community_unread: bool,
    /// Home could not read them. The shared conversation is still there, and
    /// the person hears that others are missing.
    failed: bool,
    quiet: Option<QuietHours>,
}

async fn direct_chats(state: &GatewayState, person: &room::ChatPerson) -> Direct {
    let told = Told::of(room::direct_conversations_for(state, person)).await;
    let mut found = Direct {
        chats: Vec::new(),
        unread: 0,
        community_unread: false,
        failed: false,
        quiet: None,
    };
    if !told.status.is_success() {
        // A person without a Profile, or on a Home that never had a way to
        // others, has no conversations of their own. Anything else is not
        // "none".
        let presence = super::gateway_collaboration_presence::never_had_a_conversation;
        found.failed = match told.status.as_u16() {
            401 => false,
            503 => !presence(&state.data_dir, &person.context),
            _ => true,
        };
        if found.failed {
            tracing::warn!(status = %told.status, "Chat could not read the conversations");
        }
        return found;
    }
    found.community_unread = told.body["community_unread"] == true;
    let (counts, quiet) = friends::overview(state, person).unwrap_or_default();
    found.quiet = quiet;
    let newest = newest_lines(state, person).await;
    for row in told.body["conversations"].as_array().into_iter().flatten() {
        let id = row["conversation_id"].as_str().unwrap_or_default();
        let count = counts.get(id).copied().unwrap_or(0);
        let unread = row["unread"] == true || count > 0;
        found.unread += usize::from(unread);
        found.chats.push(json!({
            "id": id, "name": row["display_name"], "removed": row["removed"] == true, "on_hold": row["on_hold"] == true,
            "unread": unread, "count": count,
            "last": newest.as_ref().and_then(|newest| newest.get(id)),
            "last_unknown": newest.is_none(),
        }));
    }
    found.unread += usize::from(found.community_unread);
    found
}

/// A text as a screen can show it: lines and tabs, and no other control
/// characters.
fn clean(text: &Value) -> Option<String> {
    let text = text.as_str()?;
    let shown = |ch: &char| !ch.is_control() || matches!(ch, '\n' | '\t');
    Some(text.chars().filter(shown).collect())
}

/// The newest message of each conversation, as its row in the list shows it.
/// Home reads all messages for it, so it is kept until one of their files on
/// the disk is another one. When it cannot be read, the lines that were known
/// stay, and without them nobody knows (`None`).
async fn newest_lines(
    state: &GatewayState,
    person: &room::ChatPerson,
) -> Option<BTreeMap<String, Value>> {
    let person_id = person.context.principal_id();
    let who = format!("{}{person_id}", of_home(&state.data_dir));
    // First the files and then what is in them: a message that comes between
    // the two is read with the next look.
    let files = room::messages_on_disk(&state.data_dir, &person.context);
    if let Some((_, lines)) = newest().get(&who).filter(|(known, _)| *known == files) {
        return Some(lines.clone());
    }
    let (home, whose) = (state.clone(), person.clone());
    let read = tokio::task::spawn_blocking(move || room::newest_messages_for(&home, &whose));
    let Ok(Some(found)) = read.await else {
        return newest().get(&who).map(|(_, lines)| lines.clone());
    };
    let lines = found.into_iter().map(|(id, last)| {
        let text = clean(&json!(last.text));
        let line = json!({ "text": text, "at": last.created_at, "own": last.outgoing });
        (id, line)
    });
    let lines: BTreeMap<String, Value> = lines.collect();
    let mut known = newest();
    if known.len() >= MAX_KEPT {
        known.pop_first();
    }
    known.insert(who, (files, lines.clone()));
    drop(known);
    (!was_locked(state)).then_some(lines)
}

/// Community shows only what a signed Profile stands behind: `verified` and
/// `name` are the fields that say so.
fn signed(row: &Value, verified: &str, name: &str) -> bool {
    row[verified] == true && !row[name].as_str().unwrap_or_default().trim().is_empty()
}

fn shared_rows(poll: &Value, configured: bool) -> Vec<Value> {
    let states: BTreeMap<u64, &str> = poll["own_delivery"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|own| Some((own["seq"].as_u64()?, own["state"].as_str()?)))
        .collect();
    let mut objects: Vec<&Value> = poll["objects"].as_array().into_iter().flatten().collect();
    if configured {
        objects.retain(|object| signed(object, "sender_profile_verified", "sender"));
        objects.sort_by_key(|object| (object["created_at"].as_u64(), object["seq"].as_u64()));
    }
    let rows = objects.into_iter().map(|object| {
        let seq = object["seq"].as_u64().unwrap_or_default();
        let own = object["from_current_session"] == true;
        let state = states
            .get(&seq)
            .copied()
            .or(object["delivery_state"].as_str());
        let mut row = json!({
            "key": format!("m{seq}"), "own": own, "who": object["sender"],
            "at": object["created_at"], "kind": object["kind"],
            "text": clean(&object["body"]), "person": object["sender_ref"],
            "state": match state {
                Some("sending") => "sending",
                Some("expired") => "unconfirmed",
                Some("unknown") => "unknown",
                _ => "",
            },
        });
        // Whoever cites this message to get a file from it needs both.
        if let Some(message) = object["message_id"].as_str() {
            row["message"] = json!(message);
            row["conversation"] = object["conversation_id"].clone();
        }
        for part in ["emoji", "link", "attachment"] {
            if !object[part].is_null() {
                row[part] = object[part].clone();
            }
        }
        row
    });
    rows.collect()
}

fn person_rows(poll: &Value, configured: bool) -> Vec<Value> {
    let all = poll["participants"].as_array().into_iter().flatten();
    let shown =
        all.filter(|person| !configured || signed(person, "profile_verified", "display_name"));
    let rows = shown.enumerate().map(|(index, person)| {
        let card = &person["card"];
        let named = card["participant_ref"].as_str().map(str::to_string);
        let online = card["active_now"] == true;
        // Whoever is online has no other time beside their name, so another
        // sign of life of theirs is no news. Nor has anybody without a card: on a
        // Home alone each look of a person renews their own time.
        let seen = Some(&person["last_seen_at"]).filter(|_| named.is_some() && !online);
        json!({
            "key": named.clone().unwrap_or_else(|| format!("p{index}")),
            "person": named, "name": person["display_name"],
            "you": person["is_current_session"] == true || card["relationship"] == "you",
            "relationship": card["relationship"], "chat": card["conversation_id"],
            "can_add": card["can_add_contact"] == true, "online": online, "seen": seen, "role": person["role"],
            "sessions": person["local_session_count"], "device": person["device_label"],
        })
    });
    rows.collect()
}

async fn rows(
    state: &GatewayState,
    person: &room::ChatPerson,
    list: &str,
    (block, more): (u32, u32),
    find: &str,
) -> Value {
    let shown = Shown {
        id: match list {
            CHATS | PEOPLE => SHARED.to_string(),
            conversation => conversation.to_string(),
        },
        looks: false,
        opened: false,
    };
    // The list of conversations needs no messages.
    let open = match list {
        CHATS => Vec::new(),
        _ => vec![shown],
    };
    let mut found = match look(state, person, &open, find).await {
        Ok(found) => found,
        Err(refusal) => return refusal,
    };
    let all = match list {
        CHATS if found.facts["chats_failed"] == true => {
            return refused("unavailable", NO_CONTACTS);
        }
        CHATS => found.chats,
        PEOPLE if !find.is_empty() => {
            found.people.retain(|row| row["person"] == find);
            found.people
        }
        PEOPLE => found.people,
        conversation => match found.messages.remove(conversation) {
            Some(rows) => rows,
            None if found.facts["gone"] == json!([conversation]) => {
                return refused("gone", say!("server.this_conversation_is_no_longer_there"));
            }
            None => return refused("unavailable", NOT_LOADED),
        },
    };
    let mut blocks = Vec::new();
    let mut bytes = 0;
    let wanted = all.chunks(block_of(list)).skip(block as usize);
    for rows in wanted.take(1 + more as usize) {
        let block = json!({ "mark": mark(rows), "rows": rows });
        bytes += block.to_string().len();
        if !blocks.is_empty() && bytes > BLOCKS_BYTES {
            break;
        }
        blocks.push(block);
    }
    done(json!({ "total": all.len(), "blocks": blocks }))
}

// -- what a person does ------------------------------------------------------

async fn send(
    state: &GatewayState,
    person: &room::ChatPerson,
    conversation: &str,
    body: room_friends::SendBody,
    again: bool,
) -> Value {
    let (text, request) = (body.text.as_str(), body.request_id.as_str());
    // A photo needs no words.
    if text.is_empty() && body.files.is_empty() {
        return refused("refused", say!("server.write_something_first"));
    }
    let at = super::now_ts();
    if conversation == SHARED {
        if !body.files.is_empty() || body.reply_to.is_some() {
            return refused("invalid", NOT_SENT);
        }
        let sent = Told::of(room::room_send_for(state, person, text, request).await).await;
        return sent.or_refusal(NOT_SENT, |_| json!({ "state": "sent", "at": at }));
    }
    let more = !body.files.is_empty() || body.reply_to.is_some();
    let sent = match more && !again {
        true => {
            let authority = room::direct_authority_for(state, person);
            room_friends::send_of(authority, conversation, body).await
        }
        false => room::direct_send_for(state, person, conversation, text, request, again).await,
    };
    Told::of(sent).await.or_refusal(NOT_SENT, |sent| {
        let there = matches!(sent["status"].as_str(), Some("receipt_settled" | "arrived"));
        json!({ "state": if there { "delivered" } else { "pending" }, "at": at })
    })
}

/// The messages with these words. Finding one does not mark it as read.
async fn find_messages(
    state: &GatewayState,
    person: &room::ChatPerson,
    text: &str,
    conversation: Option<&str>,
) -> Value {
    if let Some(conversation) = conversation.filter(|id| *id != SHARED) {
        return friends::find(state, person, conversation, text).await;
    }
    let text: String = text.trim().chars().take(100).collect();
    let found = super::gateway_chat_find::chat_find_for(state, person, &text).await;
    let here = |message: &&Value| conversation.is_none() || message["conversation_id"].is_null();
    let configured = state.collaboration_chat_product_port.is_some();
    Told::of(found).await.or_refusal(AGAIN, |found| {
        let messages = found["messages"].as_array().into_iter().flatten();
        let messages: Vec<Value> = messages
            .filter(here)
            .map(|message| {
                let id = message["id"].as_str().unwrap_or_default();
                let direct = message["conversation_id"].as_str();
                json!({
                    "key": direct.map_or_else(|| format!("m{id}"), |_| id.to_string()),
                    "conversation": direct.unwrap_or(SHARED),
                    "chat": match direct {
                        Some(_) => message["chat"].clone(),
                        None => json!(if configured { "Community" } else { "Chat" }),
                    },
                    "from": message["from"], "mine": message["mine"],
                    "at": message["at"], "text": clean(&message["text"]),
                })
            })
            .collect();
        let all = match conversation {
            Some(_) => json!(messages.len()),
            None => found["found"].clone(),
        };
        json!({ "found": all, "messages": messages })
    })
}

/// Where a message stands in its conversation now.
async fn place(
    state: &GatewayState,
    person: &room::ChatPerson,
    conversation: &str,
    message: &str,
) -> Value {
    let shown = Shown {
        id: conversation.to_string(),
        looks: false,
        opened: false,
    };
    let found = match look(state, person, &[shown], "").await {
        Ok(found) => found,
        Err(refusal) => return refusal,
    };
    let rows = found.messages.get(conversation);
    let at = rows.and_then(|rows| rows.iter().position(|row| row["key"] == message));
    match at {
        Some(at) => done(json!({ "at": at })),
        None if rows.is_none() && found.facts["gone"] == json!([]) => {
            refused("unavailable", NOT_LOADED)
        }
        None => refused(
            "not_found",
            say!("server.this_message_is_not_here_any_more"),
        ),
    }
}

#[path = "gateway_chat_app/files.rs"]
mod files;
#[cfg(test)]
pub(super) use files::LOCK_AFTER_LIBRARY_SAVE;
use files::*;

// -- the room of this Home ---------------------------------------------------

async fn access(state: &GatewayState, context: &HomeLaunchTokenContext) -> Value {
    if state.collaboration_chat_product_port.is_some() {
        return refused(
            "refused",
            say!("server.community_has_no_settings_for_who_may_come_in"),
        );
    }
    let summary = Told::of(room::chat_summary_for(state.clone(), context.clone()).await).await;
    summary.or_refusal(NOT_LOADED, |summary| access_facts(state, context, &summary))
}

fn access_facts(state: &GatewayState, context: &HomeLaunchTokenContext, summary: &Value) -> Value {
    // Guests come to a person, so it counts what this person may do.
    let profile = room::trusted_chat_room_profile_authority(&state.data_dir, context).ok();
    let did = profile.map(|profile| profile.document().profile_did.clone());
    let access = did.map(|did| {
        crate::room_service::access_of_person_here(&state.data_dir, &did).unwrap_or_default()
    });
    let (open, why) = match access {
        Some(access) => (
            json!(access.browser_access_allowed),
            json!(access.block_reason),
        ),
        None => (
            json!(summary["browser_access_allowed"] == true),
            summary["browser_access_block_reason"].clone(),
        ),
    };
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let rows = |value: &Value, row: fn(&Value) -> Value| -> Vec<Value> {
        list(value).iter().take(NAMES_IN_BLOCK).map(row).collect()
    };
    let control = &summary["room_control"];
    let policy = &control["access_policy"];
    let guests: Vec<Value> = list(&summary["active_sessions"])
        .iter()
        .filter(|session| session["member_bound"] != true)
        .take(NAMES_IN_BLOCK)
        .map(|guest| {
            json!({
                "id": guest["session_id"], "name": guest["display_name"],
                "device": guest["device_label"], "since": guest["approved_at"],
            })
        })
        .collect();
    json!({
        "open": open,
        "door": crate::room_service::web_door_is_open(&state.data_dir),
        "why": why,
        "link": summary["canonical_hosted_guest_url"].as_str()
            .or(summary["ephemeral_hosted_guest_url"].as_str()),
        "guests_ask": policy["allow_guest_invites"] != false,
        "members_invite": policy["allow_member_invites"] != false,
        "members_host": policy["allow_members_to_host_guests"] != false,
        "waiting": rows(&summary["pending_requests"], |ask| json!({
            "id": ask["request_id"], "name": ask["display_name"],
            "device": ask["device_label"], "at": ask["requested_at"],
        })),
        "guests": guests,
        "members": rows(&control["members"], |member| json!({
            "name": member["profile_card"]["display_name"], "role": member["role"],
        })),
        "invites": rows(&control["pending_invites"], |invite| json!({
            "id": invite["invite_id"], "ends": invite["expires_at"],
        })),
    })
}
