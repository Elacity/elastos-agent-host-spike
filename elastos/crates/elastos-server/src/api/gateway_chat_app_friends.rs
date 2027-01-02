//! What Home's own Chat app asks about a chat between friends: what became of
//! each message, its photos and files, answers, marks, a search and quiet
//! hours. What a chat is and may do lies in `collaboration_direct_messages`,
//! where the page asks too.

use std::collections::BTreeSet;

use super::*;
use crate::collaboration_direct_messages::files::{OwnFile, PART_BYTES};
use crate::collaboration_direct_messages::notes::QuietHours;
use crate::collaboration_direct_messages::view::{
    ChatDetails, ChatFile, ChatMessage, FriendChat, MessageState, OpenChatFile,
};
use crate::collaboration_direct_messages::waiting::WaitsFor;
use crate::collaboration_direct_messages::MAX_DIRECT_MESSAGES;

use super::super::gateway_room_friends as friends;

/// Files on their way into chats, for each person. More wait their turn.
const MOST_ON_THE_WAY: usize = 4;
/// One that nobody goes on with is let go after this.
const LEFT_ALONE: Duration = Duration::from_secs(15 * 60);
/// Home checks which message a file belongs to once, and then reads its parts.
const OPEN_FOR: Duration = Duration::from_secs(5 * 60);
const MOST_OPEN: usize = 32;

/// One conversation as the app shows it.
pub(super) struct Talk {
    pub(super) rows: Vec<Value>,
    pub(super) first_unread: Option<String>,
}

/// Reads a conversation. While somebody `looks` at it, what they see is read.
pub(super) async fn talk(
    state: &GatewayState,
    person: &room::ChatPerson,
    shown: &Shown,
    chat: Option<&Value>,
) -> Result<Talk, Response> {
    let now = super::super::now_ts();
    let reads = shown.looks && state.keeps_reads(&person.context);
    let notice = if reads {
        room::trusted_chat_room_profile_authority(&state.data_dir, &person.context)
            .ok()
            .and_then(|me| {
                crate::notifications::direct_message_notice(
                    &state.data_dir,
                    &me.document().profile_did,
                    &shown.id,
                )
                .ok()
                .flatten()
            })
    } else {
        None
    };
    let opened = shown.opened;
    let ask = move |chat: FriendChat| {
        let details = chat.details_of(None, MAX_DIRECT_MESSAGES, now)?;
        if reads && details.marked {
            let seen: BTreeSet<&str> = details.messages.iter().map(|it| &*it.request_id).collect();
            // It is shown all the same, and marked with the next look.
            if let Err(error) = chat.mark_seen(&seen, opened) {
                tracing::warn!("Chat could not mark a conversation as read: {error}");
            }
        }
        Ok(details)
    };
    let details = friends::on_chat_of(state, person, &shown.id, ask).await?;
    if let Some(notice) = notice {
        let _ = notice.resolve(&state.data_dir);
    }
    let ChatDetails {
        first_unread,
        messages,
        ..
    } = details;
    let name = chat.map_or(Value::Null, |chat| chat["name"].clone());
    let removed = chat.is_some_and(|chat| chat["removed"] == true);
    let rows = messages.iter();
    let rows = rows.map(|message| row(message, &name, removed, now));
    Ok(Talk {
        rows: rows.collect(),
        first_unread,
    })
}

fn row(message: &ChatMessage, name: &Value, removed: bool, now: u64) -> Value {
    let own = message.state != MessageState::Received;
    let waits = message.state == MessageState::Waiting;
    let answers = message.answers.as_ref().map(|answers| {
        let text = answers.text.as_ref().map(|text| json!(text));
        json!({
            "own": answers.own, "message": answers.message_id,
            "text": text.and_then(|text| clean(&text)),
        })
    });
    let files: Vec<Value> = message.files.iter().map(file).collect();
    json!({
        "key": message.message_id, "message": message.message_id, "own": own,
        "who": if own { Value::Null } else { name.clone() },
        "text": clean(&json!(message.text)), "at": message.at,
        "written": message.written_at, "arrived": message.arrived_at,
        "state": match message.state {
            MessageState::Received => "",
            MessageState::Arrived => "arrived",
            MessageState::Waiting => "pending",
            MessageState::Held => "held",
            // Home gave up on it, or they are no longer a contact.
            MessageState::Ended if removed => "stopped",
            MessageState::Ended => "expired",
        },
        "issue": message.issue, "newer": message.waits_for == Some(WaitsFor::NewerHome),
        "request": own.then_some(&message.request_id), "home_delivers": waits,
        "long": waits && now.saturating_sub(message.at) >= NOTE_AFTER_SECS,
        "answers": answers, "files": files,
    })
}

