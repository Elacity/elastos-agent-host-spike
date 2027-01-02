//! Chat against a Home that keeps to its contract: it refuses a screen that
//! the real one refuses, asks for the rows that a person sees, and answers from
//! what it has.

use std::cell::{Ref, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::rc::Rc;

use elastos_capsule_os::v3::words::{
    self, check_part, check_screen, edited, Body, Element, RowsPart,
};
use elastos_capsule_os::v3::{
    Answer, Call, Dropped, Ending, Event, FileRef, FormValue, Grant, Happening, Home, NewFile,
    Refused, Reply, Row, Target, Value as Entry, Why, WindowWidth, Work,
};
use elastos_capsule_os::{IdentityContext, RuntimeInfo};
use serde_json::{json, Value};

use crate::facts::SHARED;
use crate::run::Program;

mod parity;

const LINK: &str = "elastos://bafybeigdyrzt5sfp7udm7hu76uh7y26nf3w2pz3hftb5xg3mh5g4xq7y5u";

/// The rows of one list that the screen of a window has.
#[derive(Default)]
struct Held {
    version: u64,
    total: u32,
    /// The row that it was told to show.
    showed: Option<u32>,
    rows: BTreeMap<u32, Row>,
}

/// What Home has and what reached it.
#[derive(Default)]
struct World {
    community: bool,
    state: String,
    presence: Option<String>,
    closed: Option<String>,
    detail: Option<String>,
    alone: bool,
    /// Home cannot read the conversations with contacts now.
    chats_failed: bool,
    unreadable: Vec<&'static str>,
    quiet: Option<Value>,
    language: &'static str,
    /// New rows reach the page before it asks, so it never asks for them.
    rows_come_first: bool,
    /// Texts that Home keeps because they were not sent, with their request.
    unsent: BTreeMap<String, (String, Option<String>, Value, bool)>,
    /// Those of them that went with a photo, a file or an answer.
    beside: BTreeSet<String>,
    chats: Vec<Value>,
    people: Vec<Value>,
    messages: BTreeMap<String, Vec<Value>>,
    access: Option<Value>,
    /// Answers in place of the usual one, by operation; the first one goes first.
    says: BTreeMap<String, VecDeque<Value>>,
    /// Home does not answer at all.
    silent: bool,
    no_rights: Vec<&'static str>,
    calls: Vec<(String, Value)>,
    // -- the screen
    now: u64,
    windows: u32,
    open: BTreeMap<u32, Vec<Element>>,
    held: BTreeMap<(u32, String), Held>,
    queue: VecDeque<Event>,
    /// Input that comes when the screen has changed.
    late: Vec<words::Event>,
    /// Looks for events since the last change of the test.
    looks: u32,
    /// It ends Chat with the first window, as soon as Chat asks for more.
    ends_with_the_first: bool,
    over: bool,
    tasks: BTreeMap<u64, (String, Value)>,
    brought: BTreeMap<u64, Value>,
    numbers: u64,
    starts: u8,
    used: BTreeSet<u64>,
    copied: Vec<String>,
    opened: Vec<(String, Value)>,
    badge: u32,
    focused: u32,
    front_window: Option<u32>,
    front_talk: Option<Vec<String>>,
    files: BTreeMap<String, Vec<u8>>,
    uploads: BTreeMap<String, Vec<u8>>,
    pictures: BTreeMap<String, Vec<u8>>,
    saves: BTreeMap<u64, (NewFile, Vec<u8>)>,
    refuse_pictures: bool,
    /// Rows that Home would have refused.
    lost: Vec<String>,
    /// A message that comes just before Home answers a question for rows. The
    /// news of it waits then.
    meanwhile: Option<Value>,
    /// What the person does while Home has this call for the second time.
    at_the_second: Option<(&'static str, Happening)>,
    news_waits: bool,
    /// Home has taken a message and has not answered the send yet.
    send_waits: bool,
    /// The field as it stood when a row of this key came to the screen.
    field_at: Option<(String, Option<String>)>,
}

#[derive(Clone, Default)]
struct Fake(Rc<RefCell<World>>);

/// As much as Home keeps of one text, by its own source.
const KEPT_BYTES: usize = 4 * elastos_frame_rules::v3::MAX_LINES;

#[test]
fn home_keeps_as_much_as_four_full_fields() {
    let home = include_str!(
        "../../../../elastos/crates/elastos-server/src/api/gateway_chat_app_unsent.rs"
    );
    let number = format!("const LONGEST: usize = {} * 1024;", KEPT_BYTES / 1024);
    assert!(home.contains(&number), "{number}");
}

fn error(code: &str, words: &str) -> Value {
    json!({ "status": "error", "code": code, "message": words })
}

fn ok(data: Value) -> Value {
    json!({ "status": "ok", "data": data })
}

fn blocks(rows: &[Value], size: usize) -> Value {
    let marks: Vec<String> = rows
        .chunks(size)
        .map(|rows| format!("{:x}", sum(rows)))
        .collect();
    json!({ "total": rows.len(), "in_block": size, "blocks": marks })
}

fn sum(rows: &[Value]) -> u64 {
    let text = Value::Array(rows.to_vec()).to_string();
    text.bytes().fold(7, |sum: u64, byte| {
        sum.wrapping_mul(1_099_511_628_211) ^ u64::from(byte)
    })
}

impl World {
    fn found_chats(&self, find: &str) -> Vec<Value> {
        let find = find.trim().to_lowercase();
        let named = |chat: &&Value| {
            let name = chat["name"].as_str().unwrap();
            let there = !self.chats_failed || chat["shared"] == true;
            there && name.to_lowercase().contains(&find)
        };
        self.chats.iter().filter(named).cloned().collect()
    }

    fn picture(&self, asked: &Value) -> Value {
        let find = asked["find"].as_str().unwrap_or_default();
        let mut messages = json!({});
        let mut open = json!({});
        let mut gone = Vec::new();
        for shown in asked["open"].as_array().unwrap() {
            let id = shown["id"].as_str().unwrap();
            if self.unreadable.contains(&id) {
                continue;
            }
            match self.messages.get(id) {
                Some(rows) => {
                    messages[id] = blocks(rows, 8);
                    let mut chats = self.chats.iter().filter(|chat| chat["shared"] != true);
                    if let Some(chat) = chats.find(|chat| chat["id"] == id) {
                        open[id] = chat.clone();
                    }
                }
                None => gone.push(id),
            }
        }
        let unread = self
            .chats
            .iter()
            .filter(|chat| chat["unread"] == true)
            .count();
        let unread = (!self.chats_failed).then_some(unread);
        let mut picture = json!({
            "community": self.community, "me": "Me", "find": find, "unread": unread,
            "chats_failed": self.chats_failed, "unreadable": self.unreadable,
            "alone": self.alone, "quiet": self.quiet, "language": self.language,
            "state": self.state, "detail": self.detail, "notice": null, "closed": self.closed,
            "presence": self.presence, "gone": gone, "open": open, "messages": messages,
            "chats": blocks(&self.found_chats(find), 100), "people": blocks(&self.people, 100),
        });
        if let Some(access) = &self.access {
            let waiting = access["waiting"].as_array().unwrap().len();
            let mark = format!("{:x}", sum(std::slice::from_ref(access)));
            picture["access"] = json!({ "waiting": waiting, "mark": mark });
        }
        picture["seen"] = json!(format!("{:x}", sum(std::slice::from_ref(&picture))));
        picture
    }

    fn answer(&mut self, operation: &str, params: &Value) -> Value {
        if let Some(said) = self.says.get_mut(operation).and_then(VecDeque::pop_front) {
            return said;
        }
        match operation {
            "news" => ok(self.picture(params)),
            "rows" => {
                let list = params["list"].as_str().unwrap();
                if let Some(row) = self.meanwhile.take_if(|_| list == SHARED) {
                    self.messages.get_mut(SHARED).unwrap().push(row);
                    self.news_waits = true;
                }
                let (rows, size) = match list {
                    "chats" => (self.found_chats(params["find"].as_str().unwrap()), 100),
                    "people" => {
                        let find = params["find"].as_str().unwrap_or_default();
                        let wanted = |it: &&Value| find.is_empty() || it["person"] == find;
                        (self.people.iter().filter(wanted).cloned().collect(), 100)
                    }
                    id => match self.messages.get(id) {
                        Some(rows) => (rows.clone(), 8),
                        None => return error("gone", "This conversation is no longer there."),
                    },
                };
                let first = params["block"].as_u64().unwrap() as usize;
                let more = params["more"].as_u64().unwrap() as usize;
                // Home answers with as many as fit: here three at most.
                let blocks = rows.chunks(size).skip(first).take((1 + more).min(3));
                let blocks: Vec<Value> = blocks
                    .map(|rows| json!({ "mark": format!("{:x}", sum(rows)), "rows": rows }))
                    .collect();
                ok(json!({ "total": rows.len(), "blocks": blocks }))
            }
            "send" => {
                let id = params["conversation"].as_str().unwrap().to_string();
                let request = params["request"].clone();
                let rows = self.messages.get_mut(&id).unwrap();
                let known = rows.iter().any(|row| row["request"] == request);
                if !known {
                    let state = if id == SHARED { "" } else { "pending" };
                    rows.push(json!({
                        "key": format!("k{}", rows.len()), "own": true, "text": params["text"],
                        "at": 1_766_600_000, "request": request, "state": state, "kind": "text",
                    }));
                }
                if let Some((text, kept, tried, left)) = self.unsent.remove(&id) {
                    // As Home does it, in `arrived` of gateway_chat_app_unsent.rs.
                    let mut it = crate::facts::Unsent {
                        conversation: id.clone(),
                        text,
                        request: kept,
                        tried: serde_json::from_value(tried).unwrap(),
                        left,
                        beside: self.beside.remove(&id),
                    };
                    it.arrived(request.as_str().unwrap());
                    if it.beside {
                        self.beside.insert(id.clone());
                    }
                    if !it.text.trim().is_empty() {
                        let tried = crate::chat::told(&it)["tried"].clone();
                        let kept = (it.text, it.request, tried, it.left);
                        self.unsent.insert(id.clone(), kept);
                    }
                }
                let state = if id == SHARED { "sent" } else { "pending" };
                ok(json!({ "state": state, "at": 1_766_600_100 }))
            }
            "unsent" => {
                let texts = self
                    .unsent
                    .iter()
                    .map(|(id, (text, request, tried, left))| {
                        json!({ "conversation": id, "text": text, "request": request,
                        "tried": tried, "left": left, "beside": self.beside.contains(id) })
                    });
                ok(json!({ "texts": texts.collect::<Vec<_>>() }))
            }
            "keep_text" => {
                let id = params["conversation"].as_str().unwrap().to_string();
                let text = params["text"].as_str().unwrap().to_string();
                let request = params["request"].as_str().map(str::to_string);
                let left = params["left"] == true;
                // Each part, as `parts` of Home's gateway_chat_app_unsent.rs counts it.
                let size = |it: &Value| it.as_str().map_or(0, str::len);
                let tried = &params["tried"];
                let between = tried["between"].as_array().into_iter().flatten();
                let mut parts = between
                    .map(|it| size(&it["text"]) + size(&it["request"]))
                    .chain([&params["text"], &tried["text"], &tried["rest"]].map(size));
                if parts.any(|bytes| bytes > KEPT_BYTES) {
                    return error("refused", "This text is too long to keep.");
                }
                match params["beside"] == true {
                    true => self.beside.insert(id.clone()),
                    false => self.beside.remove(&id),
                };
                match text.is_empty() {
                    true => self.unsent.remove(&id),
                    false => self
                        .unsent
                        .insert(id, (text, request, params["tried"].clone(), left)),
                };
                ok(json!({}))
            }
            "find" => {
                let words = params["text"].as_str().unwrap().to_lowercase();
                let mut found = Vec::new();
                for (id, rows) in &self.messages {
                    if params["conversation"]
                        .as_str()
                        .is_some_and(|only| only != id)
                    {
                        continue;
                    }
                    let name = self.chats.iter().find(|chat| chat["id"] == *id);
                    for row in rows {
                        let text = row["text"].as_str().unwrap_or_default();
                        if text.to_lowercase().contains(&words) {
                            found.push(json!({
                                "key": row["key"], "conversation": id, "mine": row["own"],
                                "chat": name.map(|chat| &chat["name"]), "from": row["who"],
                                "at": row["at"], "text": text,
                            }));
                        }
                    }
                }
                ok(json!({ "found": found.len(), "messages": found }))
            }
            "place" => {
                let rows = &self.messages[params["conversation"].as_str().unwrap()];
                let at = rows.iter().position(|row| row["key"] == params["message"]);
                match at {
                    Some(at) => ok(json!({ "at": at })),
                    None => error("not_found", "This message is not here any more."),
                }
            }
            "delete_message" => {
                let id = params["conversation"].as_str().unwrap();
                let rows = self.messages.get_mut(id).unwrap();
                rows.retain(|row| row["key"] != params["message"]);
                ok(json!({}))
            }
            "quiet_hours" => {
                self.quiet = params["from"].is_u64().then(|| params.clone());
                ok(json!({ "quiet": self.quiet }))
            }
            "friend_file" => match params["file"]["upload"].as_str() {
                Some(upload) => {
                    let size = self.uploads[upload].len();
                    ok(json!({ "id": format!("kept-{upload}"), "size": size, "photo": true }))
                }
                None => error("denied", "the person did not choose this file"),
            },
            "file_keep" => ok(json!({ "object": "localhost://Users/me/Documents/a.txt" })),
            "access" => ok(self.access.clone().unwrap_or_default()),
            "file_start" => {
                self.numbers += 1;
                let upload = format!("u{}", self.numbers);
                self.uploads.insert(upload.clone(), Vec::new());
                ok(json!({ "upload": upload, "part": 1000 }))
            }
            "file_part" => {
                let upload = params["upload"].as_str().unwrap();
                let whole = self.uploads.get_mut(upload).unwrap();
                assert_eq!(params["from"], whole.len(), "parts come in order");
                whole.extend(crate::from_base64(params["data"].as_str().unwrap()).unwrap());
                ok(json!({ "from": whole.len() }))
            }
            "file_read" => {
                let file = &self.files[params["file"].as_str().unwrap()];
                let from = params["from"].as_u64().unwrap() as usize;
                let part = &file[from.min(file.len())..(from + 1000).min(file.len())];
                ok(json!({ "size": file.len(), "data": crate::base64(part) }))
            }
            _ => ok(json!({})),
        }
    }

    fn event(&mut self, window: u32, what: Happening) {
        self.numbers += 1;
        let press = Some(self.numbers);
        let event = words::Event {
            window,
            press,
            what,
        };
        self.queue.push_back(Event::Did(event));
    }

    /// Asks for the rows that somebody would see now.
    fn look_at_rows(&mut self, window: u32) {
        let screen = self.open[&window].clone();
        // A list that is gone takes its rows with it.
        let there = |id: &String| screen.iter().any(|element| element.id == *id);
        self.held.retain(|(of, id), _| *of != window || there(id));
        for element in &screen {
            let Body::Rows(rows) = &element.body else {
                continue;
            };
            let held = self.held.entry((window, element.id.clone())).or_default();
            let fresh = held.version != rows.version;
            let old = if fresh { 0 } else { held.total };
            if fresh {
                *held = Held {
                    version: rows.version,
                    ..Held::default()
                };
            }
            held.total = rows.total;
            // Another row to show moves the view, also away from what somebody
            // reads. Without one the view stays, or follows from the end.
            let shows = rows.show.filter(|_| held.showed != rows.show);
            held.showed = rows.show;
            let first = match (shows, fresh) {
                (Some(show), _) => show.saturating_sub(29),
                (None, true) => 0,
                (None, false) => old,
            };
            let count = (rows.total - first.min(rows.total)).min(30);
            let grew = rows.total > old && !self.rows_come_first;
            if count > 0 && (fresh || shows.is_some() || grew) {
                let what = Happening::RowsWanted(element.id.clone(), rows.version, first, count);
                self.queue.push_back(Event::Did(words::Event {
                    window,
                    press: None,
                    what,
                }));
            }
        }
    }

    fn press(&mut self, press: u64) -> Result<(), Refused> {
        match self.used.insert(press) {
            true => Ok(()),
            false => Err(Refused::denied("this needs a press of the person")),
        }
    }
}

impl World {
    fn show(&mut self, window: u32, screen: Vec<Element>) {
        check_screen(&screen).unwrap_or_else(|why| panic!("{why}\n{screen:#?}"));
        self.open.insert(window, screen);
        self.look_at_rows(window);
    }

    fn put_rows(&mut self, window: u32, part: RowsPart) {
        check_part(&part).unwrap_or_else(|why| panic!("{why}\n{part:#?}"));
        let list = self.open[&window].iter().find(|one| one.id == part.id);
        let Some(Body::Rows(list)) = list.map(|one| &one.body) else {
            return self
                .lost
                .push(format!("rows for {}, which is not there", part.id));
        };
        // Home refuses rows that the list on its screen does not have.
        let end = part.first + part.rows.len() as u32;
        if list.version == part.version && end > list.total {
            let of = format!("{} rows of {}, which has {}", end, part.id, list.total);
            return self.lost.push(of);
        }
        if let Some((key, field @ None)) = &mut self.field_at {
            if part.rows.iter().any(|row| row.key == *key) {
                *field = self.open[&window].iter().find_map(|one| match &one.body {
                    Body::Field(it) if one.id == "text" => Some(it.value.clone()),
                    _ => None,
                });
            }
        }
        let held = self.held.get_mut(&(window, part.id.clone())).unwrap();
        // A part for another version is dropped without a word.
        if held.version == part.version {
            let rows = (part.first..).zip(part.rows);
            held.rows.extend(rows.filter(|(at, _)| *at < held.total));
        }
    }

    fn asked(&mut self, operation: &str, grant: &str, params: &[u8]) -> Value {
        let params: Value = serde_json::from_slice(params).unwrap();
        assert!(!grant.is_empty(), "{operation} goes with a right");
        self.calls.push((operation.into(), params.clone()));
        let asked = self.calls.iter().filter(|(asked, _)| asked == operation);
        let second = asked.count() == 2;
        let does = self
            .at_the_second
            .take_if(|(of, _)| second && *of == operation);
        if let Some((_, does)) = does {
            self.event(0, does);
        }
        params
    }

    fn number(&mut self) -> u64 {
        self.numbers += 1;
        self.numbers
    }

    /// One call of the interface, as the contract says.
    fn call(&mut self, call: Call, bytes: Vec<u8>) -> Answer<(Reply, Vec<u8>)> {
        let mut reply = Reply::Nothing;
        let mut brought = Vec::new();
        match call {
            Call::Present { window, elements } => self.show(window, elements),
            Call::Change { window, edits } => {
                let known = self.open[&window].clone();
                self.show(window, edited(known, edits).unwrap());
            }
            Call::PutRows { window, part } => self.put_rows(window, part),
            Call::NameWindow { title, .. } => assert!(!title.is_empty()),
            Call::OpenWindow { .. } => {
                self.windows += 1;
                reply = Reply::Number(self.windows.into());
            }
            Call::Focus { window, id } if id == "chat" => {
                assert!(self.open.len() > 1);
                assert!(self.open[&window]
                    .iter()
                    .any(|item| item.id == id && matches!(&item.body, Body::Split(_))));
                // Home reads there which conversation this window shows.
                self.front_talk = self.open[&window].iter().find_map(|item| {
                    let Body::Rows(chats) = &item.body else {
                        return None;
                    };
                    (item.id == "chats").then(|| chats.chosen.clone())
                });
                self.front_window = Some(window);
            }
            Call::Focus { id, .. } => {
                assert!(["text", "search"].contains(&id.as_str()));
                self.focused += 1;
            }
            Call::StartTask {
                work:
                    Work::Provider {
                        resource,
                        operation,
                        grant,
                    },
            } => {
                assert_eq!(resource, format!("localhost://chat/app/{operation}"));
                assert!(self.tasks.len() < 8, "Home takes eight tasks at once");
                let params = self.asked(&operation, &grant.unwrap(), &bytes);
                let task = self.number();
                self.tasks.insert(task, (operation, params));
                reply = Reply::Number(task);
            }
            Call::ReadTask { task, from, .. } => {
                let answer = self.brought[&task].to_string().into_bytes();
                brought = answer[(from as usize).min(answer.len())..].to_vec();
                if brought.is_empty() {
                    self.brought.remove(&task);
                }
            }
            Call::CancelTask { task } => {
                if self.tasks.remove(&task).is_some() {
                    self.event(0, Happening::Ended(task, Ending::Cancelled));
                }
            }
            Call::Copy { press } => {
                self.press(press)?;
                self.copied.push(String::from_utf8(bytes).unwrap());
            }
            Call::OpenApp { press, app } => {
                self.press(press)?;
                let start = serde_json::from_slice(&bytes).unwrap();
                self.opened.push((app, start));
            }
            Call::Badge { count } => self.badge = count,
            Call::ReadFile { file, from, max } => {
                let Some(file) = self.files.get(&file) else {
                    return Err(Refused::denied("The file is gone."));
                };
                let from = (from as usize).min(file.len());
                brought = file[from..(from + max as usize).min(file.len())].to_vec();
            }
            Call::PutPicture {
                name, total, from, ..
            } => {
                if self.refuse_pictures {
                    let why = "a picture is a PNG, JPEG, WebP or GIF file";
                    return Err(Refused::invalid(why));
                }
                let picture = self.pictures.entry(name).or_default();
                assert_eq!(picture.len(), from as usize);
                picture.extend(bytes);
                assert!(picture.len() <= total as usize);
            }
            Call::ForgetPicture { name } => assert!(self.pictures.remove(&name).is_some()),
            Call::StartSave { press, file } => {
                self.press(press.unwrap())?;
                let save = self.number();
                self.saves.insert(save, (file, Vec::new()));
                reply = Reply::Number(save);
            }
            Call::PutSave { save, from } => {
                let Some((file, whole)) = self.saves.get_mut(&save) else {
                    return Err(Refused::not_found("this save is over"));
                };
                assert_eq!(whole.len() as u64, from);
                whole.extend(bytes);
                let (size, have) = (file.size, whole.len() as u64);
                if have == size {
                    self.event(0, Happening::Ended(save, Ending::Done(size)));
                }
            }
            Call::CancelSave { save } => {
                self.saves.remove(&save);
            }
            other => panic!("Chat has no use for {other:?}"),
        }
        Ok((reply, brought))
    }

    /// Ends one task that has its answer.
    fn end_a_task(&mut self) {
        let says = self.says.get("news").is_some_and(|says| !says.is_empty());
        let ready = self.tasks.iter().find(|(_, (operation, params))| {
            let news = operation == "news" && !self.silent && !says;
            let new = || self.picture(params)["seen"] != params["seen"];
            let held = self.send_waits && operation == "send";
            !held && (!news || !self.news_waits && new())
        });
        let Some(task) = ready.map(|(task, _)| *task) else {
            return;
        };
        let (operation, params) = self.tasks.remove(&task).unwrap();
        let ending = match self.silent {
            true => Ending::Failed(Refused::new(Why::Timeout, "no answer")),
            false => {
                let answer = self.answer(&operation, &params);
                self.brought.insert(task, answer);
                Ending::Done(1)
            }
        };
        self.event(0, Happening::Ended(task, ending));
    }
}

impl Home for Fake {
    async fn call(&self, call: Call, bytes: Vec<u8>) -> Answer<(Reply, Vec<u8>)> {
        self.0.borrow_mut().call(call, bytes)
    }

    async fn allow(&self, resource: &str, action: &str, _: &str) -> Answer<Grant> {
        assert_eq!(resource, "localhost://chat/app/*");
        match self.0.borrow().no_rights.contains(&action) {
            true => Err(Refused::denied("only Home's own Chat app can ask for this")),
            false => Ok(Grant {
                id: format!("{action}-grant"),
                resource: resource.into(),
            }),
        }
    }

    async fn invoke(
        &self,
        resource: &str,
        operation: &str,
        grant: &str,
        params: Vec<u8>,
    ) -> Answer<Vec<u8>> {
        assert_eq!(resource, format!("localhost://chat/app/{operation}"));
        let mut world = self.0.borrow_mut();
        let params = world.asked(operation, grant, &params);
        if world.silent {
            return Err(Refused::new(Why::Timeout, "no answer"));
        }
        Ok(world.answer(operation, &params).to_string().into_bytes())
    }

    async fn run_part(&self, name: &str, _: Vec<u8>) -> Answer<Vec<u8>> {
        panic!("Chat has no part {name}")
    }

    async fn sleep(&self, milliseconds: u64) {
        self.0.borrow_mut().now += milliseconds;
    }

    fn now(&self) -> u64 {
        unreachable!("Chat never asks for the time")
    }

    fn random(&self, bytes: u32) -> Vec<u8> {
        // Each start of Chat has names of its own.
        let mut world = self.0.borrow_mut();
        world.starts += 1;
        let mut random = vec![0xAB; bytes as usize];
        random[0] = world.starts;
        random
    }

    fn identity(&self) -> IdentityContext {
        IdentityContext::default()
    }

    fn info(&self) -> RuntimeInfo {
        RuntimeInfo::default()
    }
}

/// The events of the fake. They end for now when nothing more would come.
impl elastos_capsule_os::v3::Events for Fake {
    async fn next(&mut self, wait: bool) -> Option<Vec<Event>> {
        let mut world = self.0.borrow_mut();
        if world.over {
            return None;
        }
        world.looks += 1;
        if world.looks >= 5_000 {
            let last = world.calls.len().saturating_sub(6);
            let (calls, tasks) = (&world.calls[last..], &world.tasks);
            panic!("Chat does not come to rest: {wait} {calls:#?} {tasks:#?}");
        }
        if world.queue.is_empty() {
            world.end_a_task();
        }
        // A Home that is silent stays so, however often Chat asks.
        let quiet = world.queue.is_empty() && world.late.is_empty();
        let rests = wait && quiet || world.silent && world.looks > 100;
        let heard: Vec<Event> = match rests {
            true => return None,
            false => world.queue.drain(..).collect(),
        };
        // Home's screen has what the person typed or chose on it.
        for event in &heard {
            if let Event::Did(did) = event {
                let first = did.window == 0 && did.what == Happening::WindowClosed;
                world.over |= first && world.ends_with_the_first;
                if let Some(screen) = world.open.get_mut(&did.window) {
                    words::follow(screen, &did.what);
                }
            }
        }
        Some(heard)
    }

    fn late(&mut self) -> Vec<words::Event> {
        let mut world = self.0.borrow_mut();
        let late = std::mem::take(&mut world.late);
        for did in &late {
            if let Some(screen) = world.open.get_mut(&did.window) {
                words::follow(screen, &did.what);
            }
        }
        late
    }
}

/// Every future of the fake is ready, so one poll finishes it.
fn now<T>(work: impl Future<Output = T>) -> T {
    let mut work = std::pin::pin!(work);
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    match work.as_mut().poll(&mut context) {
        std::task::Poll::Ready(done) => done,
        std::task::Poll::Pending => panic!("the fake Home always answers"),
    }
}

struct Test {
    program: Program,
    home: Fake,
}

fn text(own: bool, words: &str, at: u32) -> Value {
    json!({
        "key": format!("m{at}"), "own": own, "who": "Ben", "text": words, "kind": "text",
        "at": 1_766_500_000 + at, "person": "contact:ben", "message": format!("msg{at}"),
        "conversation": "network-community", "state": "",
    })
}

fn contact(id: &str, name: &str) -> Value {
    json!({ "id": id, "name": name, "removed": false, "unread": false })
}

/// Community with two members and two contacts.
fn community() -> World {
    let shared = json!({ "id": SHARED, "name": "Community", "shared": true, "unread": false });
    let messages = BTreeMap::from([
        (
            SHARED.into(),
            vec![text(false, "hello", 1), text(true, "hi", 2)],
        ),
        ("direct:ann".into(), vec![]),
        ("direct:ben".into(), vec![text(false, "are you there?", 3)]),
    ]);
    World {
        community: true,
        state: "live".into(),
        chats: vec![
            shared,
            contact("direct:ann", "Ann"),
            contact("direct:ben", "Ben"),
        ],
        people: vec![
            json!({ "key": "me", "person": "contact:me", "name": "Me", "you": true, "relationship": "you" }),
            json!({ "key": "contact:ben", "person": "contact:ben", "name": "Ben", "relationship": "none", "can_add": true, "online": true }),
        ],
        messages,
        ..World::default()
    }
}

/// The room of a Home without Community.
fn room() -> World {
    let mut world = community();
    world.community = false;
    world.state = "here".into();
    world.chats[0]["name"] = json!("Chat");
    world.access = Some(json!({
        "open": true, "door": false, "why": null, "link": null, "guests_ask": true,
        "members_invite": true, "members_host": true, "waiting": [], "guests": [],
        "members": [{ "name": "Me", "role": "owner" }], "invites": [],
    }));
    world
}

impl Test {
    /// Chat as it opens: the person has chosen nothing yet.
    fn fresh(world: World) -> Self {
        let mut test = Self {
            program: Program::default(),
            home: Fake(Rc::new(RefCell::new(world))),
        };
        test.settle();
        test
    }

    /// The same with the conversation that all share in front.
    fn of(world: World) -> Self {
        let mut test = Self::fresh(world);
        test.open_talk(SHARED);
        test
    }

    /// The list of messages and the button for files have the number of their
    /// conversation in their name.
    fn real(&self, window: u32, id: &str) -> String {
        if !["messages", "attach", "write"].contains(&id) {
            return id.into();
        }
        let start = format!("{id}-");
        let world = self.world();
        let mut there = world.open.get(&window).into_iter().flatten();
        let found = there.find(|element| element.id.starts_with(&start));
        found.map_or_else(|| id.into(), |element| element.id.clone())
    }

    /// Goes on until nothing happens any more.
    fn settle(&mut self) {
        self.home.0.borrow_mut().looks = 0;
        let mut events = self.home.clone();
        let run = elastos_capsule_os::v3::run(&mut self.program, &mut self.home, &mut events);
        now(run).unwrap();
        assert_eq!(self.home.0.borrow().lost, [""; 0]);
    }

    fn world(&self) -> Ref<'_, World> {
        self.home.0.borrow()
    }

    fn change(&mut self, change: impl FnOnce(&mut World)) {
        change(&mut self.home.0.borrow_mut());
        self.settle();
    }

    fn does(&mut self, window: u32, what: Happening) {
        let real = |id: String| self.real(window, &id);
        let what = match what {
            Happening::RowPressed(list, key, item) => Happening::RowPressed(real(list), key, item),
            Happening::DroppedOn(id, row, what) => Happening::DroppedOn(real(id), row, what),
            Happening::FilesChosen(id, files) => Happening::FilesChosen(real(id), files),
            Happening::FormSent(id, values) => Happening::FormSent(real(id), values),
            Happening::RowsWanted(list, version, first, count) => {
                Happening::RowsWanted(real(list), version, first, count)
            }
            what => what,
        };
        self.home.0.borrow_mut().event(window, what);
        self.settle();
    }

    fn press(&mut self, id: &str) {
        let offers = |element: &Element| match &element.body {
            Body::Menu(menu) => menu.items.iter().any(|item| item.id == id),
            _ => element.id == id,
        };
        let there = self.world().open[&0].iter().any(offers);
        assert!(there, "no {id} on\n{}", self.words(0));
        self.does(0, Happening::Pressed(id.into()));
    }

    fn row(&mut self, list: &str, key: &str, item: &str) {
        let row = self
            .row_of(0, list, key)
            .unwrap_or_else(|| panic!("no row {key}"));
        let known = row.buttons.iter().any(|button| button.id == item)
            || matches!(self.body(0, "message-menu"), Body::Menu(menu)
                if menu.items.iter().any(|it| it.id == item));
        assert!(known, "no {item} at {row:#?}");
        self.does(
            0,
            Happening::RowPressed(list.into(), key.into(), item.into()),
        );
    }

    fn open_talk(&mut self, id: &str) {
        self.does(0, Happening::RowOpened("chats".into(), id.into()));
    }

    fn write(&mut self, words: &str) {
        self.does(0, Happening::Typed("text".into(), words.into()));
        let value = Entry::Text(words.into());
        let id = "text".into();
        self.does(
            0,
            Happening::FormSent("write".into(), vec![FormValue { id, value }]),
        );
    }

    fn has(&self, window: u32, id: &str) -> bool {
        let id = self.real(window, id);
        self.world().open[&window]
            .iter()
            .any(|element| element.id == id)
    }

    fn body(&self, window: u32, id: &str) -> Body {
        let id = self.real(window, id);
        let world = self.world();
        let found = world.open[&window].iter().find(|element| element.id == id);
        found.unwrap_or_else(|| panic!("no {id}")).body.clone()
    }

    fn rows_of(&self, window: u32, list: &str) -> Vec<Row> {
        let list = self.real(window, list);
        let world = self.world();
        world.held[&(window, list)].rows.values().cloned().collect()
    }

    fn row_of(&self, window: u32, list: &str, key: &str) -> Option<Row> {
        let rows = self.rows_of(window, list);
        rows.into_iter().find(|row| row.key == key)
    }

    fn draft(&self, window: u32) -> String {
        match self.body(window, "text") {
            Body::Field(field) => field.value,
            other => panic!("{other:?}"),
        }
    }

    /// Everything a person can read in this window now.
    fn words(&self, window: u32) -> String {
        let world = self.world();
        let mut words = format!("{:?}", world.open[&window]);
        for ((of, _), held) in &world.held {
            if *of == window {
                words.push_str(&format!("{:?}", held.rows));
            }
        }
        words
    }

    fn calls(&self, operation: &str) -> Vec<Value> {
        let world = self.world();
        let calls = world.calls.iter().filter(|(asked, _)| asked == operation);
        calls.map(|(_, params)| params.clone()).collect()
    }

    fn say(&mut self, operation: &str, answer: Value) {
        let mut world = self.home.0.borrow_mut();
        world
            .says
            .entry(operation.into())
            .or_default()
            .push_back(answer);
    }
}

fn file(grant: &str, name: &str, size: u64) -> FileRef {
    FileRef {
        grant: grant.into(),
        name: name.into(),
        size,
        media_type: "image/png".into(),
        may_change: false,
    }
}

fn chosen(files: Vec<FileRef>) -> Happening {
    Happening::FilesChosen("attach".into(), files)
}

#[test]
fn community_opens_when_it_is_chosen_and_nothing_is_read_before() {
    let mut test = Test::fresh(community());
    assert_eq!(test.calls("news")[0]["open"], json!([]));
    assert!(test.words(0).contains("Choose a chat from the list."));
    assert!(!test.has(0, "write") && !test.has(0, "more"));
    test.open_talk(SHARED);
    let rows = test.rows_of(0, "messages");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].cells[0][0].text, "hello");
    assert_eq!(rows[0].cells[1][0].text, "Ben");
    assert_eq!(rows[0].cells[2][0].when.unwrap().at_ms, 1_766_500_001_000);
    assert_eq!((rows[0].own, rows[1].own), (false, true));
    assert_eq!(test.rows_of(0, "chats").len(), 3);
    assert_eq!(test.rows_of(0, "people-list").len(), 2);
    assert!(test.has(0, "attach") && test.has(0, "write"));
    assert!(!test.has(0, "access"), "Community has no owner");
    // That it was opened is said once, and after that only that they look.
    let shown = |opened: bool| json!([{ "id": SHARED, "looks": true, "opened": opened }]);
    let news = test.calls("news").into_iter();
    let open = news.map(|news| news["open"].clone());
    let open: Vec<Value> = open.filter(|open| *open != json!([])).collect();
    assert_eq!(open[..], [shown(true), shown(false)]);
    for word in ["Internet", "network ", "Carrier", "DID"] {
        assert!(!test.words(0).contains(word), "{word}");
    }
}

