//! A Home for the tests: folders and files in memory, the operations of the
//! service `library`, and every check that the real Home makes of a screen.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

use elastos_capsule_os::v3::words::{
    self, check_file_name, check_label, check_media_type, check_part, check_places, check_screen,
    edited, Body, Element, MAX_ANSWER, MAX_PART, MAX_TEXT_PART, NEEDS_PRESS,
};
use elastos_capsule_os::v3::{
    Answer, Call, Ending, Event, Events, FileRef, Grant, Happening, Home, NewFile, Refused, Reply,
    Row, Service, Target, TextPart, Work,
};
use elastos_capsule_os::{IdentityContext, RuntimeInfo};
use serde_json::{json, Value};

use crate::home::FILES;
use crate::names;

pub const ROOT: &str = "localhost://Users/me";

#[derive(Clone, Debug)]
pub struct Node {
    pub kind: &'static str,
    pub bytes: Vec<u8>,
    pub media_type: &'static str,
    pub revision: u64,
    pub modified_at: u64,
    pub shared: bool,
    pub was_in: Option<String>,
    /// More fields of the answer about it.
    pub more: Value,
}

#[derive(Default)]
pub struct Fake {
    pub tree: BTreeMap<String, Node>,
    pub no_places: bool,
    /// What the person allows.
    pub allows: Vec<&'static str>,
    /// Their answer to Home's own questions.
    pub says_no: bool,
    /// Operations this Home does not have. `ids` is one of them.
    pub lacks: BTreeSet<&'static str>,
    /// Refuse this operation with this, so many times.
    pub refuses: Vec<(&'static str, Refused, usize)>,
    /// The next rename takes effect but its reply is lost.
    pub lose_rename_reply: bool,
    /// It names the bytes of each file, as Home does.
    pub names_content: bool,
    /// So many answers of the search still say that texts wait to be read.
    pub unread: Cell<usize>,
    /// It cannot say which documents an earlier release published.
    pub unsure: bool,
    /// Tasks do not end by themselves.
    pub slow: bool,
    /// But they do once the app has rested so long.
    pub slow_until: Option<usize>,
    /// The first window closed. Home stops Library when it asks for more.
    over: bool,
    /// The largest number of objects that fit an answer.
    pub fits: Option<usize>,
    /// What it says to an operation, whatever it is asked.
    pub nonsense: BTreeMap<&'static str, Value>,
    pub calls: Vec<(String, Value)>,
    /// It says at once when a file came, went or got another name.
    pub tells: bool,
    /// How often the app asked for something, of any kind.
    pub steps: usize,
    /// So long Home needs for this, in milliseconds.
    pub takes: BTreeMap<&'static str, usize>,
    /// What the person does when the app has asked so often.
    pub cues: VecDeque<(usize, Happening)>,
    /// Presses on a button that had just left the screen: Home drops them.
    pub lost: Vec<String>,
    pub screens: BTreeMap<u32, Vec<Element>>,
    /// The first window, each time it was drawn anew.
    pub drawn: Vec<Vec<Element>>,
    pub titles: BTreeMap<u32, String>,
    pub rows: BTreeMap<(u32, String), (u64, BTreeMap<u32, Row>)>,
    pub texts: BTreeMap<(u32, String), String>,
    pub focused: Vec<String>,
    pub events: VecDeque<Event>,
    /// Presses that are good for one thing still.
    pub presses: BTreeSet<u64>,
    pub tasks: BTreeMap<u64, Vec<u8>>,
    /// Why a task brought nothing, until the app reads it.
    pub failed: BTreeMap<u64, Refused>,
    pub running: BTreeSet<u64>,
    /// What a slow Home was asked for last.
    begun: (String, Value),
    pub saves: BTreeMap<u64, (NewFile, Vec<u8>)>,
    /// What came to the person's device, or to a place they chose.
    pub saved: Vec<(NewFile, Vec<u8>)>,
    pub grants: BTreeMap<String, Vec<u8>>,
    /// Files that somebody shared, by their `elastos://` address.
    pub shared: BTreeMap<String, Vec<u8>>,
    pub apps: Vec<(String, Value)>,
    pub copied: Vec<String>,
    pub rested: usize,
    pub changed: Value,
    /// Home has not looked through all folders for photos yet.
    pub still_looks: bool,
    /// How many photos each month has, the newest first.
    pub months: Vec<(&'static str, usize)>,
    /// Of so many photos it has made the small pictures.
    pub pictures_made: Option<usize>,
    /// It can draw an iPhone's own photos, as on a Mac.
    pub draws_heic: bool,
    /// Files that it asked the person about in its own sheet.
    pub sheets: Vec<String>,
    numbers: u64,
    windows: u32,
    pub waits_for_photos: Option<(u64, Value)>,
}

impl Fake {
    pub fn new() -> Self {
        let mut home = Self {
            allows: vec!["read", "write"],
            changed: json!(true),
            ..Self::default()
        };
        for place in [
            "",
            "/Desktop",
            "/Documents",
            "/Pictures",
            "/Downloads",
            "/Public",
            "/.Trash",
        ] {
            home.folder(&format!("{ROOT}{place}"));
        }
        home
    }

    pub fn folder(&mut self, id: &str) {
        self.put(id, "folder", "inode/directory", b"");
    }

    pub fn file(&mut self, id: &str, media_type: &'static str, bytes: &[u8]) {
        self.put(id, "file", media_type, bytes);
    }

    pub fn put(&mut self, id: &str, kind: &'static str, media_type: &'static str, bytes: &[u8]) {
        self.numbers += 1;
        let node = Node {
            kind,
            bytes: bytes.to_vec(),
            media_type,
            revision: self.numbers,
            modified_at: 1_790_000_000 + self.numbers,
            shared: false,
            was_in: None,
            more: json!({}),
        };
        self.tree.insert(id.into(), node);
    }

    pub fn has(&self, id: &str) -> bool {
        self.tree.contains_key(id)
    }

    pub fn number(&mut self) -> u64 {
        self.numbers += 1;
        self.numbers
    }

    pub fn press(&mut self) -> u64 {
        let press = self.number();
        self.presses.insert(press);
        press
    }

    pub fn grant(&mut self, bytes: &[u8]) -> String {
        let grant = format!("grant-{}", self.number());
        self.grants.insert(grant.clone(), bytes.to_vec());
        grant
    }

    /// A file from the person's device, handed over to the app.
    pub fn device_file(&mut self, name: &str, bytes: &[u8]) -> FileRef {
        let grant = self.grant(bytes);
        let (size, media_type) = (bytes.len() as u64, "application/octet-stream".into());
        FileRef {
            grant,
            name: name.into(),
            size,
            media_type,
            may_change: false,
        }
    }

    /// A person did this, or Home tells it. What they did is on the screen at
    /// once, before the app says anything.
    pub fn event(&mut self, window: u32, press: Option<u64>, what: Happening) {
        self.events.push_back(Event::Did(words::Event {
            window,
            press,
            what,
        }));
    }

    fn on_cue(&mut self, what: Happening) {
        let Happening::Pressed(id) = &what else {
            return self.event(0, None, what);
        };
        let there = |element: &Element| match &element.body {
            Body::Button(button) => element.id == *id && button.enabled,
            Body::Menu(menu) => menu.items.iter().any(|item| item.id == *id && item.enabled),
            _ => false,
        };
        if self.screens[&0].iter().any(there) {
            let press = self.press();
            self.event(0, Some(press), what);
        } else {
            self.lost.push(id.clone());
        }
    }

    pub fn asked(&self, operation: &str) -> Vec<&Value> {
        self.calls
            .iter()
            .filter(|(name, _)| name == operation)
            .map(|(_, params)| params)
            .collect()
    }

    pub fn object(&self, id: &str) -> Value {
        let node = &self.tree[id];
        let mut object = json!({
            "id": id, "name": names::last_part(id), "kind": node.kind, "media_type": node.media_type,
            "size": node.bytes.len(), "created_at": 1_790_000_000, "modified_at": node.modified_at,
            "revision": self.revision(id), "shared": node.shared, "blocked": null,
        });
        if node.shared {
            object["link"] = json!(format!("elastos://cid{}", node.revision));
        }
        if self.names_content && node.kind == "file" {
            let content = node
                .bytes
                .iter()
                .fold(0xcbf2_9ce4_8422_2325u64, |sum, byte| {
                    (sum ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
                });
            object["content_id"] = json!(format!("content{content:x}"));
        }
        if let Some(was_in) = &node.was_in {
            object["was_in"] = json!(was_in);
        }
        for (key, value) in node.more.as_object().into_iter().flatten() {
            object[key] = value.clone();
        }
        object
    }

    /// A folder has another revision when something came, went or changed.
    fn revision(&self, id: &str) -> String {
        let children = match self.tree[id].kind {
            "folder" => self.children(id),
            _ => Vec::new(),
        };
        let inside = children.iter().map(|id| self.tree[id].revision);
        let sum = inside.fold(0u64, |sum, one| sum.wrapping_mul(31).wrapping_add(one));
        match sum {
            0 => format!("rev:{}", self.tree[id].revision),
            sum => format!("rev:{}.{sum}", self.tree[id].revision),
        }
    }

    fn children(&self, id: &str) -> Vec<String> {
        let inside = |child: &&String| names::parent(child) == id && child.as_str() != id;
        let hidden = |child: &&String| !child.ends_with("/.Trash");
        self.tree
            .keys()
            .filter(inside)
            .filter(hidden)
            .cloned()
            .collect()
    }

    /// Every photo outside Trash, the newest first.
    fn photos(&self) -> Vec<String> {
        let mut all: Vec<_> = self
            .tree
            .iter()
            .filter(|(id, node)| {
                node.media_type.starts_with("image/")
                    && !id.contains("/.Trash")
                    && !self.still_looks
            })
            .collect();
        all.sort_by_key(|(_, node)| std::cmp::Reverse(node.modified_at));
        all.into_iter().map(|(id, _)| id.clone()).collect()
    }

    /// What has these words in its name or its text, in every folder outside
    /// Trash. It tells little, as Home's search does.
    fn search(&self, params: &Value) -> Value {
        let words = params["find"].as_str().unwrap().to_lowercase();
        assert!(!words.trim().is_empty(), "nobody asks for nothing");
        let has = |id: &str, node: &Node| {
            let text = String::from_utf8_lossy(&node.bytes).to_lowercase();
            let text = node.media_type == "text/plain" && text.contains(&words);
            names::last_part(id).to_lowercase().contains(&words) || text
        };
        let found = self.tree.iter().filter(|(id, node)| {
            names::parent(id) != id.as_str() && !id.contains("/.Trash") && has(id, node)
        });
        let found: Vec<_> = found
            .map(|(id, node)| {
                json!({
                    "id": id, "name": names::last_part(id), "kind": node.kind, "media_type": node.media_type,
                    "size": node.bytes.len(), "modified_at": node.modified_at,
                    "in": {"id": names::parent(id), "name": "somewhere"},
                })
            })
            .collect();
        let total = found.len();
        let max = params["max"].as_u64().unwrap_or(50) as usize;
        let found: Vec<_> = found.into_iter().take(max).collect();
        self.unread.set(self.unread.get().saturating_sub(1));
        json!({"total": total, "objects": found, "unread": self.unread.get()})
    }

    fn photo_months(&self) -> Value {
        let all = self.photos();
        let made = self.pictures_made.unwrap_or(all.len()).min(all.len());
        // Another number for every other set of photos.
        let at = all.iter().fold(1u64, |sum, id| {
            sum.wrapping_mul(31)
                .wrapping_add(crate::folder::fingerprint(id))
                >> 1
        });
        json!({"at": at, "made": made, "total": all.len(), "waiting": all.len() - made, "looked": !self.still_looks,
            "can_draw": true, "heic": self.draws_heic, "months": self.months})
    }

    fn free(&self, folder: &str, name: &str) -> String {
        let id = format!("{folder}/{name}");
        if !self.has(&id) {
            return id;
        }
        let children: Vec<_> = self
            .children(folder)
            .iter()
            .map(|id| names::last_part(id).to_lowercase())
            .collect();
        format!(
            "{folder}/{}",
            names::free(name, |name| children.iter().any(|child| child == name))
        )
    }

    /// Everything at `from` stands at `to` now, or also there.
    fn carry(&mut self, from: &str, to: &str, keeps: bool) {
        let inside = self
            .tree
            .range(from.to_string()..)
            .take_while(|(id, _)| id.starts_with(from));
        let inside: Vec<String> = inside
            .map(|(id, _)| id.clone())
            .filter(|id| names::within(id, from))
            .collect();
        for id in inside {
            let mut node = if keeps {
                self.tree[&id].clone()
            } else {
                self.tree.remove(&id).unwrap()
            };
            node.revision = self.number();
            self.tree.insert(format!("{to}{}", &id[from.len()..]), node);
        }
    }

    fn find(&self, params: &Value, key: &str) -> Result<String, Refused> {
        let id = params[key]
            .as_str()
            .ok_or_else(|| Refused::invalid(format!("{key} is missing")))?;
        let revision = params["revision"].as_str();
        match self.tree.get(id) {
            None => Err(Refused::not_found("this item is no longer there")),
            Some(_) if revision.is_some_and(|known| known != self.revision(id)) => {
                Err(Refused::conflict("the item changed"))
            }
            Some(_) => Ok(id.into()),
        }
    }

    fn one(&mut self, operation: &str, params: &Value) -> Result<Value, Refused> {
        if matches!(
            operation,
            "delete" | "empty-trash" | "publish" | "unpublish"
        ) && self.says_no
        {
            return Err(Refused::denied("the person said no"));
        }
        let text = |key: &str| params[key].as_str().map(str::to_string);
        let answer = |home: &Self, id: &str| Ok(json!({"object": home.object(id)}));
        match operation {
            "places" if self.no_places => Ok(json!({"places": []})),
            "places" => {
                let place = |name: &str, path: &str| json!({"id": format!("{ROOT}{path}"), "name": name, "kind": name.to_lowercase()});
                let names = ["Desktop", "Documents", "Pictures", "Downloads", "Public"];
                let mut places = vec![place("Home", "")];
                places.extend(names.iter().map(|name| place(name, &format!("/{name}"))));
                places.push(
                    json!({"id": "localhost://WebSpaces", "name": "Spaces", "kind": "spaces"}),
                );
                places.push(place("Trash", "/.Trash"));
                Ok(json!({ "places": places }))
            }
            "list" if params["find"].is_string() => Ok(self.search(params)),
            "list" => {
                let id = text("id").unwrap_or_default();
                if id != "localhost://WebSpaces" {
                    self.find(params, "id")?;
                }
                let children = self.children(&id);
                let from = params["from"].as_u64().unwrap_or(0) as usize;
                let max = params["max"].as_u64().unwrap_or(500) as usize;
                if max > 500 || self.fits.is_some_and(|fits| max > fits) {
                    return Err(Refused::invalid("the answer does not fit"));
                }
                let objects: Vec<_> = children
                    .iter()
                    .skip(from)
                    .take(max)
                    .map(|id| self.object(id))
                    .collect();
                let mut answer = json!({"id": id, "total": children.len(), "objects": objects});
                if self.unsure {
                    answer["unsure"] = json!(true);
                }
                Ok(answer)
            }
            "look" => {
                let id = self.find(params, "id")?;
                let mut answer = answer(self, &id)?;
                if self.unsure && self.tree[&id].kind == "file" {
                    answer["unsure"] = json!(true);
                }
                Ok(answer)
            }
            "open" if self.shared.contains_key(&text("id").unwrap_or_default()) => {
                let bytes = self.shared[&text("id").unwrap()].clone();
                let grant = self.grant(&bytes);
                let file = json!({"resource": format!("{}{grant}", words::GIVEN), "name": "bafy1", "size": bytes.len(), "media_type": "text/plain"});
                Ok(json!({ "file": file }))
            }
            "open" => {
                let id = self.find(params, "id")?;
                let node = self.tree[&id].clone();
                let grant = self.grant(&node.bytes);
                let name = names::last_part(&id);
                let file = json!({"resource": format!("{}{grant}", words::GIVEN), "name": name, "size": node.bytes.len(), "media_type": node.media_type});
                Ok(json!({ "file": file }))
            }
            "show" => {
                let id = self.find(params, "id")?;
                self.apps
                    .push((text("with").unwrap_or_default(), json!({ "id": id })));
                Ok(json!({}))
            }
            "photo-months" => Ok(self.photo_months()),
            "photos" => {
                let now = self.photo_months();
                if params["at"]
                    .as_u64()
                    .is_some_and(|at| json!(at) != now["at"])
                {
                    return Err(Refused::conflict("the photos changed"));
                }
                let from = params["from"].as_u64().unwrap_or(0) as usize;
                let max = params["max"].as_u64().unwrap_or(200) as usize;
                assert!(max <= 500);
                let all = self.photos();
                let made = self.pictures_made.unwrap_or(all.len());
                let photo = |(at, id): (usize, &String)| {
                    let node = &self.tree[id];
                    json!({
                        "id": id, "name": names::last_part(id), "mark": node.revision,
                        "revision": (at < made).then(|| self.revision(id)),
                        "at": node.modified_at, "sure": true,
                        "shown": if at < made { "whole" } else { "waiting" }, "media_type": node.media_type,
                        "width": 4000, "height": 3000, "size": node.bytes.len(), "can_turn": true,
                    })
                };
                let part = all.iter().enumerate().skip(from).take(max).map(photo);
                let part: Vec<_> = part.collect();
                Ok(json!({"at": now["at"], "from": from, "total": all.len(), "photos": part}))
            }
            "turn-photo" => {
                let id = self.find(params, "id")?;
                let revision = self.number();
                self.tree.get_mut(&id).unwrap().revision = revision;
                let photos = self.one("photos", &json!({}))?;
                let mut photos = photos["photos"].as_array().unwrap().iter();
                Ok(json!({"photo": photos.find(|photo| photo["id"] == id).unwrap()}))
            }
            "share-with" => {
                let id = self.find(params, "id")?;
                self.sheets.push(id);
                Ok(json!({}))
            }
            "changes" => Ok(json!({"at": self.number(), "changed": self.changed})),
            "make-folder" | "make-file" => {
                let id = format!("{}/{}", self.find(params, "in")?, text("name").unwrap());
                if self.has(&id) {
                    return Err(Refused::conflict("the name is taken"));
                }
                match operation {
                    "make-folder" => self.folder(&id),
                    _ => self.file(&id, "text/plain", b""),
                }
                answer(self, &id)
            }
            "rename" => {
                let id = self.find(params, "id")?;
                let to = format!("{}/{}", names::parent(&id), text("name").unwrap());
                self.carry(&id, &to, false);
                if std::mem::take(&mut self.lose_rename_reply) {
                    return Err(Refused::unavailable("the answer was lost"));
                }
                answer(self, &to)
            }
            "move" | "copy" => {
                let id = self.find(params, "id")?;
                if self.tree[&id].more["stays"] == true {
                    return Err(Refused::invalid("Home cannot move this file"));
                }
                let to = self.free(
                    &self.find(&json!({"id": params["to"]}), "id")?,
                    names::last_part(&id),
                );
                self.carry(&id, &to, operation == "copy");
                answer(self, &to)
            }
            "trash" => {
                let id = self.find(params, "id")?;
                if self.tree[&id].shared {
                    return Err(Refused::invalid(
                        "stop sharing this file before deleting it",
                    ));
                }
                let to = self.free(&format!("{ROOT}/.Trash"), names::last_part(&id));
                self.carry(&id, &to, false);
                self.tree.get_mut(&to).unwrap().was_in = Some(names::parent(&id).into());
                answer(self, &to)
            }
            "restore" => {
                let id = self.find(params, "id")?;
                let was_in = self.tree[&id]
                    .was_in
                    .clone()
                    .filter(|folder| self.has(folder));
                let folder = was_in.unwrap_or_else(|| format!("{ROOT}/Documents"));
                let to = self.free(&folder, names::last_part(&id));
                self.carry(&id, &to, false);
                self.tree.get_mut(&to).unwrap().was_in = None;
                answer(self, &to)
            }
            "delete" => {
                let id = self.find(params, "id")?;
                self.tree.retain(|other, _| !names::within(other, &id));
                Ok(json!({}))
            }
            "empty-trash" => {
                let trash = format!("{ROOT}/.Trash");
                assert!(params["revision"].is_string(), "which Trash is it?");
                let seen = json!({"id": trash, "revision": params["revision"]});
                self.find(&seen, "id")?;
                let all = self.children(&trash);
                if all.is_empty() {
                    return Err(Refused::invalid("Trash is empty."));
                }
                // What Home did not finish moving stays.
                let whole = |id: &String| self.tree[id].more["unfinished"] != true;
                let (gone, stays): (Vec<_>, Vec<_>) = all.into_iter().partition(whole);
                let gone = |id: &str| gone.iter().any(|it| names::within(id, it));
                let before = self.tree.len();
                self.tree.retain(|id, _| !gone(id));
                let mut done = json!({"count": before - self.tree.len()});
                if !stays.is_empty() {
                    let names: Vec<_> = stays.iter().map(|id| names::last_part(id)).collect();
                    done["stays"] = json!(names);
                }
                Ok(done)
            }
            "publish" | "unpublish" => {
                let id = self.find(params, "id")?;
                self.tree.get_mut(&id).unwrap().shared = operation == "publish";
                answer(self, &id)
            }
            "repair" => self.find(params, "id").and_then(|id| answer(self, &id)),
            "extract" => {
                let id = self.find(params, "id")?;
                let to = self.free(
                    names::parent(&id),
                    names::last_part(&id).split('.').next().unwrap(),
                );
                self.folder(&to);
                answer(self, &to)
            }
            "keep" => {
                let folder = self.find(params, "in")?;
                let id = format!("{folder}/{}", text("name").unwrap());
                if self.has(&id) {
                    return Err(Refused::conflict("the name is taken"));
                }
                let file = text("file").unwrap_or_default();
                let given = file.strip_prefix(words::GIVEN);
                let bytes = given.and_then(|file| self.grants.remove(file));
                self.file(
                    &id,
                    "text/plain",
                    &bytes.ok_or_else(|| Refused::denied("this file is not yours"))?,
                );
                answer(self, &id)
            }
            "status" => Ok(json!({"lines": [{"label": "Copies left", "value": "3"}]})),
            other => Err(Refused::not_found(format!(
                "library has no operation named {other}"
            ))),
        }
    }

    fn answer(&mut self, operation: &str, params: &Value) -> Result<Value, Refused> {
        self.calls.push((operation.into(), params.clone()));
        if self.lacks.contains(operation) {
            return Err(Refused::not_found(format!(
                "library has no operation named {operation}"
            )));
        }
        self.refuse(operation)?;
        if self.tells && ["keep", "trash", "rename"].contains(&operation) {
            self.event(0, None, Happening::ServiceChanged("library".into()));
        }
        if let Some(nonsense) = self.nonsense.get(operation) {
            return Ok(nonsense.clone());
        }
        let Some(ids) = params["ids"].as_array().cloned() else {
            return self.one(operation, params);
        };
        match operation {
            "compress" => {
                let first = ids[0].as_str().unwrap();
                let name = if ids.len() == 1 {
                    format!("{}.zip", names::last_part(first))
                } else {
                    "Archive.zip".into()
                };
                let id = self.free(names::parent(first), &name);
                self.file(&id, "application/zip", b"zip");
                Ok(json!({"object": self.object(&id)}))
            }
            "pack" => {
                let first = ids
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| Refused::invalid("library selected archive requires items"))?;
                let parent = names::parent(first);
                if ids
                    .iter()
                    .any(|id| id.as_str().is_none_or(|id| names::parent(id) != parent))
                {
                    return Err(Refused::invalid(
                        "library selected archive entries must share one parent folder",
                    ));
                }
                let grant = self.grant(b"packed");
                let ending = params["as"].as_str().unwrap();
                let name = format!("Documents.{ending}");
                Ok(
                    json!({"file": {"resource": format!("{}{grant}", words::GIVEN), "name": name, "size": 6, "media_type": "application/zip"}}),
                )
            }
            _ if self.lacks.contains("ids") => Err(Refused::invalid("id is missing")),
            _ => {
                let (mut objects, mut refused) = (Vec::new(), Vec::new());
                let revisions = params["revisions"].as_array().cloned().unwrap_or_default();
                for (at, id) in ids.iter().enumerate() {
                    let mut one = params.clone();
                    one["id"] = id.clone();
                    if let Some(revision) = revisions.get(at) {
                        one["revision"] = revision.clone();
                    }
                    match self.one(operation, &one) {
                        Err(why) if why.said == "the person said no" => return Err(why),
                        Err(why) => {
                            let kind = json!(format!("{:?}", why.why).to_lowercase());
                            refused.push(json!({"id": id, "why": why.said, "kind": kind}))
                        }
                        Ok(answer) => objects.extend(answer.get("object").cloned()),
                    }
                }
                Ok(json!({"objects": objects, "refused": refused}))
            }
        }
    }

    /// What the test wants refused now.
    fn refuse(&mut self, operation: &str) -> Answer {
        self.rested += self.takes.get(operation).copied().unwrap_or_default();
        let found = self
            .refuses
            .iter_mut()
            .find(|(name, _, times)| *name == operation && *times > 0);
        match found {
            Some((_, refused, times)) => {
                *times -= 1;
                Err(refused.clone())
            }
            None => Ok(()),
        }
    }

    /// Home has news about the photos for the app that waits for them.
    pub fn photo_news(&mut self) {
        let (task, params) = self.waits_for_photos.take().expect("somebody waits");
        self.does_task(task, "photo-months", &params);
    }

    pub fn end(&mut self, task: u64, ending: Ending) {
        self.running.remove(&task);
        self.event(0, None, Happening::Ended(task, ending));
    }

    /// Words that a person never sees, in any screen of any test.
    fn read_by_a_person(&self, element: &Element) {
        let words = format!("{:?}", element.body);
        for hidden in [
            "nternet", "etwork", "arrier", "DID", "rovider", "untime", "grant",
        ] {
            let own = matches!(&element.body, Body::Image(_)) && hidden == "grant";
            assert!(own || !words.contains(hidden), "{hidden} in {words}");
        }
    }

    fn present(&mut self, window: u32, screen: Vec<Element>) -> Answer {
        check_screen(&screen).unwrap();
        screen
            .iter()
            .for_each(|element| self.read_by_a_person(element));
        if window == 0 {
            self.drawn.push(screen.clone());
        }
        self.screens.insert(window, screen);
        Ok(())
    }

    fn start(&mut self, operation: &str, params: Value) -> u64 {
        let task = self.number();
        if operation == "photo-months" {
            self.waits_for_photos = Some((task, params));
            self.running.insert(task);
            return task;
        }
        if self.slow {
            self.calls.push((operation.into(), params.clone()));
            self.running.insert(task);
            self.begun = (operation.into(), params);
            return task;
        }
        self.does_task(task, operation, &params);
        task
    }

    /// A slow Home does what it was asked for last, to its end.
    pub fn finish(&mut self) {
        let task = *self.running.last().expect("a task under way");
        let (operation, params) = std::mem::take(&mut self.begun);
        self.does_task(task, &operation, &params);
    }

    /// Home saved the file and took its grant, but the task still awaits the lookup.
    pub fn keep_before_stop(&mut self) {
        let (operation, params) = std::mem::take(&mut self.begun);
        assert_eq!(operation, "keep");
        self.one("keep", &params).unwrap();
    }

    fn does_task(&mut self, task: u64, operation: &str, params: &Value) {
        match self.answer(operation, params) {
            Err(refused) => {
                self.failed.insert(task, refused.clone());
                self.end(task, Ending::Failed(refused));
            }
            Ok(answer) => {
                let bytes = answer.to_string().into_bytes();
                self.end(task, Ending::Done(bytes.len() as u64));
                self.tasks.insert(task, bytes);
            }
        }
    }

    fn does(&mut self, call: Call, bytes: Vec<u8>) -> Answer<(Reply, Vec<u8>)> {
        self.steps += 1;
        while let Some((_, what)) = self.cues.pop_front_if(|(at, _)| *at <= self.steps) {
            self.on_cue(what);
        }
        let done = Ok((Reply::Nothing, Vec::new()));
        let number = |number: u64| Ok((Reply::Number(number), Vec::new()));
        match call {
            Call::Present { window, elements } => {
                self.present(window, elements)?;
                done
            }
            Call::Change { window, edits } => {
                let screen = edited(self.screens[&window].clone(), edits).unwrap();
                self.present(window, screen)?;
                done
            }
            Call::PutRows { window, part } => {
                check_part(&part).unwrap();
                let kept = self.rows.entry((window, part.id)).or_default();
                if kept.0 != part.version {
                    *kept = (part.version, BTreeMap::new());
                }
                kept.1.extend((part.first..).zip(part.rows));
                done
            }
            Call::OpenWindow { .. } if self.windows == 7 => {
                Err(Refused::unavailable("an app has at most 8 windows"))
            }
            Call::OpenWindow { window } => {
                self.windows += 1;
                self.titles.insert(self.windows, window.title);
                number(self.windows.into())
            }
            Call::NameWindow { window, title } => {
                check_label(&title, "the title").unwrap();
                self.titles.insert(window, title);
                done
            }
            Call::Focus { window, id } => {
                assert!(
                    self.screens[&window].iter().any(|element| element.id == id),
                    "{id} is not there"
                );
                self.focused.push(id);
                done
            }
            Call::ReadText { window, id, .. } => {
                assert!(self.screens[&window].iter().any(|element| element.id == id));
                let text = self.texts.entry((window, id)).or_default().clone();
                let (revision, total) = (text.len() as u64, text.len() as u32);
                Ok((
                    Reply::Text(TextPart {
                        revision,
                        total,
                        text,
                    }),
                    Vec::new(),
                ))
            }
            Call::WriteText {
                window,
                id,
                seen,
                from,
                to,
            } => {
                let kept = self.texts.get_mut(&(window, id)).unwrap();
                assert!(seen == kept.len() as u64 && bytes.len() <= MAX_TEXT_PART);
                check_places(kept, from, to).unwrap();
                kept.replace_range(
                    from as usize..to as usize,
                    std::str::from_utf8(&bytes).unwrap(),
                );
                number(kept.len() as u64)
            }
            Call::Ask { service, operation } => {
                assert_eq!(service, Service::Library);
                let slow = [
                    "delete",
                    "empty-trash",
                    "publish",
                    "unpublish",
                    "pack",
                    "keep",
                ];
                assert!(!slow.contains(&operation.as_str()), "{operation} is a task");
                let params = serde_json::from_slice(&bytes).unwrap();
                let answer = self.answer(&operation, &params)?.to_string();
                assert!(answer.len() <= MAX_ANSWER);
                Ok((Reply::Bytes, answer.into_bytes()))
            }
            Call::StartTask {
                work: Work::Service { operation, .. },
            } => {
                let params = serde_json::from_slice(&bytes).unwrap();
                number(self.start(&operation, params))
            }
            // Nothing has come of it so far.
            Call::ReadTask { task, .. } if self.running.contains(&task) => {
                Ok((Reply::Bytes, Vec::new()))
            }
            Call::ReadTask { task, .. } if self.failed.contains_key(&task) => {
                Err(self.failed.remove(&task).expect("the reason"))
            }
            Call::ReadTask { task, from, .. } => {
                let bytes = self
                    .tasks
                    .get(&task)
                    .ok_or_else(|| Refused::not_found("no such task"))?;
                // Small parts, so that they have to be put together.
                let part: Vec<_> = bytes
                    .iter()
                    .skip(from as usize)
                    .take(700)
                    .copied()
                    .collect();
                // Home releases a finished task only at the end of its result.
                if part.is_empty() {
                    self.tasks.remove(&task);
                }
                Ok((Reply::Bytes, part))
            }
            Call::CancelTask { task } if self.tasks.contains_key(&task) => {
                Err(Refused::not_found("this task has ended"))
            }
            Call::CancelTask { task } => {
                assert!(self.running.contains(&task));
                self.end(task, Ending::Cancelled);
                done
            }
            Call::ReadFile { file, from, max } => {
                assert!(max as usize <= MAX_PART);
                self.refuse("read-file")?;
                let bytes = self
                    .grants
                    .get(&file)
                    .ok_or_else(|| Refused::denied("this file is not yours"))?;
                Ok((
                    Reply::Bytes,
                    bytes
                        .iter()
                        .skip(from as usize)
                        .take(max as usize)
                        .copied()
                        .collect(),
                ))
            }
            Call::StartSave { press, file } => {
                check_file_name(&file.name).unwrap();
                check_media_type(&file.media_type).unwrap();
                self.use_press(press)?;
                self.refuse("start-save")?;
                let (save, empty) = (self.number(), file.size == 0);
                self.saves.insert(save, (file, Vec::new()));
                if empty {
                    self.settle(save);
                }
                number(save)
            }
            Call::PutSave { save, from } => {
                self.put_save(save, from, &bytes)?;
                done
            }
            Call::CancelSave { save } => {
                self.saves
                    .remove(&save)
                    .ok_or_else(|| Refused::not_found("no such save"))?;
                done
            }
            Call::Copy { press } => {
                self.use_press(Some(press))?;
                self.copied.push(String::from_utf8(bytes).unwrap());
                done
            }
            other => panic!("Library does not need {other:?}"),
        }
    }

    fn use_press(&mut self, press: Option<u64>) -> Answer {
        let good = press.is_some_and(|press| self.presses.remove(&press));
        good.then_some(())
            .ok_or_else(|| Refused::denied(NEEDS_PRESS))
    }

    fn put_save(&mut self, save: u64, from: u64, part: &[u8]) -> Answer {
        assert!(!part.is_empty() && part.len() <= MAX_PART);
        let (file, bytes) = self
            .saves
            .get_mut(&save)
            .ok_or_else(|| Refused::not_found("no such save"))?;
        assert_eq!(from as usize, bytes.len());
        bytes.extend(part);
        if bytes.len() as u64 == file.size {
            self.settle(save);
        }
        Ok(())
    }

    /// Every byte is there.
    fn settle(&mut self, save: u64) {
        let (file, bytes) = self.saves.remove(&save).unwrap();
        let size = file.size;
        if matches!(file.target, Target::Library) {
            let id = format!("{ROOT}/Pictures/{}", file.name);
            self.file(&id, "text/plain", &bytes);
        }
        self.saved.push((file, bytes));
        self.end(save, Ending::Done(size));
    }
}

/// The app's side of a [`Fake`], and the events for it.
#[derive(Clone)]
pub struct Seat(pub Rc<RefCell<Fake>>);

impl Home for Seat {
    async fn call(&self, call: Call, bytes: Vec<u8>) -> Answer<(Reply, Vec<u8>)> {
        self.0.borrow_mut().does(call, bytes)
    }

    async fn allow(&self, resource: &str, action: &str, reason: &str) -> Answer<Grant> {
        let home = self.0.borrow();
        if let Some(file) = resource.strip_prefix(words::GIVEN) {
            assert!(home.grants.contains_key(file), "no such file: {file}");
            return Ok(Grant {
                id: file.into(),
                resource: resource.into(),
            });
        }
        assert_eq!(resource, FILES);
        assert!(
            !reason.is_empty() && !home.screens.is_empty(),
            "the person sees why before they are asked"
        );
        match home.allows.contains(&action) {
            true => Ok(Grant {
                id: format!("right to {action}"),
                resource: resource.into(),
            }),
            false => Err(Refused::denied("the person said no")),
        }
    }

    async fn invoke(&self, _: &str, operation: &str, _: &str, _: Vec<u8>) -> Answer<Vec<u8>> {
        panic!("Library asks no provider: {operation}")
    }

    async fn run_part(&self, name: &str, _: Vec<u8>) -> Answer<Vec<u8>> {
        panic!("Library has no part {name}")
    }

    async fn sleep(&self, milliseconds: u64) {
        let mut home = self.0.borrow_mut();
        home.rested += milliseconds as usize;
        assert!(home.rested < 1_000_000, "the app never comes to rest");
        let ends = home.slow_until.is_some_and(|until| home.rested >= until);
        if ends && !home.running.is_empty() {
            home.finish();
        }
    }

    fn now(&self) -> u64 {
        self.0.borrow().rested as u64
    }

    fn random(&self, bytes: u32) -> Vec<u8> {
        vec![4; bytes as usize]
    }

    fn identity(&self) -> IdentityContext {
        panic!("Library does not ask who the person is")
    }

    fn info(&self) -> RuntimeInfo {
        RuntimeInfo::default()
    }
}

/// Everything that waits, and the end when the app has nothing to do either.
impl Events for Seat {
    async fn next(&mut self, wait: bool) -> Option<Vec<Event>> {
        let mut home = self.0.borrow_mut();
        if home.over {
            return None;
        }
        let many = home.events.len().min(64);
        let batch: Vec<Event> = home.events.drain(..many).collect();
        // Home's page shows what the person did before the app hears of it.
        for event in &batch {
            if let Event::Did(did) = event {
                home.over |= did.window == 0 && did.what == Happening::WindowClosed;
                if let Some(screen) = home.screens.get_mut(&did.window) {
                    words::follow(screen, &did.what);
                }
            }
        }
        (many > 0 || !wait).then_some(batch)
    }
}