/// A file as the app has the files of a room too.
fn file(file: &ChatFile) -> Value {
    json!({
        "attachment_id": file.id, "file_name": file.name, "mime_type": file.media_type,
        "size_bytes": file.size, "is_image": file.photo,
    })
}

/// How many are unread in each conversation, and the quiet hours.
pub(super) fn overview(
    state: &GatewayState,
    person: &room::ChatPerson,
) -> Option<(BTreeMap<String, usize>, Option<QuietHours>)> {
    let found = friends::overview_of(room::direct_authority_for(state, person)).ok()?;
    let unread = found.conversations.into_iter();
    let unread = unread
        .map(|row| (row.conversation_id, row.unread))
        .collect();
    Some((unread, found.quiet_hours))
}

pub(super) async fn quiet_hours(
    state: &GatewayState,
    person: &room::ChatPerson,
    hours: Option<QuietHours>,
) -> Value {
    let authority = room::direct_authority_for(state, person);
    let kept = Told::of(friends::set_quiet_hours_of(authority, hours)).await;
    kept.or_refusal(AGAIN, |kept| json!({ "quiet": kept["quiet_hours"] }))
}

pub(super) enum Change {
    UnreadFrom,
    Delete,
}

pub(super) async fn change(
    state: &GatewayState,
    person: &room::ChatPerson,
    conversation: &str,
    message: &str,
    change: Change,
) -> Value {
    let message = message.to_string();
    let changed = friends::on_chat_of(state, person, conversation, move |chat| match change {
        Change::UnreadFrom => chat.mark_unread_from(&message),
        Change::Delete => chat.delete(&message),
    });
    match changed.await {
        Ok(()) => done(json!({})),
        Err(response) if response.status() == StatusCode::BAD_REQUEST => refused(
            "not_found",
            say!("server.this_message_is_no_longer_there_or_nothing"),
        ),
        Err(response) => Told::of(response).await.refusal(AGAIN),
    }
}

/// The messages of one chat with these words, or of a file with such a name.
pub(super) async fn find(
    state: &GatewayState,
    person: &room::ChatPerson,
    conversation: &str,
    text: &str,
) -> Value {
    let words: String = text.trim().chars().take(100).collect();
    if words.is_empty() {
        return done(json!({ "found": 0, "messages": [] }));
    }
    let search = move |chat: FriendChat| chat.search(&words);
    match friends::on_chat_of(state, person, conversation, search).await {
        Ok(found) => {
            let messages = found.messages.iter().map(|message| {
                json!({
                    "key": message.message_id, "conversation": conversation,
                    "mine": message.own, "at": message.at, "text": clean(&json!(message.text)),
                })
            });
            let messages: Vec<Value> = messages.collect();
            done(json!({ "found": found.count, "messages": messages }))
        }
        Err(response) => Told::of(response).await.refusal(AGAIN),
    }
}

// -- files that go into a chat -------------------------------------------------

/// A file on its way from the device. Let go before its end, it leaves nothing.
struct OnTheWay {
    whose: String,
    name: String,
    file: OwnFile,
    got: u64,
    size: u64,
    touched: Instant,
}

/// One that is being written stands in no list meanwhile.
fn on_the_way() -> MutexGuard<'static, BTreeMap<String, OnTheWay>> {
    static FILES: Mutex<BTreeMap<String, OnTheWay>> = Mutex::new(BTreeMap::new());
    lock(&FILES)
}