#[test]
fn a_message_goes_out_once_and_leaves_the_field() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    test.press("keeps");
    assert!(test
        .words(0)
        .contains("the oldest in long conversations go first"));
    test.does(0, Happening::Left("keeps-card".into()));
    test.write("  on my way ");
    let sent = test.calls("send");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["conversation"], "direct:ben");
    assert_eq!(sent[0]["text"], "on my way");
    assert_eq!(sent[0]["again"], false);
    assert_eq!(test.draft(0), "");
    let rows = test.rows_of(0, "messages");
    assert_eq!(rows.last().unwrap().cells[0][0].text, "on my way");
    assert_eq!(rows.last().unwrap().badges[0].label, "Sending");
    test.write("   ");
    assert_eq!(test.calls("send").len(), 1, "nothing to send");
    // Back in Community, and the other conversation keeps what was not sent.
    test.does(0, Happening::Typed("text".into(), "half a".into()));
    test.open_talk(SHARED);
    assert_eq!(test.draft(0), "");
    test.open_talk("direct:ben");
    assert_eq!(test.draft(0), "half a");
}

#[test]
fn a_message_that_home_shows_leaves_the_field_before_its_answer() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    test.home.0.borrow_mut().send_waits = true;
    test.write("on my way");
    let request = test.calls("send")[0]["request"].clone();
    assert_eq!(
        test.draft(0),
        "on my way",
        "Home has not said that it has it"
    );
    // Home keeps the message and tells of it before it answers the send.
    test.change(|world| {
        world.field_at = Some(("m9".into(), None));
        let mut row = text(true, "on my way", 9);
        row["request"] = request;
        row["state"] = json!("arrived");
        world.messages.get_mut("direct:ben").unwrap().push(row);
    });
    let row = test.row_of(0, "messages", "m9").unwrap();
    assert_eq!(row.badges[0].label, "Arrived");
    let field = test.world().field_at.clone().unwrap().1;
    assert_eq!(
        field.as_deref(),
        Some(""),
        "the field is empty when the row comes"
    );
    test.does(0, Happening::Typed("text".into(), "and more".into()));
    test.change(|world| world.send_waits = false);
    assert_eq!(test.draft(0), "and more");
    assert_eq!(test.calls("send").len(), 1);
    assert!(
        !test.words(0).contains("On its way"),
        "the message stands in the list alone"
    );
}