pub(super) async fn begin(
    state: &GatewayState,
    person: &room::ChatPerson,
    conversation: &str,
    name: &str,
    size: u64,
) -> Value {
    if size == 0 {
        return refused("refused", say!("server.empty_files_cant_be_sent"));
    }
    if size > friends::MAX_FILE_BYTES as u64 {
        return refused(
            "refused",
            say!("server.a_file_in_a_chat_has_1_byte_to_100_mb"),
        );
    }
    let whose = whose(state, person);
    let left: Vec<_> = {
        let mut files = on_the_way();
        let old = files
            .iter()
            .filter(|(_, it)| it.touched.elapsed() > LEFT_ALONE);
        let old: Vec<String> = old.map(|(name, _)| name.clone()).collect();
        let left = old.iter().filter_map(|name| files.remove(name)).collect();
        let theirs = files.values().filter(|it| it.whose == whose);
        if theirs.count() >= MOST_ON_THE_WAY {
            return refused("busy", say!("server.too_many_files_at_once_wait_a_moment"));
        }
        left
    };
    // Its parts leave the disk here, and not while others wait for the list.
    drop(tokio::task::spawn_blocking(move || drop(left)));
    let now = super::super::now_ts();
    let title = name.to_string();
    let begun = friends::on_chat_of(state, person, conversation, move |chat| {
        chat.begin_file(&title, now)
    });
    match begun.await {
        Ok(file) => {
            let upload = format!("friend-{}", hex::encode(rand::random::<[u8; 16]>()));
            let going = OnTheWay {
                whose,
                name: name.to_string(),
                file,
                got: 0,
                size,
                touched: Instant::now(),
            };
            on_the_way().insert(upload.clone(), going);
            if was_locked(state) {
                return refused("unavailable", AGAIN);
            }
            done(json!({ "upload": upload, "part": PART_BYTES }))
        }
        Err(response) => Told::of(response).await.refusal(AGAIN),
    }
}

/// Whether this upload goes into a chat. Others go into the room of a Home.
pub(super) fn is_for_a_friend(upload: &str) -> bool {
    upload.starts_with("friend-")
}

/// Takes the file out of the list while something is done with it.
fn take(state: &GatewayState, person: &room::ChatPerson, upload: &str) -> Option<OnTheWay> {
    let whose = whose(state, person);
    let mut files = on_the_way();
    let theirs = files.get(upload).is_some_and(|file| file.whose == whose);
    theirs.then(|| files.remove(upload))?
}

pub(super) async fn part(
    state: &GatewayState,
    person: &room::ChatPerson,
    upload: &str,
    from: u64,
    bytes: Vec<u8>,
) -> Value {
    let gone = || refused("not_found", CHOOSE_AGAIN);
    if bytes.len() > PART_BYTES {
        return refused("invalid", CHOOSE_AGAIN);
    }
    let Some(end) = from.checked_add(bytes.len() as u64) else {
        return refused("invalid", CHOOSE_AGAIN);
    };
    let Some(mut going) = take(state, person, upload) else {
        return gone();
    };
    let written = tokio::task::spawn_blocking(move || {
        // The answer to this part was lost, and it comes once more.
        let known = end == going.got && !bytes.is_empty();
        let next = from == going.got && end <= going.size;
        let fine = known || (next && going.file.push(&bytes).is_ok());
        if fine {
            going.got = end;
            going.touched = Instant::now();
        }
        fine.then_some(going)
    });
    let Some(going) = written.await.ok().flatten() else {
        return gone();
    };
    let got = going.got;
    on_the_way().insert(upload.to_string(), going);
    if was_locked(state) {
        return gone();
    }
    done(json!({ "from": got }))
}

/// The whole file is there, or lies in Library: Home keeps it for this chat. It
/// is sent only by a message that names it.
pub(super) async fn keep(
    state: &GatewayState,
    person: &room::ChatPerson,
    conversation: &str,
    file: &Chosen,
    revision: Option<String>,
) -> Value {
    let kept = match file {
        Chosen::Object(uri) => {
            let looked = file_look(state, person, file).await;
            if looked["status"] != "ok" {
                return looked;
            }
            let authority = room::direct_authority_for(state, person);
            let conversation = conversation.to_string();
            let uri = uri.clone();
            friends::keep_library_file_of(state, authority, conversation, uri, revision).await
        }
        Chosen::Upload(upload) => {
            let Some(going) = take(state, person, upload) else {
                return refused("not_found", CHOOSE_AGAIN);
            };
            tracing::debug!(
                size = going.size,
                "a file for a chat is here: {}",
                going.name
            );
            let kept = tokio::task::spawn_blocking(move || {
                anyhow::ensure!(going.got == going.size, "the file did not arrive in full");
                going.file.finish()
            });
            let lost = |_| Err(anyhow::anyhow!("the file could not be kept"));
            friends::kept_file(kept.await.unwrap_or_else(lost))
        }
    };
    let told = Told::of(kept).await;
    let code = told.body["code"].as_str().unwrap_or_default().to_string();
    if told.status.is_success() {
        return done(told.body);
    }
    let mut refusal = told.refusal(CHOOSE_AGAIN);
    // These say what is wrong with the file, and the app words them.
    if !code.is_empty() {
        refusal["code"] = json!(code);
    }
    refusal
}