#[test]
fn a_message_that_home_shows_stays_sent_when_its_answer_fails() {
    for code in ["timeout", "silent", "unavailable"] {
        let mut test = Test::of(community());
        test.open_talk("direct:ben");
        test.home.0.borrow_mut().send_waits = true;
        test.write("on my way");
        let request = test.calls("send")[0]["request"].clone();
        test.change(|world| {
            let mut row = text(true, "on my way", 9);
            row["request"] = request;
            row["state"] = json!("arrived");
            world.messages.get_mut("direct:ben").unwrap().push(row);
        });
        assert_eq!(test.draft(0), "");
        test.does(0, Happening::Typed("text".into(), "and more".into()));
        test.say("send", error(code, "no answer"));
        test.change(|world| world.send_waits = false);
        assert_eq!(test.draft(0), "and more", "{code}");
        assert!(!test.words(0).contains("could not be confirmed"), "{code}");
        assert!(!test.words(0).contains("On its way"), "{code}");
        assert_eq!(test.calls("send").len(), 1);
    }
}

/// Home shows the first message and its answer is lost: the second one goes,
/// and nothing of either comes back into the field.
#[test]
fn a_message_that_home_shows_lets_the_next_one_go_when_its_answer_fails() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    test.home.0.borrow_mut().send_waits = true;
    test.write("one");
    test.write("two");
    let request = test.calls("send")[0]["request"].clone();
    test.change(|world| {
        let mut row = text(true, "one", 9);
        row["request"] = request;
        row["state"] = json!("arrived");
        world.messages.get_mut("direct:ben").unwrap().push(row);
    });
    test.say("send", error("silent", "no answer"));
    test.change(|world| world.send_waits = false);
    let sent = test.calls("send");
    let words: Vec<_> = sent.iter().map(|send| &send["text"]).collect();
    assert_eq!(words, ["one", "two"]);
    assert_eq!(test.draft(0), "");
    assert!(!test.words(0).contains("could not be confirmed"));
}

#[test]
fn a_photo_that_home_shows_frees_the_field_before_its_answer() {
    let mut world = community();
    world.files.insert("g1".into(), vec![7; 20]);
    let mut test = Test::of(world);
    test.open_talk("direct:ben");
    test.does(0, chosen(vec![file("g1", "a.png", 20)]));
    test.home.0.borrow_mut().send_waits = true;
    let value = FormValue {
        id: "text".into(),
        value: Entry::Text("".into()),
    };
    test.does(0, Happening::FormSent("write".into(), vec![value]));
    let request = test.calls("send")[0]["request"].clone();
    assert!(test.program.chat.is_going(0, "direct:ben"));
    test.change(|world| {
        let mut row = text(true, "", 9);
        row["request"] = request;
        row["state"] = json!("arrived");
        world.messages.get_mut("direct:ben").unwrap().push(row);
    });
    assert!(
        !test.program.chat.is_going(0, "direct:ben"),
        "Home has the photo"
    );
}

#[test]
fn a_contacts_file_name_stays_beside_the_caption_and_a_receipt_shows_arrival() {
    let mut world = community();
    let rows = world.messages.get_mut("direct:ben").unwrap();
    let photo = |name: &str| {
        json!([{ "attachment_id": name.replace('.', "-"), "file_name": name, "is_image": true,
            "mime_type": "image/jpeg", "size_bytes": 20 }])
    };
    rows[0]["files"] = photo("beach.jpg");
    let mut sent = text(true, "Yes", 4);
    sent["state"] = json!("arrived");
    rows.push(sent);
    let mut waiting = text(true, "With the photo", 5);
    waiting["files"] = photo("beach.jpg");
    waiting["state"] = json!("expired");
    waiting["request"] = json!("photo");
    rows.push(waiting);
    let mut pending = text(true, "Another photo", 6);
    pending["files"] = photo("park.jpg");
    pending["state"] = json!("pending");
    pending["request"] = json!("second-photo");
    rows.push(pending);
    for name in ["beach-jpg", "park-jpg"] {
        world.files.insert(name.into(), vec![9; 20]);
    }
    let mut test = Test::of(world);
    test.open_talk("direct:ben");
    let rows = test.rows_of(0, "messages");
    assert_eq!(rows[0].cells[0][0].text, "are you there?");
    assert!(rows[0].cells[0]
        .iter()
        .any(|span| span.text.contains("beach.jpg")));
    assert_eq!(rows[1].badges[0].label, "Arrived");
    let sends = |row: &Row| {
        row.buttons
            .iter()
            .any(|it| ["again", "retry"].contains(&&*it.id))
    };
    assert!(
        !sends(&rows[2]),
        "sending only the caption would lose the photo"
    );
    assert_eq!(rows[3].buttons[0].id, "retry");
}

#[test]
fn confirming_another_send_keeps_the_first_request_for_retry() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    test.press("window");
    test.say("send", error("timeout", "x"));
    test.write("first");
    let value = FormValue {
        id: "text".into(),
        value: Entry::Text("second".into()),
    };
    test.does(1, Happening::FormSent("write".into(), vec![value]));
    assert_eq!(test.draft(1), "");
    assert_eq!(test.draft(0), "first");
    test.write("first");
    test.write("first");
    let sent = test.calls("send");
    assert_eq!(sent.len(), 4);
    assert_ne!(sent[0]["request"], sent[1]["request"]);
    assert_eq!(sent[0]["request"], sent[2]["request"]);
    assert_ne!(sent[0]["request"], sent[3]["request"]);
}

#[test]
fn sending_clears_only_the_draft_that_was_submitted() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    test.press("window");
    test.does(1, Happening::Typed("text".into(), "OK".into()));
    test.write("OK");
    assert_eq!(test.draft(0), "");
    assert_eq!(test.draft(1), "OK");

    // Edit back to the same words before Home answers.
    let chat = &mut test.program.chat;
    let event = |what| words::Event {
        window: 0,
        press: Some(1),
        what,
    };
    let value = FormValue {
        id: "text".into(),
        value: Entry::Text("yes".into()),
    };
    let form = chat.write_id("direct:ben");
    chat.hear(event(Happening::FormSent(form, vec![value])));
    let send = chat.take_acts().into_iter().find_map(|act| match act {
        crate::chat::Act::Ask {
            what,
            operation: "send",
            ..
        } => Some(what),
        _ => None,
    });
    chat.hear(event(Happening::Typed("text".into(), "".into())));
    chat.hear(event(Happening::Typed("text".into(), "yes".into())));
    chat.answered(send.unwrap(), Ok(json!({})));
    assert_eq!(chat.windows[&0].draft(), "yes");
}

#[test]
fn every_no_to_a_message_keeps_its_text_and_says_why() {
    for (code, said, shown) in [
        ("busy", "Slow down. Try again in 5 seconds.", "Slow down."),
        (
            "refused",
            "Create your Profile first.",
            "Create your Profile first.",
        ),
        ("unavailable", "x", "could not be confirmed"),
        ("gone", "x", "no longer available"),
    ] {
        let mut test = Test::of(community());
        test.say("send", error(code, said));
        test.write("hello all");
        assert_eq!(test.draft(0), "hello all", "{code}");
        assert!(test.words(0).contains(shown), "{code}: {}", test.words(0));
        test.write("hello all");
        let sent = test.calls("send");
        let same = sent[0]["request"] == sent[1]["request"];
        assert_eq!(same, code == "unavailable", "{code}");
        assert_eq!(test.draft(0), "");
    }
    let mut test = Test::of(community());
    test.say("send", error("denied", "this app was not opened from Home"));
    test.write("hello");
    assert!(test.words(0).contains(crate::chat::OVER));
    assert!(!test.has(0, "write"));
}

#[test]
fn a_text_that_is_too_long_stays_and_is_not_sent() {
    let mut test = Test::of(community());
    test.write(&"ä".repeat(2_001));
    assert!(test.words(0).contains("at most 2,000 characters"));
    assert!(test.calls("send").is_empty());
    test.write(&"ä".repeat(2_000));
    assert_eq!(test.calls("send").len(), 1);
    test.open_talk("direct:ben");
    test.write(&"x".repeat(8 * 1024 + 1));
    assert_eq!(test.calls("send").len(), 1);
    assert!(test.words(0).contains("Send it in parts."));
}

/// Somebody was away for days: Home goes on trying and says so, the person
/// tries again themselves, and after that sends it once more as a new message.
#[test]
fn a_message_to_somebody_who_is_away_says_how_it_stands() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.write("see you");
    let key = test.rows_of(0, "messages")[0].key.clone();
    let note = |test: &Test| format!("{:?}", test.row_of(0, "messages", &key).unwrap());
    assert!(
        !note(&test).contains("unconfirmed"),
        "not in the first minute"
    );
    test.change(|world| world.messages.get_mut("direct:ann").unwrap()[0]["long"] = json!(true));
    assert!(note(&test).contains("keeps trying while it is on, until it arrives"));
    test.change(|world| {
        let row = &mut world.messages.get_mut("direct:ann").unwrap()[0];
        row["issue"] = json!("peer_unreachable");
    });
    assert!(
        note(&test).contains("Check that both Homes are on"),
        "{}",
        note(&test)
    );
    // Home sends nothing while it cannot read what the person deleted. That is said
    // at once, with what helps, and a press here would change nothing.
    let mut stopped = Test::of(community());
    stopped.open_talk("direct:ann");
    stopped.write("see you");
    let waits = stopped.rows_of(0, "messages")[0].key.clone();
    stopped.change(|world| {
        let row = &mut world.messages.get_mut("direct:ann").unwrap()[0];
        row["issue"] = json!("chat_notes_unreadable");
    });
    let said = note(&stopped);
    assert!(
        said.contains("Not sent yet.") && said.contains("Restart ElastOS"),
        "{said}"
    );
    assert!(
        !said.contains("Retry") && !said.contains("keeps trying"),
        "{said}"
    );
    assert_eq!(waits, key);
    test.row("messages", &key, "retry");
    let sent = test.calls("send");
    assert_eq!(sent[1]["again"], true);
    assert_eq!(sent[1]["request"], sent[0]["request"]);
    assert!(note(&test).contains("Tried again "));
    assert!(note(&test).contains("at_ms: 1766600100000"), "and when");

    test.say("send", error("retry_expired", "x"));
    test.row("messages", &key, "retry");
    assert!(note(&test).contains("The 24-hour delivery window ended."));
    test.say("send", error("unavailable", "x"));
    test.row("messages", &key, "again");
    test.row("messages", &key, "again");
    let sent = test.calls("send");
    assert_eq!(sent.len(), 5);
    assert_eq!(
        (&sent[3]["again"], &sent[3]["text"]),
        (&json!(false), &json!("see you"))
    );
    assert_ne!(sent[3]["request"], sent[0]["request"], "a new message");
    assert_eq!(sent[3]["request"], sent[4]["request"], "and one of it");
    // Home says it itself after a restart of this app.
    test.change(|world| {
        world.messages.get_mut("direct:ann").unwrap()[0]["state"] = json!("expired");
    });
    assert!(note(&test).contains("Send again creates a new message."));
}

#[test]
fn a_removed_contact_keeps_the_messages_and_gets_none() {
    let mut world = community();
    world.chats[2]["removed"] = json!(true);
    world.messages.get_mut("direct:ben").unwrap().push(json!({
        "key": "old", "own": true, "text": "x", "at": 1, "request": "r", "state": "pending",
    }));
    let mut test = Test::of(world);
    test.open_talk("direct:ben");
    assert_eq!(test.rows_of(0, "messages").len(), 2);
    assert!(test
        .words(0)
        .contains("You are no longer connected. Their messages stay here."));
    let Body::Form(form) = test.body(0, "write") else {
        panic!("no form")
    };
    assert!(!form.enabled && !test.has(0, "tools"));
    let old = test.row_of(0, "messages", "old").unwrap();
    assert!(old.buttons.is_empty());
    assert_eq!(old.badges[0].label, "Expired");

    test.change(|world| {
        let rows = world.messages.get_mut("direct:ben").unwrap();
        rows.last_mut().unwrap()["state"] = json!("expired");
    });
    let expired = test.row_of(0, "messages", "old").unwrap();
    assert!(expired.buttons.is_empty());
    assert_eq!(expired.badges[0].label, "Expired");
    assert!(!test.words(0).contains("24-hour"));
    assert!(!test.words(0).contains("Send again"));
}

/// A contact with a new key is not called removed, and the way out is named.
#[test]
fn a_contact_with_a_new_key_is_sent_to_people() {
    let mut world = community();
    world.chats[2]["removed"] = json!(true);
    world.chats[2]["on_hold"] = json!(true);
    world.messages.get_mut("direct:ben").unwrap().push(json!({
        "key": "held", "own": true, "text": "x", "at": 1, "request": "r",
        "state": "pending", "home_delivers": true,
    }));
    let mut test = Test::of(world);
    test.open_talk("direct:ben");
    let words = test.words(0);
    assert!(words.contains("They have a new key. Confirm it in People first."));
    assert!(words.contains("New key: confirm it in People"));
    let held = test.row_of(0, "messages", "held").unwrap();
    assert_eq!(held.badges[0].label, "Not there yet");
    assert!(held.buttons.is_empty());
    assert!(!words.contains("Removed contact") && !words.contains("no longer connected"));
    let Body::Form(form) = test.body(0, "write") else {
        panic!("no form")
    };
    assert!(!form.enabled);
}

#[test]
fn a_file_from_library_is_posted_after_one_question() {
    let mut test = Test::of(community());
    test.say(
        "file_look",
        ok(json!({ "name": "notes.txt", "size": 4, "revision": "r1" })),
    );
    test.does(
        0,
        chosen(vec![file("g1", "notes.txt", 4), file("g2", "b", 5)]),
    );
    assert_eq!(
        test.calls("file_look"),
        [json!({ "file": { "object": "localhost://picker/given/g1" } })]
    );
    assert!(test.words(0).contains("one file at a time"));
    let Body::Dialog(dialog) = test.body(0, "post") else {
        panic!("no question")
    };
    assert_eq!(dialog.title, "Post \"notes.txt\" in Community?");
    assert!(!test.has(0, "post-keeps"), "it is in Library already");
    let link = json!({ "link": LINK, "folder": "localhost://Users/me/Documents" });
    test.say("file_post", ok(link));
    test.does(0, Happening::Confirmed("post".into()));
    let posts = test.calls("file_post");
    assert_eq!(posts.len(), 1);
    assert_eq!(
        (&posts[0]["file"], &posts[0]["revision"]),
        (
            &json!({ "object": "localhost://picker/given/g1" }),
            &json!("r1")
        )
    );
    assert!(test.words(0).contains("Posted in Community"));
    test.press("post-library");
    let opened = test.world().opened.clone();
    assert_eq!(
        opened,
        [(
            "library".into(),
            json!({ "uri": "localhost://Users/me/Documents" })
        )]
    );
    test.press("post-close");
    assert!(!test.has(0, "post-panel"));
    test.does(0, chosen(vec![file("g1", "notes.txt", 4)]));
    test.does(0, Happening::Left("post".into()));
    assert_eq!(test.calls("file_post").len(), 1, "a no is a no");
}

#[test]
fn a_file_from_the_device_goes_to_library_first_and_is_brought_once() {
    let mut world = community();
    let bytes: Vec<u8> = (0..2_500_u32).map(|at| (at % 251) as u8).collect();
    world.files.insert("g1".into(), bytes.clone());
    let mut test = Test::of(world);
    test.say(
        "file_look",
        error("denied", "the person did not choose this file"),
    );
    let dropped = Dropped::Files(vec![file("g1", "cat.png", 2_500)]);
    test.does(0, Happening::DroppedOn("messages".into(), None, dropped));
    assert!(test.has(0, "post-keeps"));
    let mut failed = error("post_failed", "x");
    failed["data"] = json!({ "link": LINK, "folder": "f", "busy": true });
    test.say("file_post", failed);
    test.does(0, Happening::Confirmed("post".into()));
    assert_eq!(test.world().uploads.values().next().unwrap(), &bytes);
    assert!(
        test.words(0).contains("Community is busy."),
        "{}",
        test.words(0)
    );
    test.press("post-retry");
    let posts = test.calls("file_post");
    assert_eq!(posts[0], posts[1], "the same request, so it is posted once");
    let upload = test.world().uploads.keys().next().unwrap().clone();
    assert_eq!(posts[0]["file"], json!({ "upload": upload }));
    assert_eq!(test.calls("file_start").len(), 1);
}

#[test]
fn every_outcome_of_a_post_says_what_happened() {
    for (code, reason, words) in [
        ("empty_file", "", "Empty files can't be shared."),
        ("too_large", "", "too large to share"),
        ("stale_revision", "", "This file changed. Choose it again."),
        ("unsupported", "folder", "Folders can't be posted."),
        (
            "unsupported",
            "protected",
            "Protected files can't be posted.",
        ),
        ("changed_since_publish", "", "Stop sharing it in Library"),
        ("withdrawn", "", "so it was not posted"),
        ("request_id_reused", "", "Attach the file again."),
        ("rate_limited", "", "Community is busy."),
        ("library_error", "", "Words of Home."),
    ] {
        let mut test = Test::of(community());
        test.does(0, chosen(vec![file("g1", "a", 4)]));
        let mut answer = error(code, "Words of Home.");
        answer["reason"] = json!(reason);
        answer["data"] = json!({});
        test.say("file_post", answer);
        test.does(0, Happening::Confirmed("post".into()));
        assert!(test.words(0).contains(words), "{code}: {}", test.words(0));
        assert!(!test.has(0, "post-retry"));
    }
    // The answer was lost: the same request again, and what "withdrawn" means then.
    let mut test = Test::of(community());
    test.does(0, chosen(vec![file("g1", "a", 4)]));
    test.say("file_post", error("timeout", "x"));
    test.does(0, Happening::Confirmed("post".into()));
    assert!(test.words(0).contains("Couldn't confirm the post."));
    let mut stopped = error("withdrawn", "x");
    stopped["data"] = json!({});
    test.say("file_post", stopped);
    test.press("post-retry");
    assert!(test
        .words(0)
        .contains("Check Community to see whether it was posted."));
}

#[test]
fn files_that_cannot_go_are_refused_before_anything_moves() {
    let mut test = Test::of(community());
    for (size, words) in [(0, "Empty files"), (8 * 1024 * 1024 + 1, "8 MB or less")] {
        test.does(0, chosen(vec![file("g1", "a", size)]));
        assert!(test.words(0).contains(words));
    }
    test.does(
        0,
        Happening::FilesRefused("attach".into(), "The file is gone.".into()),
    );
    assert!(test.words(0).contains("The file is gone."));
    // The picker was open when the way to Community was lost.
    let button = test.real(0, "attach");
    test.change(|world| world.state = "reconnecting".into());
    assert!(!test.has(0, "attach"));
    let late = Happening::FilesChosen(button, vec![file("g1", "a", 5)]);
    test.does(0, late);
    assert!(test.words(0).contains("Not connected."));
    assert!(test.calls("file_look").is_empty() && test.calls("file_start").is_empty());
}