// -- files of messages -------------------------------------------------------

/// Which file of which message.
pub(super) struct Named<'a> {
    pub(super) conversation: &'a str,
    pub(super) message: &'a str,
    pub(super) file: &'a str,
}

/// The files that were read a short while ago, each under who reads it.
fn open_files() -> MutexGuard<'static, Vec<(String, Instant, OpenChatFile)>> {
    static OPEN: Mutex<Vec<(String, Instant, OpenChatFile)>> = Mutex::new(Vec::new());
    lock(&OPEN)
}

pub(super) fn forget_home(home: &str) {
    open_files().retain(|(name, ..)| !name.starts_with(home));
    let mut files = on_the_way();
    let theirs = files.iter().filter(|(_, it)| it.whose.starts_with(home));
    let theirs: Vec<String> = theirs.map(|(upload, _)| upload.clone()).collect();
    let left = theirs.iter().filter_map(|upload| files.remove(upload));
    let left: Vec<OnTheWay> = left.collect();
    drop(files);
    // Their parts leave the disk here, and not while others wait for the list.
    drop(left);
}

#[cfg(test)]
pub(super) fn remembers(home: &str) -> [usize; 2] {
    let open = open_files();
    let open = open.iter().filter(|(name, ..)| name.starts_with(home));
    let coming = on_the_way();
    let coming = coming.values().filter(|it| it.whose.starts_with(home));
    [open.count(), coming.count()]
}

/// The file with its rights checked now, or a short while ago.
async fn open(
    state: &GatewayState,
    person: &room::ChatPerson,
    named: &Named<'_>,
) -> Result<OpenChatFile, Value> {
    let Named {
        conversation,
        message,
        file,
    } = named;
    let name = format!("{} {conversation} {message} {file}", whose(state, person));
    {
        let mut open = open_files();
        open.retain(|(_, since, _)| since.elapsed() < OPEN_FOR);
        if let Some((.., file)) = open.iter().find(|(known, ..)| *known == name) {
            return Ok(file.clone());
        }
    }
    let (message, file) = (message.to_string(), file.to_string());
    let ask = move |chat: FriendChat| chat.open_file(&message, &file);
    match friends::on_chat_of(state, person, conversation, ask).await {
        Ok(file) => {
            let mut open = open_files();
            if open.len() >= MOST_OPEN {
                open.remove(0);
            }
            open.push((name, Instant::now(), file.clone()));
            drop(open);
            match was_locked(state) {
                true => Err(refused("unavailable", AGAIN)),
                false => Ok(file),
            }
        }
        Err(response) => Err(match response.status() {
            StatusCode::BAD_REQUEST => refused("not_found", NO_FILE),
            _ => Told::of(response).await.refusal(AGAIN),
        }),
    }
}

/// A part of a photo or a file that came with a message, or went with one.
pub(super) async fn read(
    state: &GatewayState,
    person: &room::ChatPerson,
    named: &Named<'_>,
    from: u64,
) -> Value {
    let file = match open(state, person, named).await {
        Ok(file) => file,
        Err(refusal) => return refusal,
    };
    let size = file.file.size;
    let part = tokio::task::spawn_blocking(move || {
        if from >= size {
            return Ok(Vec::new());
        }
        let whole = file.read((from / PART_BYTES as u64) as u32)?;
        let inside = (from % PART_BYTES as u64) as usize;
        anyhow::Ok(whole.get(inside..).unwrap_or_default().to_vec())
    });
    match part.await {
        Ok(Ok(part)) => {
            let data = base64::engine::general_purpose::STANDARD.encode(part);
            done(json!({ "size": size, "data": data }))
        }
        _ => refused("not_found", NO_FILE),
    }
}

/// The whole of a file, to put it into Library.
pub(super) async fn whole(
    state: &GatewayState,
    person: &room::ChatPerson,
    named: &Named<'_>,
) -> Result<(String, String, Vec<u8>), Value> {
    let file = open(state, person, named).await?;
    let read = tokio::task::spawn_blocking(move || {
        let mut bytes = Vec::with_capacity(file.file.size as usize);
        for index in 0..file.parts() {
            bytes.extend(file.read(index)?);
        }
        anyhow::Ok((file.file.shown_name(), file.media_type.clone(), bytes))
    });
    match read.await {
        Ok(Ok(file)) => Ok(file),
        _ => Err(refused("not_found", NO_FILE)),
    }
}