#[test]
fn the_room_of_a_home_takes_files_shows_pictures_and_saves_them() {
    let mut world = room();
    let bytes: Vec<u8> = (0..3_333_u32).map(|at| (at % 199) as u8).collect();
    world.files.insert("g1".into(), bytes.clone());
    world.files.insert("f1".into(), bytes.clone());
    let picture = json!({
        "attachment_id": "f1", "file_name": "cat.png", "mime_type": "image/png",
        "size_bytes": 3_333, "is_image": true, "is_audio": false, "is_video": false,
    });
    let mut row = text(false, "", 3);
    row["attachment"] = picture;
    row["kind"] = json!("attachment");
    world.messages.get_mut(SHARED).unwrap().push(row);
    let mut test = Test::of(world);
    let shown = test.row_of(0, "messages", "m3").unwrap();
    assert!(shown.picture.is_some(), "{shown:?}");
    assert_eq!(shown.picture_alt, "cat.png");
    assert_eq!(test.world().pictures["f1"], bytes);

    test.row("messages", "m3", "save");
    let saved = test.world().saves.values().next().unwrap().clone();
    assert_eq!((saved.0.target, &saved.1), (Target::Device, &bytes));
    assert!(test.words(0).contains("Saved cat.png."));
    test.row("messages", "m3", "keep");
    let last = test.world().saves.values().last().unwrap().0.clone();
    assert_eq!(last.target, Target::Library);

    test.does(0, chosen(vec![file("g1", "dog.png", 3_333)]));
    let sent = test.calls("file_send");
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(test
        .world()
        .uploads
        .contains_key(sent[0]["upload"].as_str().unwrap()));
    assert_eq!(test.world().uploads.values().next().unwrap(), &bytes);
    assert!(!test.has(0, "bringing"));
    test.does(0, chosen(vec![file("gone", "dog.png", 3_333)]));
    assert!(test.words(0).contains("The file is gone."));
}

/// A file goes in parts, and between two of them Chat hears the person.
#[test]
fn a_file_or_picture_on_its_way_keeps_nobody_waiting() {
    let with_picture = || {
        let mut world = room();
        world.files.insert("g1".into(), vec![7; 9_000]);
        world.files.insert("f1".into(), vec![7; 9_000]);
        let mut row = text(false, "", 3);
        row["attachment"] = json!({
            "attachment_id": "f1", "file_name": "cat.png", "mime_type": "image/png",
            "size_bytes": 9_000, "is_image": true,
        });
        world.messages.insert("direct:ben".into(), vec![row]);
        Test::of(world)
    };
    let mut test = with_picture();
    let stops = |id: &str| Happening::Left(id.into());
    test.home.0.borrow_mut().at_the_second = Some(("file_part", stops("bringing")));
    test.does(0, chosen(vec![file("g1", "dog.png", 9_000)]));
    assert_eq!(test.calls("file_part").len(), 2);
    assert!(test.words(0).contains("dog.png was not sent."));
    assert!(test.calls("file_send").is_empty());

    // The picture goes on, and the other conversation is there before its end.
    let away = Happening::RowOpened("chats".into(), "direct:ann".into());
    test.home.0.borrow_mut().at_the_second = Some(("file_read", away));
    test.open_talk("direct:ben");
    let world = test.world();
    let opened = world.calls.iter().position(|(operation, params)| {
        operation == "news" && params["open"][0]["id"] == "direct:ann"
    });
    let last = world
        .calls
        .iter()
        .rposition(|(asked, _)| asked == "file_read");
    assert!(opened.unwrap() < last.unwrap());
    assert_eq!(world.pictures["f1"].len(), 9_000);
    drop(world);

    let mut test = with_picture();
    test.open_talk("direct:ben");
    test.home.0.borrow_mut().calls.clear();
    test.home.0.borrow_mut().at_the_second = Some(("file_read", stops("saving")));
    test.row("messages", "m3", "save");
    assert_eq!(test.calls("file_read").len(), 2);
    assert!(test.world().saves.is_empty());
    assert!(test.words(0).contains("The file was not saved."));
}

/// The pause of a save that was stopped asks nothing for the next one.
#[test]
fn a_save_that_was_stopped_leaves_the_next_one_alone() {
    use crate::chat::{Act, What};
    let mut world = room();
    world.files.insert("f1".into(), vec![7; 1_500]);
    let mut row = text(false, "", 3);
    row["attachment"] = json!({
        "attachment_id": "f1", "file_name": "a.txt", "mime_type": "text/plain", "size_bytes": 1_500,
    });
    world.messages.get_mut(SHARED).unwrap().push(row);
    let mut test = Test::of(world);
    let list = test.real(0, "messages");
    let chat = &mut test.program.chat;
    let parts = |chat: &mut crate::chat::Chat| {
        let acts = chat.take_acts().into_iter();
        let parts = acts.filter_map(|act| match act {
            Act::Ask {
                what: what @ What::SavePart(_),
                ..
            } => Some(what),
            _ => None,
        });
        parts.collect::<Vec<_>>()
    };
    let hear = |chat: &mut crate::chat::Chat, what| {
        chat.hear(words::Event {
            window: 0,
            press: Some(1),
            what,
        });
    };
    let save = || Happening::RowPressed(list.clone(), "m3".into(), "save".into());
    hear(chat, save());
    chat.save_started(Ok(1));
    let first = parts(chat).pop().unwrap();
    let busy = crate::facts::No {
        code: "busy".into(),
        ..crate::facts::No::silent()
    };
    chat.answered(first, Err(busy));
    hear(chat, Happening::Left("saving".into()));
    hear(chat, save());
    chat.save_started(Ok(2));
    assert_eq!(parts(chat).len(), 1);
    chat.waited(60_000);
    assert_eq!(parts(chat), [], "the pause was for the other save");
}

#[test]
fn a_long_room_loads_only_the_pictures_that_fit_and_scrolls_back() {
    use crate::chat::{Act, Chat, What};
    use crate::facts::{Attached, Message, Parts};
    use crate::list::List;

    let mut chat = Chat::new();
    chat.open_talk(0, SHARED.into());
    let mut list = List::new(1);
    let parts = Parts {
        total: 64,
        in_block: 8,
        blocks: vec!["a".into(); 8],
    };
    list.news(parts, || 2);
    for block in 0..8 {
        let rows = (block * 8..block * 8 + 8)
            .map(|at| Message {
                key: format!("m{at}"),
                file: Some(Attached {
                    id: format!("f{at}"),
                    media_type: "image/png".into(),
                    size: 1,
                    picture: true,
                    ..Attached::default()
                }),
                ..Message::default()
            })
            .collect();
        list.came(block, "a".into(), rows, || 2);
    }
    chat.talks.insert(SHARED.into(), list);
    chat.window_opened(1, SHARED.into());
    let mut read = |window, first, count| {
        chat.wanted(window, "messages", first, count);
        let mut files = Vec::new();
        for _ in 0..=64 {
            chat.load_a_picture();
            let next = chat.take_acts().into_iter().find_map(|act| match act {
                Act::Ask {
                    what: What::Picture,
                    params,
                    ..
                } => Some(params["file"].clone()),
                _ => None,
            });
            let Some(file) = next else { return files };
            files.push(file);
            chat.answered(What::Picture, Ok(json!({ "size": 1, "data": "AQ==" })));
        }
        panic!("the same pictures are loading again");
    };
    assert_eq!(read(0, 0, 64).len(), 60);
    assert!(read(1, 60, 4).is_empty());
    assert_eq!(
        read(0, 58, 2),
        [json!("f60"), json!("f61"), json!("f62"), json!("f63")]
    );
    // Home gets the whole block of a row, and never asks for its others.
    assert_eq!(
        read(0, 0, 1),
        [json!("f0"), json!("f1"), json!("f2"), json!("f3")]
    );
}

#[test]
fn who_goes_to_another_conversation_and_back_at_once_finds_all_messages() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    assert_eq!(test.rows_of(0, "messages").len(), 1);
    // Both presses reach Chat before Home could say what is in the first one.
    for talk in [SHARED, "direct:ben"] {
        let opens = Happening::RowOpened("chats".into(), talk.into());
        test.home.0.borrow_mut().event(0, opens);
    }
    test.settle();
    assert_eq!(test.rows_of(0, "messages").len(), 1, "{}", test.words(0));
    // Once it is all there, Home is asked again only for what is new.
    let asked = test.calls("news");
    assert!(!asked.last().unwrap()["seen"].is_null(), "{asked:?}");
}

#[test]
fn a_picture_that_comes_while_a_person_looks_is_shown_without_another_question() {
    use crate::chat::{Act, Chat, What};
    use crate::facts::{Attached, Message, Parts};
    use crate::list::List;

    let row = |at: u32| Message {
        key: format!("m{at}"),
        file: Some(Attached {
            id: format!("f{at}"),
            media_type: "image/png".into(),
            size: 1,
            picture: true,
            ..Attached::default()
        }),
        ..Message::default()
    };
    let block = |chat: &mut Chat, total: u32, block: u32| {
        let list = chat.talks.get_mut(SHARED).unwrap();
        let blocks: Vec<String> = (0..total.div_ceil(4))
            .map(|at| format!("{at}-{}", total.min(at * 4 + 4)))
            .collect();
        let mark = blocks[block as usize].clone();
        let parts = Parts {
            total,
            in_block: 4,
            blocks,
        };
        list.news(parts, || 2);
        let rows = (block * 4..total.min(block * 4 + 4)).map(row).collect();
        list.came(block, mark, rows, || 2);
    };
    let one = |chat: &mut Chat| {
        chat.load_a_picture();
        chat.take_acts().into_iter().find_map(|act| match act {
            Act::Ask {
                what: What::Picture,
                params,
                ..
            } => Some(params["file"].clone()),
            _ => None,
        })
    };
    let mut chat = Chat::new();
    chat.open_talk(0, SHARED.into());
    chat.take_acts();
    chat.talks.insert(SHARED.into(), List::new(1));
    block(&mut chat, 2, 0);
    // Home asked for the two rows that it knew. The third one came meanwhile
    // and goes to Home with them, so Home never asks for it.
    chat.wanted(0, "messages", 0, 2);
    block(&mut chat, 3, 0);
    for at in 0..3 {
        assert_eq!(one(&mut chat), Some(json!(format!("f{at}"))));
        if at < 2 {
            chat.answered(What::Picture, Ok(json!({ "size": 1, "data": "AQ==" })));
        }
    }
    // While that one is under way two more come, and Home asks only for the
    // block that it does not have. Nothing that is in view is left out.
    block(&mut chat, 5, 0);
    block(&mut chat, 5, 1);
    chat.wanted(0, "messages", 4, 1);
    for at in 2..5 {
        chat.answered(What::Picture, Ok(json!({ "size": 1, "data": "AQ==" })));
        let next = (at < 4).then(|| json!(format!("f{}", at + 1)));
        assert_eq!(one(&mut chat), next);
    }
}

#[test]
fn a_picture_that_home_does_not_take_stays_a_file() {
    let mut world = room();
    world.refuse_pictures = true;
    world.files.insert("f1".into(), vec![1; 10]);
    let mut row = text(false, "", 3);
    row["attachment"] = json!({
        "attachment_id": "f1", "file_name": "a.png", "mime_type": "image/png", "size_bytes": 10,
        "is_image": true, "is_audio": false, "is_video": false,
    });
    world.messages.get_mut(SHARED).unwrap().push(row);
    let mut test = Test::of(world);
    let shown = test.row_of(0, "messages", "m3").unwrap();
    assert!(shown.picture.is_none() && shown.buttons.len() == 3);
    let reads = test.calls("file_read").len();
    test.does(0, Happening::WindowHidden);
    test.does(0, Happening::WindowShown(WindowWidth::Wide));
    assert_eq!(
        test.calls("file_read").len(),
        reads,
        "it is not fetched for ever"
    );
}

#[test]
fn a_shared_file_is_looked_at_fetched_and_opened_in_library() {
    let mut world = community();
    let post = format!("report.pdf · 1.0 MB · {LINK}");
    world
        .messages
        .get_mut(SHARED)
        .unwrap()
        .push(text(false, &post, 7));
    let mut test = Test::of(world);
    let row = test.row_of(0, "messages", "m7").unwrap();
    assert_eq!(row.cells[0][0].text, "report.pdf · 1.0 MB");
    test.say(
        "shared_look",
        ok(json!({ "state": "available", "look": "c1", "size": 1_000_000, "sender": "Ben", "cid": "bafy" })),
    );
    test.row("messages", "m7", "lead-0");
    let looks = test.calls("shared_look");
    assert_eq!(
        looks[0],
        json!({ "conversation": "network-community", "message": "msg7", "link": LINK })
    );
    assert!(test.words(0).contains("Get this file from Ben?"));
    test.say("shared_get", ok(json!({ "state": "local" })));
    test.does(0, Happening::Confirmed("shared".into()));
    assert_eq!(test.calls("shared_get"), [json!({ "look": "c1" })]);
    // It came at once, so the press that asked for it opens it too.
    let start = json!({ "cid": "bafy", "size": "1000000", "name": "report.pdf" });
    assert_eq!(test.world().opened, [("library".into(), start)]);
    assert!(!test.has(0, "shared"));
}

#[test]
fn every_answer_about_a_shared_file_has_its_words() {
    for (state, words, again) in [
        ("sender_offline", "Ben is offline. Try again later.", true),
        ("not_contact", "Add Ben as a contact", false),
        ("not_here", "isn't on your Home", false),
        ("not_shared", "Ben no longer shares", false),
        ("too_large", "too large to get", false),
        ("mismatch", "Home discarded it", false),
        ("timeout", "This took too long", true),
    ] {
        let mut world = community();
        world
            .messages
            .get_mut(SHARED)
            .unwrap()
            .push(text(false, LINK, 7));
        let mut test = Test::of(world);
        test.say(
            "shared_look",
            ok(json!({ "state": state, "sender": "Ben", "cid": "bafy" })),
        );
        test.row("messages", "m7", "lead-0");
        assert!(test.words(0).contains(words), "{state}: {}", test.words(0));
        let Body::Dialog(dialog) = test.body(0, "shared") else {
            panic!("no card")
        };
        assert_eq!(!dialog.confirm.is_empty(), again, "{state}");
        test.does(0, Happening::Left("shared".into()));
        assert!(!test.has(0, "shared"));
    }
    let mut world = community();
    world
        .messages
        .get_mut(SHARED)
        .unwrap()
        .push(text(true, LINK, 7));
    let mut test = Test::of(world);
    test.say("shared_look", error("unavailable", "x"));
    test.row("messages", "m7", "lead-0");
    let own = test.calls("shared_look")[0].clone();
    assert_eq!(
        (&own["conversation"], &own["message"]),
        (&Value::Null, &Value::Null)
    );
    assert!(test.words(0).contains("Home could not check this file."));
}

#[test]
fn a_person_in_community_can_be_added_written_to_and_copied() {
    let mut test = Test::of(community());
    test.row("messages", "m1", "who-wrote");
    assert!(test.words(0).contains("In Community"));
    test.say("person_id", ok(json!({ "id": "did:key:z6Mk" })));
    test.press("copy-id");
    assert_eq!(test.world().copied, ["did:key:z6Mk"]);
    // Home's page says when the clipboard has it.
    assert!(!test.words(0).contains("copied."));
    let done = json!({ "status": "requested", "message": "Request sent to Ben." });
    test.say("add_contact", ok(done));
    test.does(0, Happening::Confirmed("person".into()));
    assert_eq!(
        test.calls("add_contact"),
        [json!({ "person": "contact:ben" })]
    );
    assert!(test.words(0).contains("Request sent to Ben."));
    let Body::Dialog(card) = test.body(0, "person") else {
        panic!("no card")
    };
    assert_eq!((card.confirm.as_str(), card.enabled), ("", true));

    test.change(|world| {
        world.people[1]["relationship"] = json!("contact");
        world.people[1]["chat"] = json!("direct:ben");
        world.people[1]["can_add"] = json!(false);
    });
    test.does(0, Happening::PageShown("pages".into(), "people".into()));
    test.does(
        0,
        Happening::RowOpened("people-list".into(), "contact:ben".into()),
    );
    test.does(0, Happening::Confirmed("person".into()));
    assert!(
        test.words(0).contains("are you there?"),
        "their conversation is open"
    );
    test.change(|world| world.people[1]["relationship"] = json!("pending"));
    test.open_talk(SHARED);
    test.does(
        0,
        Happening::RowOpened("people-list".into(), "contact:ben".into()),
    );
    test.does(0, Happening::Confirmed("person".into()));
    assert_eq!(test.world().opened, [("inbox".into(), json!({}))]);
}

#[test]
fn the_owner_of_a_room_settles_who_comes_in() {
    let mut world = room();
    let access = world.access.as_mut().unwrap();
    access["door"] = json!(true);
    access["link"] = json!("https://home.example/apps/chat-room/");
    access["waiting"] = json!([{ "id": "r1", "name": "Ann", "device": "Phone", "at": 5 }]);
    access["guests"] = json!([{ "id": "s1", "name": "Ben", "device": "", "since": 5 }]);
    access["invites"] = json!([{ "id": "i1", "ends": 9 }]);
    let mut test = Test::of(world);
    test.does(0, Happening::PageShown("pages".into(), "access".into()));
    let Body::Page(tab) = test.body(0, "access") else {
        panic!("no page")
    };
    assert_eq!(tab.badge.unwrap().label, "1 waiting");
    assert!(test
        .words(0)
        .contains("https://home.example/apps/chat-room/"));
    test.row("waiting", "r1", "answer");
    let start = json!({ "notification_id": "room-access-request:r1" });
    assert_eq!(
        test.world().opened,
        [("inbox".into(), start)],
        "a yes is given in Inbox"
    );
    test.row("waiting", "r1", "refuse");
    assert_eq!(test.calls("refuse_guest"), [json!({ "request": "r1" })]);
    test.row("guests", "s1", "remove");
    assert!(test.words(0).contains("Remove Ben?"));
    assert!(test.calls("remove_guest").is_empty(), "asked first");
    test.does(0, Happening::Confirmed("remove-guest".into()));
    assert_eq!(test.calls("remove_guest"), [json!({ "session": "s1" })]);
    test.row("invites", "i1", "cancel");
    assert_eq!(test.calls("cancel_invite"), [json!({ "invite": "i1" })]);
    test.does(0, Happening::Toggled("members-host".into(), false));
    let policy = json!({ "guests": true, "members": true, "hosts": false });
    assert_eq!(test.calls("access_change"), [policy]);
    let Body::Button(copy) = test.body(0, "guest-link-copy") else {
        panic!("no guest link")
    };
    assert_eq!(copy.copies.unwrap(), "https://home.example/apps/chat-room/");
    assert!(!test.has(0, "join-copy"));
    assert!(test.calls("access_link").is_empty());
    test.say(
        "web_door",
        error("refused", "Only an admin of this Home can change this."),
    );
    test.does(0, Happening::Toggled("web-door".into(), false));
    assert_eq!(test.calls("web_door"), [json!({ "open": false })]);
    assert!(test.words(0).contains("Only an admin of this Home"));
    let Body::Toggle(door) = test.body(0, "web-door") else {
        panic!("no door")
    };
    assert!(door.on, "it shows what Home has");
}

/// A join link that nobody can claim is not offered.
#[test]
fn chat_does_not_offer_a_join_link_that_cannot_be_claimed() {
    let mut world = room();
    world.access.as_mut().unwrap()["door"] = json!(true);
    let mut test = Test::of(world);
    test.does(0, Happening::PageShown("pages".into(), "access".into()));
    assert!(
        !test.has(0, "join-link"),
        "Chat offers a join link whose claim and join routes refuse"
    );
}

#[test]
fn the_post_panel_stays_with_the_window_that_chose_the_file() {
    let mut test = Test::of(community());
    test.press("window");
    test.does(1, chosen(vec![file("g1", "a", 4)]));
    test.say("file_post", error("timeout", "x"));
    test.does(1, Happening::Confirmed("post".into()));
    assert!(test.has(1, "post-retry"));
    assert!(!test.has(0, "post-panel"));
    test.does(1, Happening::WindowClosed);
    assert!(test.has(0, "post-retry"));
}

#[test]
fn opening_an_existing_chat_names_its_window_to_home() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    test.press("window");
    test.open_talk(SHARED);
    let notice = Event::Started(br#"{"conversation_id":"direct:ben"}"#.to_vec());
    test.change(|world| world.queue.push_back(notice));
    assert_eq!(test.world().front_window, Some(1));
    assert_eq!(test.world().front_talk, Some(vec!["direct:ben".into()]));
    assert_eq!(test.rows_of(0, "messages")[0].cells[0][0].text, "hello");
    let notice = Event::Started(br#"{"conversation_id":"community"}"#.to_vec());
    test.change(|world| world.queue.push_back(notice));
    assert_eq!(test.world().front_window, Some(0));
    assert_eq!(test.world().front_talk, Some(vec![SHARED.into()]));
}

#[test]
fn the_newest_window_has_the_conversation_and_the_older_one_says_so() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    test.does(0, Happening::Typed("text".into(), "half a line".into()));
    assert!(!test.has(0, "newer"));
    test.press("window");
    assert!(test.has(0, "newer") && !test.has(1, "newer"));
    assert_eq!(test.draft(0), "half a line", "what was typed stays there");
    // Whoever asks for the conversation is led to the newest window, and so is
    // a press in the older one.
    let notice = Event::Started(br#"{"conversation_id":"direct:ben"}"#.to_vec());
    test.change(|world| world.queue.push_back(notice));
    assert_eq!(test.world().front_window, Some(1));
    test.change(|world| world.front_window = None);
    test.press("newer-go");
    assert_eq!(test.world().front_window, Some(1));
    // With the newer window the words go too.
    test.does(1, Happening::WindowClosed);
    assert!(!test.has(0, "newer"));
    assert_eq!(test.draft(0), "half a line");
}

#[test]
fn each_window_has_its_own_conversation() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    test.press("window");
    test.open_talk(SHARED);
    assert_eq!(
        test.rows_of(1, "messages")[0].cells[0][0].text,
        "are you there?"
    );
    assert_eq!(test.rows_of(0, "messages").len(), 2);
    test.does(1, Happening::Typed("text".into(), "in the second".into()));
    assert_eq!(
        (test.draft(0), test.draft(1)),
        (String::new(), "in the second".into())
    );
    let news = test.calls("news").pop().unwrap();
    assert_eq!(news["open"].as_array().unwrap().len(), 2);
    test.change(|world| {
        let rows = world.messages.get_mut("direct:ben").unwrap();
        rows.push(text(false, "news", 9));
    });
    assert!(
        test.words(1).contains("news")
            && !format!("{:?}", test.rows_of(0, "messages")).contains("\"news\"")
    );
    test.does(1, Happening::WindowClosed);
    let news = test.calls("news").pop().unwrap();
    assert_eq!(news["open"].as_array().unwrap().len(), 1);
    // The last window closes Chat.
    test.does(0, Happening::WindowClosed);
    assert!(test.program.chat.windows.is_empty());
}

#[test]
fn a_phone_goes_back_to_the_list_and_into_the_same_conversation_again() {
    let mut test = Test::of(community());
    test.does(0, Happening::WindowShown(WindowWidth::Compact));
    test.does(0, Happening::Left("chat".into()));
    let looks = |test: &Test| test.calls("news").pop().unwrap()["open"][0]["looks"].clone();
    assert_eq!(
        looks(&test),
        false,
        "the list is in front, so nothing is read"
    );
    test.open_talk("direct:ben");
    assert_eq!(looks(&test), true);
    test.does(0, Happening::Left("chat".into()));
    let Body::Rows(chats) = test.body(0, "chats") else {
        panic!("no list")
    };
    assert!(chats.chosen.is_empty());
    let same = Happening::RowsChosen("chats".into(), vec!["direct:ben".into()]);
    test.does(0, same);
    let Body::Split(split) = test.body(0, "chat") else {
        panic!("no panes")
    };
    assert!(split.main_shown);
    test.does(0, Happening::WindowHidden);
    assert_eq!(looks(&test), false);
}

#[test]
fn thousands_of_conversations_and_long_talks_come_as_they_are_looked_at() {
    let mut world = community();
    world.chats.extend((0..5_000).map(|at| {
        json!({ "id": format!("direct:{at}"), "name": format!("Person {at}"), "removed": false, "unread": at % 2 == 0 })
    }));
    let long: Vec<Value> = (0..500)
        .map(|at| text(at % 3 == 0, &format!("message {at}"), at))
        .collect();
    world.messages.insert(SHARED.into(), long);
    for at in 0..5_000 {
        world.messages.insert(format!("direct:{at}"), Vec::new());
    }
    let mut test = Test::of(world);
    let Body::Rows(chats) = test.body(0, "chats") else {
        panic!("no list")
    };
    assert_eq!(chats.total, 5_003);
    assert!(test.has(0, "find"));
    assert_eq!(test.world().badge, 2_500);
    let rows = test.rows_of(0, "messages");
    assert_eq!(rows.last().unwrap().cells[0][0].text, "message 499");
    assert!(rows.len() < 60, "only what is in view");
    assert!(test.calls("rows").len() < 8, "{:?}", test.calls("rows"));
    test.does(
        0,
        Happening::RowsWanted("chats".into(), chats.version, 4_900, 103),
    );
    assert!(test.row_of(0, "chats", "direct:4999").is_some());
    let reads = test.calls("rows").len();
    test.change(|world| {
        let rows = world.messages.get_mut(SHARED).unwrap();
        rows.push(text(false, "one more", 500));
    });
    assert!(test.words(0).contains("one more"));
    let Body::Rows(talk) = test.body(0, "messages") else {
        panic!("no messages")
    };
    let kept = "who reads above stays there";
    assert_eq!((talk.total, talk.show), (501, Some(499)), "{kept}");
    assert_eq!(
        test.calls("rows").len(),
        reads + 1,
        "one block for one message"
    );
    test.does(0, Happening::Typed("find".into(), "person 77".into()));
    let found = test.rows_of(0, "chats");
    assert_eq!(found.len(), 11, "{found:?}");
    test.does(0, Happening::Typed("find".into(), "nobody".into()));
    assert!(test.words(0).contains("No conversation has this name."));
    // The conversation that is open keeps its name, whatever the list shows.
    test.open_talk("direct:4711");
    let Body::Split(split) = test.body(0, "chat") else {
        panic!("no panes")
    };
    assert_eq!(split.main_label, "Person 4711");
}

/// Two contacts can have the same name. What a person pressed beside the one does
/// nothing when the other one has come in front meanwhile.
#[test]
fn a_press_beside_one_contact_does_not_reach_another_of_the_same_name() {
    use elastos_frame_rules::v3::Meant;
    let mut world = community();
    for chat in world.chats.iter_mut().skip(1) {
        chat["name"] = json!("Alex");
    }
    let mut test = Test::fresh(world);
    let drawn = |test: &Test| test.world().open[&0].clone();
    test.open_talk("direct:ann");
    let first = drawn(&test);
    test.does(0, Happening::Typed("text".into(), "a draft".into()));
    let again = drawn(&test);
    test.open_talk("direct:ben");
    let other = drawn(&test);
    let name = |drawn: &[Element]| {
        let split = drawn.iter().find(|it| it.id == "chat").unwrap();
        matches!(&split.body, Body::Split(split) if split.main_label == "Alex")
    };
    assert!(name(&first) && name(&again) && name(&other));
    let fits = |now: &[Element], what: &Happening| {
        let mut meant = Meant::default();
        meant.renew(&[], &first, 1);
        meant.renew(&first, now, 2);
        meant.fits(now, what, 1)
    };
    let mut pressed = 0;
    for menu in ["emoji-menu", "more-menu"] {
        let menu = first.iter().find(|it| it.id == menu).unwrap();
        let Body::Menu(menu) = &menu.body else {
            panic!("no menu")
        };
        for item in &menu.items {
            let what = Happening::Pressed(item.id.clone());
            assert!(fits(&again, &what), "the same contact: {what:?}");
            assert!(!fits(&other, &what), "another contact: {what:?}");
            pressed += 1;
        }
    }
    assert!(pressed > 2);
    // The way back to the conversations means the same beside every one.
    assert!(fits(&other, &Happening::Left("chat".into())));
}

/// The question is about what the person pressed last. A yes that was meant for the
/// question before does not reach it, also when both have the same words.
#[test]
fn a_yes_is_for_the_question_that_stood_there() {
    use elastos_frame_rules::v3::Meant;
    let drawn = |test: &Test| test.world().open[&0].clone();
    let fits = |first: &[Element], now: &[Element], id: &str| {
        let mut meant = Meant::default();
        meant.renew(&[], first, 1);
        meant.renew(first, now, 2);
        meant.fits(now, &Happening::Confirmed(id.into()), 1)
    };
    // Two presses, the first one twice, as a double click is.
    let asks = |test: &mut Test, press: &dyn Fn(&mut Test, &str), id: &str, keys: [&str; 2]| {
        press(test, keys[0]);
        let first = drawn(test);
        press(test, keys[0]);
        let again = drawn(test);
        press(test, keys[1]);
        let other = drawn(test);
        let says = |drawn: &[Element]| {
            let dialog = drawn.iter().find(|it| it.id == id).unwrap();
            format!("{:?}", dialog.body)
        };
        assert_eq!(says(&first), says(&other), "both say the same");
        assert!(fits(&first, &again, id), "{id}: the same question");
        assert!(!fits(&first, &other, id), "{id}: another question");
        test.does(0, Happening::Confirmed(id.into()));
    };

    let mut world = room();
    let access = world.access.as_mut().unwrap();
    access["guests"] = json!([
        { "id": "s1", "name": "Ben", "device": "", "since": 5 },
        { "id": "s2", "name": "Ben", "device": "", "since": 6 },
    ]);
    let mut test = Test::of(world);
    test.does(0, Happening::PageShown("pages".into(), "access".into()));
    let remove = |test: &mut Test, key: &str| test.row("guests", key, "remove");
    asks(&mut test, &remove, "remove-guest", ["s1", "s2"]);
    assert_eq!(test.calls("remove_guest"), [json!({ "session": "s2" })]);

    let mut world = community();
    let rows = world.messages.get_mut("direct:ben").unwrap();
    rows.push(text(false, "and later?", 4));
    let mut test = Test::of(world);
    test.open_talk("direct:ben");
    let delete = |test: &mut Test, key: &str| test.row("messages", key, "delete");
    asks(&mut test, &delete, "delete-message", ["m3", "m4"]);
    let asked = json!({ "conversation": "direct:ben", "message": "m4" });
    assert_eq!(test.calls("delete_message"), [asked]);

    // The card of a person asks too: whether they shall be a contact.
    let mut world = community();
    world.people = ["one", "two"]
        .map(|key| {
            json!({ "key": key, "person": key, "name": "Alex", "relationship": "none",
                "can_add": true })
        })
        .into();
    let mut test = Test::of(world);
    test.does(0, Happening::PageShown("pages".into(), "people".into()));
    let card = |test: &mut Test, key: &str| {
        test.does(0, Happening::RowOpened("people-list".into(), key.into()));
    };
    asks(&mut test, &card, "person", ["one", "two"]);
    assert_eq!(test.calls("add_contact"), [json!({ "person": "two" })]);
}

/// Old messages go first when Home is full, and every row moves.
#[test]
fn a_conversation_whose_oldest_messages_go_keeps_its_order() {
    let mut world = community();
    let rows: Vec<Value> = (0..40)
        .map(|at| text(false, &format!("n{at}"), at))
        .collect();
    world.messages.insert(SHARED.into(), rows);
    let mut test = Test::of(world);
    test.change(|world| {
        let rows = world.messages.get_mut(SHARED).unwrap();
        rows.remove(0);
        rows.push(text(false, "n40", 40));
    });
    let rows = test.rows_of(0, "messages");
    let words: Vec<&str> = rows
        .iter()
        .map(|row| row.cells[0][0].text.as_str())
        .collect();
    let mut sorted = words.clone();
    sorted.sort_by_key(|word| word[1..].parse::<u32>().unwrap());
    sorted.dedup();
    assert_eq!(words, sorted);
}

#[test]
fn an_empty_home_says_what_is_missing() {
    let mut world = community();
    world.chats.truncate(1);
    world.people.clear();
    world.messages = BTreeMap::from([(SHARED.to_string(), Vec::new())]);
    world.closed = Some("Create your Profile first.".into());
    let mut test = Test::of(world);
    assert!(test.words(0).contains("Create your Profile first."));
    assert!(
        test.words(0).contains("No messages yet.") && test.words(0).contains("No one is here yet.")
    );
    let Body::Form(form) = test.body(0, "write") else {
        panic!("no form")
    };
    assert!(!form.enabled);
    test.change(|world| world.closed = None);
    let Body::Form(form) = test.body(0, "write") else {
        panic!("no form")
    };
    assert!(form.enabled);
}

#[test]
fn a_home_that_does_not_answer_is_asked_again_and_nothing_is_lost() {
    let mut test = Test::of(community());
    test.does(0, Happening::Typed("text".into(), "a draft".into()));
    test.change(|world| {
        world.silent = true;
        world
            .messages
            .get_mut(SHARED)
            .unwrap()
            .push(text(false, "news", 9));
    });
    // The question that waited is asked again only when somebody looks.
    test.does(0, Happening::WindowHidden);
    assert!(test.words(0).contains(crate::facts::SILENT));
    assert!(test.words(0).contains("hello"), "the messages stay");
    assert!(test.world().now > 0, "Chat waits between its questions");
    let asked = test.calls("news").len();
    test.change(|world| world.silent = false);
    assert!(test.calls("news").len() > asked);
    assert!(!test.words(0).contains(crate::facts::SILENT));
    assert!(test.words(0).contains("news"));
    assert_eq!(test.draft(0), "a draft");
}

/// A message comes in the very moment in which Home's page asks for rows. The
/// rows go out only after the list that has them, and none is lost.
#[test]
fn rows_never_come_before_the_list_that_has_them() {
    let mut test = Test::of(community());
    for at in 10..20 {
        let Body::Rows(list) = test.body(0, "messages") else {
            panic!("no messages")
        };
        test.change(|world| {
            let rows = world.messages.get_mut(SHARED).unwrap();
            rows.push(text(false, &format!("message {at}"), at));
            let mut there = world.open[&0].iter();
            let id = there.find(|it| it.id.starts_with("messages-")).unwrap();
            let wanted = Happening::RowsWanted(id.id.clone(), list.version, 0, list.total);
            world.event(0, wanted);
        });
        let rows = test.rows_of(0, "messages");
        assert_eq!(rows.len() as u32, list.total + 1);
        let last = rows.last().unwrap();
        assert_eq!(last.cells[0][0].text, format!("message {at}"));
    }
}

/// Home's answer about rows can be newer than its news about their number. The
/// screen shows what the list has, and the rest with the news of it.
#[test]
fn rows_that_are_ahead_of_the_news_wait_for_it() {
    let mut test = Test::of(community());
    test.change(|world| {
        let rows = world.messages.get_mut(SHARED).unwrap();
        rows.push(text(false, "with its news", 10));
        world.meanwhile = Some(text(false, "ahead of its news", 11));
    });
    let shown = |test: &Test| format!("{:?}", test.rows_of(0, "messages"));
    assert_eq!(test.rows_of(0, "messages").len(), 3);
    assert!(shown(&test).contains("with its news"));
    test.change(|world| world.news_waits = false);
    assert_eq!(test.rows_of(0, "messages").len(), 4);
    assert!(shown(&test).contains("ahead of its news"));
}

/// Home waited for something new, and there was nothing. Chat asks again at
/// once, since Home has waited already.
#[test]
fn nothing_new_is_asked_for_again_without_a_pause() {
    let mut test = Test::of(community());
    let before = test.calls("news");
    let seen = before.last().unwrap()["seen"].clone();
    for _ in 0..3 {
        test.say("news", ok(json!({ "seen": seen })));
    }
    test.settle();
    let news = test.calls("news");
    assert_eq!(news.len(), before.len() + 3);
    assert!(news[before.len()..]
        .iter()
        .all(|asked| asked["seen"] == seen));
    assert_eq!(test.world().now, 0, "no pause");
    assert!(!test.words(0).contains(crate::facts::SILENT));

    // Before the first picture it is no answer, and Chat does not hurry Home.
    let mut world = community();
    let empty = VecDeque::from([ok(json!({}))]);
    world.says.insert("news".into(), empty);
    let test = Test::of(world);
    assert!(test.world().now > 0);
    assert!(test.words(0).contains("hello"));
}

#[test]
fn chat_ends_with_words_when_it_may_not_go_on() {
    let refused = |rights: Vec<&'static str>| {
        let mut world = community();
        world.no_rights = rights;
        Test::of(world)
    };
    assert!(refused(vec!["read", "write"])
        .words(0)
        .contains("Home did not let Chat"));
    let mut looks = refused(vec!["write"]);
    assert!(looks
        .words(0)
        .contains("You can read here, and not change anything."));
    assert!(!looks.has(0, "tools"));
    looks.write("hello");
    assert!(looks.calls("send").is_empty());

    let mut test = Test::of(community());
    test.change(|world| {
        world
            .queue
            .push_back(Event::GrantEnded("read-grant".into()))
    });
    assert!(test.words(0).contains(crate::chat::OVER));
    for (code, words) in [
        ("denied", crate::chat::OVER),
        ("visitor", "Visitors cannot use Chat"),
    ] {
        let mut world = community();
        let answer = error(code, "Visitors cannot use Chat on this Home.");
        world.says.insert("news".into(), VecDeque::from([answer]));
        let test = Test::of(world);
        assert!(test.words(0).contains(words), "{code}");
    }
}

#[test]
fn community_notice_returns_from_people_to_messages() {
    let mut test = Test::of(community());
    let chosen = |test: &Test| {
        let Body::Tabs(tabs) = test.body(0, "pages") else {
            panic!("no tabs")
        };
        tabs.chosen
    };
    test.does(0, Happening::PageShown("pages".into(), "people".into()));
    assert_eq!(chosen(&test), "people");
    let notice = Event::Started(br#"{"conversation_id":"community"}"#.to_vec());
    test.change(|world| world.queue.push_back(notice));
    assert_eq!(chosen(&test), "talk");
}

#[test]
fn community_notice_opens_a_new_chat_and_switches_a_running_chat() {
    let notice = || Event::Started(br#"{"conversation_id":"community"}"#.to_vec());
    let mut world = community();
    world.queue.push_back(notice());
    let mut test = Test::fresh(world);
    assert_eq!(test.rows_of(0, "messages")[0].cells[0][0].text, "hello");
    test.open_talk("direct:ben");
    assert!(test.words(0).contains("are you there?"));
    test.change(|world| world.queue.push_back(notice()));
    assert_eq!(test.rows_of(0, "messages")[0].cells[0][0].text, "hello");
}

#[test]
fn chat_opens_where_people_or_a_message_leads() {
    let mut test = Test::of(community());
    let start = |id: &str| json!({ "conversation_id": id }).to_string().into_bytes();
    test.change(|world| world.queue.push_back(Event::Started(start("direct:ben"))));
    assert!(test.words(0).contains("are you there?"));
    test.change(|world| {
        world
            .queue
            .push_back(Event::Started(start("direct:nobody")))
    });
    assert!(test.words(0).contains("no longer available"));
    assert!(test.has(0, "choose") && !test.has(0, "write"));
    test.change(|world| world.queue.push_back(Event::Started(b"not json".to_vec())));
    test.open_talk(SHARED);
    assert!(test.has(0, "write"));
}

#[test]
fn the_question_in_community_opens_its_own_card() {
    let mut world = community();
    world.presence = Some("requested".into());
    let mut test = Test::of(world);
    assert!(test.has(0, "inbox"));
    test.press("inbox");
    let start = json!({ "notification_id": "community-presence:permission" });
    assert_eq!(test.world().opened, [("inbox".into(), start)]);
}

#[test]
fn a_person_decides_whether_community_sees_them() {
    let mut world = community();
    world.presence = Some("deferred".into());
    let mut test = Test::of(world);
    assert!(test.has(0, "hidden"));
    test.press("show-me");
    assert_eq!(test.calls("show_me"), [json!({})]);
    let start = json!({ "notification_id": "community-presence:permission" });
    assert_eq!(
        test.world().opened,
        [("inbox".into(), start)],
        "the same press leads to the question"
    );
    for (presence, hidden) in [
        ("requested", true),
        ("refused", true),
        ("hidden", true),
        ("always", false),
        ("while_open", false),
    ] {
        test.change(|world| world.presence = Some(presence.into()));
        assert_eq!(test.has(0, "hidden"), hidden, "{presence}");
        assert!(!test.has(0, "show-me"));
    }
    for (state, words) in [
        ("left", "Left Community"),
        ("starting", "Connecting to Community…"),
        ("waiting", "waiting for another Home"),
        ("reconnecting", "Reconnecting to Community…"),
        ("not_joined", "Community not joined"),
        ("a_new_one", "Community not joined"),
    ] {
        test.change(|world| world.state = state.into());
        assert!(test.words(0).contains(words), "{state}");
    }
}

#[test]
fn signs_links_and_copies_work_from_a_message() {
    let mut world = community();
    let words = "see https://a.example/x and HTTPS://B.EXAMPLE or did:key:z6Mka1b2c3";
    world
        .messages
        .get_mut(SHARED)
        .unwrap()
        .push(text(false, words, 7));
    let mut test = Test::of(world);
    let row = test.row_of(0, "messages", "m7").unwrap();
    let links: Vec<&str> = row.cells[0]
        .iter()
        .filter_map(|span| span.link.as_deref())
        .collect();
    assert_eq!(links, ["https://a.example/x", "https://B.EXAMPLE"]);
    test.row("messages", "m7", "lead-0");
    assert_eq!(
        test.world().opened,
        [("people".into(), json!({ "did": "did:key:z6Mka1b2c3" }))]
    );
    test.row("messages", "m7", "copy");
    assert_eq!(test.world().copied, [words]);
    test.does(0, Happening::Typed("text".into(), "good".into()));
    test.does(0, Happening::Pressed("emoji-wave".into()));
    assert_eq!(test.draft(0), "good 👋");
    assert_eq!(test.world().focused, 1);
}

/// Names and texts of others can hold anything. Home takes the screen, and
/// nothing hides behind a sign that turns or erases words.
#[test]
fn what_others_wrote_always_makes_a_screen_that_home_takes() {
    let odd = [
        "",
        "   ",
        "\u{202E}txt.exe",
        "\u{7}\u{0}bell",
        "a\nb\tc",
        &"漢".repeat(3_000),
        "<b>x</b>",
    ];
    let mut world = community();
    let mut at = 10;
    for words in odd {
        for kind in ["text", "system", "emoji", "link", "attachment"] {
            at += 1;
            let mut row = text(at % 2 == 0, words, at);
            row["who"] = json!(words);
            row["kind"] = json!(kind);
            row["emoji"] = if kind == "emoji" {
                json!(words)
            } else {
                Value::Null
            };
            if kind == "link" {
                row["text"] = Value::Null;
                row["link"] = json!({ "url": words, "host": words, "title": words });
            }
            if kind == "attachment" {
                row["attachment"] = json!({
                    "attachment_id": format!("f{at}"), "file_name": words, "mime_type": words,
                    "size_bytes": at, "is_image": true, "is_audio": false, "is_video": false,
                });
            }
            world.messages.get_mut(SHARED).unwrap().push(row);
        }
        world.chats.push(contact(&format!("direct:x{at}"), words));
        world.messages.insert(format!("direct:x{at}"), Vec::new());
        world
            .people
            .push(json!({ "key": format!("p{at}"), "name": words, "device": words }));
    }
    let mut test = Test::of(world);
    for key in ["chats", "people-list"] {
        assert!(test
            .rows_of(0, key)
            .iter()
            .all(|row| !row.cells[0][0].text.trim().is_empty()));
    }
    test.does(
        0,
        Happening::RowsWanted(
            "messages".into(),
            {
                let Body::Rows(rows) = test.body(0, "messages") else {
                    panic!("no messages")
                };
                rows.version
            },
            0,
            60,
        ),
    );
    test.does(
        0,
        Happening::RowOpened("people-list".into(), format!("p{at}")),
    );
    assert!(test.has(0, "person"));
    test.open_talk(&format!("direct:x{at}"));
}

/// Whoever comes or goes says nothing: the row has no name, no side and no
/// button, and Home shows it as a quiet line.
#[test]
fn coming_and_going_is_no_message() {
    let mut world = room();
    let rows = world.messages.get_mut(SHARED).unwrap();
    rows.clear();
    for (at, own, words) in [(1, true, "left the room"), (2, false, "joined the room")] {
        let mut row = text(own, words, at);
        row["kind"] = json!("system");
        rows.push(row);
    }
    let test = Test::of(world);
    let rows = test.rows_of(0, "messages");
    assert_eq!(rows.len(), 2);
    for (row, words) in rows
        .iter()
        .zip(["Ben left the room", "Ben joined the room"])
    {
        assert_eq!(row.cells[0][0].text, words);
        assert!(row.cells[1].is_empty() && row.cells[2][0].when.is_some());
        assert!(!row.own && row.buttons.is_empty() && row.badges.is_empty());
    }
}

/// What a person meets in Chat, for the page test that shows it in Home's real
/// page: scripts/chat-app-screens.test.mjs.
fn screens() -> Vec<(&'static str, Test)> {
    let mut talk = community();
    talk.chats[1]["unread"] = json!(true);
    let post = format!("report.pdf · 1.0 MB · {LINK}");
    let long = "A long message has room for its lines. ".repeat(12);
    let link = "see https://a.example/a/very/long/address/without/any/place/to/break/it/x?y=1";
    let rows = talk.messages.get_mut(SHARED).unwrap();
    for (at, (own, words)) in [
        (false, long.trim_end()),
        (true, link),
        (false, post.as_str()),
        (
            true,
            "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        rows.push(text(own, words, 10 + at as u32));
    }
    let last = rows.last_mut().unwrap();
    last["state"] = json!("unconfirmed");
    let talk = move || {
        let mut world = community();
        world.chats.clone_from(&talk.chats);
        world.messages.clone_from(&talk.messages);
        world
    };

    let mut contact = Test::of(talk());
    contact.open_talk("direct:ann");
    contact.write("see you");
    contact.change(|world| {
        let row = &mut world.messages.get_mut("direct:ann").unwrap()[0];
        row["long"] = json!(true);
        row["issue"] = json!("peer_unreachable");
    });

    let mut people = Test::of(talk());
    people.does(0, Happening::PageShown("pages".into(), "people".into()));
    let mut person = Test::of(talk());
    person.row("messages", "m1", "who-wrote");

    let mut question = Test::of(talk());
    question.say("file_look", error("not_in_library", "x"));
    question.does(0, chosen(vec![file("g1", "cat.png", 2_500)]));
    let mut posted = Test::of(talk());
    posted.does(0, chosen(vec![file("g1", "notes.txt", 4)]));
    let mut failed = error("post_failed", "x");
    failed["data"] = json!({ "link": LINK, "folder": "f", "busy": true });
    posted.say("file_post", failed);
    posted.does(0, Happening::Confirmed("post".into()));

    let mut shared = Test::of(talk());
    let found = json!({ "state": "available", "look": "c1", "size": 1_000_000, "sender": "Ben" });
    shared.say("shared_look", ok(found));
    shared.row("messages", "m12", "lead-0");

    let mut access = room();
    let settings = access.access.as_mut().unwrap();
    settings["door"] = json!(true);
    settings["link"] = json!("https://home.example/apps/chat-room/");
    settings["waiting"] =
        json!([{ "id": "r1", "name": "Ann", "device": "Phone", "at": 1_766_500_000 }]);
    settings["guests"] =
        json!([{ "id": "s1", "name": "Ben", "device": "", "since": 1_766_500_000 }]);
    settings["invites"] = json!([{ "id": "i1", "ends": 1_767_100_000 }]);
    let picture = json!({
        "attachment_id": "f1", "file_name": "cat.png", "mime_type": "image/png",
        "size_bytes": 3_333, "is_image": true,
    });
    let mut row = text(false, "", 3);
    row["attachment"] = picture;
    access.messages.get_mut(SHARED).unwrap().push(row);
    // One of the two is the person's own: it stands on no side either.
    for (at, own, who, words) in [
        (4, false, "Ben", "joined the room"),
        (5, true, "owner", "left the room"),
    ] {
        let mut row = text(own, words, at);
        row["who"] = json!(who);
        row["kind"] = json!("system");
        access.messages.get_mut(SHARED).unwrap().push(row);
    }
    access.files.insert("f1".into(), vec![7; 3_333]);
    let files = Test::of(access.clone_for_test());
    let mut access = Test::of(access);
    access.does(0, Happening::PageShown("pages".into(), "access".into()));

    let mut first = community();
    first.chats.truncate(1);

    let friend = || {
        let mut world = talk();
        world.chats[2]["last"] =
            json!({ "text": "are you there?", "at": 1_766_500_003, "own": false });
        world.chats[2]["count"] = json!(2);
        world.chats[2]["unread"] = json!(true);
        world.chats[2]["first_unread"] = json!("m21");
        let photo = |id: &str, name: &str, kind: &str| {
            json!({ "attachment_id": id, "file_name": name, "size_bytes": 3_333,
                "mime_type": kind, "is_image": kind.starts_with("image/") })
        };
        let mut sent = text(true, "I am. The lake was still", 20);
        sent["answers"] = json!({ "own": false, "message": "m3", "text": "are you there?" });
        sent["state"] = json!("arrived");
        sent["arrived"] = json!(1_766_500_030);
        let mut one = text(false, "", 21);
        one["files"] = json!([photo("f1", "lake.png", "image/png")]);
        let mut many = text(false, "and these", 22);
        many["files"] = json!([
            photo("f2", "boat.png", "image/png"),
            photo("f3", "song.mp3", "audio/mpeg"),
        ]);
        let rows = world.messages.get_mut("direct:ben").unwrap();
        rows.extend([sent, one, many]);
        for id in ["f1", "f2", "f3"] {
            world.files.insert(id.into(), vec![7; 3_333]);
        }
        world.files.insert("g1".into(), vec![7; 2_500]);
        let mut test = Test::of(world);
        test.open_talk("direct:ben");
        test
    };
    let mut beside = friend();
    beside.row("messages", "m21", "answer");
    beside.does(0, chosen(vec![file("g1", "cat.png", 2_500)]));
    let mut several = friend();
    several.row("messages", "m22", "files");
    let mut quiet = friend();
    quiet.press("quiet");
    let mut found = Test::fresh(talk());
    found.does(0, Happening::Typed("find".into(), "h".into()));
    let mut searched = friend();
    searched.press("search-open");
    searched.does(0, Happening::Typed("search".into(), "there".into()));

    let mut empty = community();
    empty.chats.truncate(1);
    empty.people.clear();
    empty.messages = BTreeMap::from([(SHARED.to_string(), Vec::new())]);
    empty.closed = Some("Create your Profile first.".into());
    let mut closed = community();
    closed.no_rights = vec!["read", "write"];

    let narrow = |mut test: Test| {
        test.does(0, Happening::WindowShown(WindowWidth::Compact));
        test
    };
    let list = narrow(Test::fresh(talk()));
    let mut phone = narrow(Test::fresh(talk()));
    phone.open_talk("direct:ben");
    vec![
        ("community", Test::of(talk())),
        ("contact", contact),
        ("people", people),
        ("person", person),
        ("question", question),
        ("not-posted", posted),
        ("shared-file", shared),
        ("room", files),
        ("access", access),
        ("empty", Test::of(empty)),
        ("closed", Test::of(closed)),
        ("start", Test::fresh(first)),
        ("friend", beside),
        ("files", several),
        ("quiet-hours", quiet),
        ("found", found),
        ("searched", searched),
        ("phone-list", list),
        ("phone-talk", phone),
    ]
}

impl World {
    fn clone_for_test(&self) -> Self {
        Self {
            community: self.community,
            state: self.state.clone(),
            chats: self.chats.clone(),
            people: self.people.clone(),
            messages: self.messages.clone(),
            access: self.access.clone(),
            files: self.files.clone(),
            ..Self::default()
        }
    }
}

/// Every text that Home drew in this window, with the rows of its lists.
fn texts(test: &Test) -> Vec<String> {
    fn of(value: &Value, found: &mut Vec<String>) {
        let words = [
            "text",
            "label",
            "hint",
            "problem",
            "title",
            "confirm",
            "cancel",
            "empty",
            "alt",
            "side_label",
            "main_label",
            "send_label",
            "picture_alt",
        ];
        match value {
            Value::Array(all) => all.iter().for_each(|it| of(it, found)),
            Value::Object(all) => {
                for (name, value) in all {
                    match value.as_str().filter(|_| words.contains(&name.as_str())) {
                        Some(text) => found.push(text.trim().to_string()),
                        None => of(value, found),
                    }
                }
            }
            _ => {}
        }
    }
    let world = test.world();
    let mut found = Vec::new();
    of(&json!(world.open[&0]), &mut found);
    for ((window, _), held) in &world.held {
        if *window == 0 {
            of(&json!(held.rows.values().collect::<Vec<_>>()), &mut found);
        }
    }
    found
}

/// Each screen is said again in German, also when the person changes the
/// language while Chat is open. What others wrote stays, word for word.
#[test]
fn a_person_who_reads_german_reads_no_english() {
    let sentences = |text| serde_json::from_str::<BTreeMap<String, String>>(text).unwrap();
    let english = sentences(include_str!("../../../../words/en/chat-app.json"));
    let german = sentences(include_str!("../../../../words/de/chat-app.json"));
    let changed: BTreeSet<&str> = english
        .iter()
        .filter(|(key, words)| german[*key] != **words && !words.contains('{'))
        .map(|(_, words)| words.trim())
        .collect();
    let mut seen = 0;
    // An app that Home answers nothing does not know the language either.
    let screens = screens().into_iter().filter(|(name, _)| *name != "closed");
    for (name, mut test) in screens {
        let before = texts(&test);
        test.change(|world| world.language = "de");
        let after = texts(&test);
        for text in &after {
            let pieces = text.split(['\n', '·']).map(str::trim);
            let left: Vec<&str> = pieces.filter(|it| changed.contains(it)).collect();
            assert!(left.is_empty(), "{name}: {text}");
            assert!(!text.contains(crate::words::is_mark), "{name}: {text}");
        }
        assert_eq!(before.len(), after.len(), "{name}");
        seen += before.iter().zip(&after).filter(|(a, b)| a != b).count();
        // And back again.
        test.change(|world| world.language = "en");
        assert_eq!(texts(&test), before, "{name}");
    }
    assert!(seen > 300, "{seen}");

    let mut world = community();
    world.language = "de";
    let rows = world.messages.get_mut(SHARED).unwrap();
    rows.push(text(false, "Send", 50));
    rows.push(text(true, "3 unread", 51));
    world.chats.push(contact("direct:odd", "Live"));
    world.messages.insert("direct:odd".into(), Vec::new());
    let mut test = Test::of(world);
    let last = test.rows_of(0, "messages");
    let words: Vec<&str> = last
        .iter()
        .rev()
        .map(|row| row.cells[0][0].text.as_str())
        .collect();
    assert_eq!(words[..2], ["3 unread", "Send"]);
    assert_eq!(last.last().unwrap().cells[1][0].text, "Du");
    let chats = test.rows_of(0, "chats");
    assert!(chats.iter().any(|row| row.cells[0][0].text == "Live"));
    test.open_talk("direct:odd");
    test.does(0, Happening::Typed("text".into(), "Cancel".into()));
    assert_eq!(test.draft(0), "Cancel");
    test.change(|world| {
        let mut gone = text(false, "to something old", 60);
        gone["answers"] = json!({ "own": true, "message": null, "text": null });
        let mut odd = text(true, "yes", 61);
        odd["answers"] = json!({ "own": false, "message": "m1", "text": "You" });
        world.messages.insert("direct:odd".into(), vec![gone, odd]);
    });
    let quoted = test.rows_of(0, "messages");
    let quoted = [0, 1].map(|at: usize| quoted[at].cells[0][0].text.as_str());
    assert_eq!(
        quoted,
        [
            "Du: „Diese Nachricht ist nicht mehr hier“\n",
            "Live: „You“\n"
        ]
    );
}

#[test]
fn sizes_of_files_have_the_decimal_sign_of_the_person() {
    let mut world = community();
    world.language = "de";
    let post = format!("report.pdf · 1.5 MB · {LINK}");
    world
        .messages
        .get_mut(SHARED)
        .unwrap()
        .push(text(false, &post, 70));
    let test = Test::of(world);
    let row = test.row_of(0, "messages", "m70").unwrap();
    assert_eq!(row.cells[0][0].text, "report.pdf · 1,5 MB");
    let mut sizes = 0;
    for (name, mut test) in screens() {
        test.change(|world| world.language = "de");
        // A message that was found stands there as it was written.
        for text in texts(&test).iter().filter(|it| !it.contains("elastos://")) {
            for piece in text.split(['\n', '·']).map(str::trim) {
                let Some((number, unit)) = piece.split_once(' ') else {
                    continue;
                };
                if !["KB", "MB", "GB", "TB"].contains(&unit) {
                    continue;
                }
                let digits = |ch: char| ch.is_ascii_digit() || ch == '.' || ch == ',';
                if number.chars().all(digits) {
                    assert!(!number.contains('.'), "{name}: {text}");
                    sizes += 1;
                }
            }
        }
    }
    assert!(sizes > 0);
}

/// Run with UPDATE_CHAT_SCREENS=1 and `--nocapture` to print the lines for the
/// file when a screen changed on purpose.
#[test]
fn the_page_test_shows_the_screens_of_this_app() {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/screens.jsonl");
    let kept = std::fs::read_to_string(file).unwrap_or_default();
    let mut kept = kept.lines();
    let print = std::env::var_os("UPDATE_CHAT_SCREENS").is_some();
    for (name, test) in screens() {
        let world = test.world();
        let lists = world.held.iter().filter(|((window, _), _)| *window == 0);
        let rows: BTreeMap<&String, Value> = lists
            .map(|((_, list), held)| {
                let rows: Vec<(&u32, &Row)> = held.rows.iter().collect();
                (list, json!({ "version": held.version, "rows": rows }))
            })
            .collect();
        let screen = json!({ "name": name, "elements": world.open[&0], "rows": rows });
        match print {
            true => println!("SCREEN {screen}"),
            false => assert_eq!(
                kept.next().unwrap_or_default(),
                screen.to_string(),
                "{name} is another one in {file}"
            ),
        }
    }
    assert_eq!(kept.next().filter(|_| !print), None);
}
