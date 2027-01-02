//! The list of conversations: projects with theirs below them, then the pinned
//! ones, then the others.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use serde_json::{json, Value};

use crate::app::{Asked, Assistant, Step, View};
use crate::data::{self, words, Fields};
use crate::home::{Home, Tone, MAX_LINE};
use crate::workspace::{self, Chat, Document, Project, Wanted};

/// Letters in the name that a person gives a conversation or a project.
const MAX_NAME: usize = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    Project { place: usize, unfolded: bool },
    Chat { place: usize, level: u8 },
}

#[derive(Debug, Default)]
pub struct List {
    pub version: u64,
    pub find: String,
    folded: HashSet<String>,
    entries: Vec<Entry>,
    new: bool,
    /// What stands in the rows, to know whether they are other ones.
    shows: u64,
}

/// A name for a row. Names of old conversations can be longer than a key.
pub fn key(id: &str) -> String {
    match id.len() <= 120 && !id.contains(char::is_control) {
        true => id.to_string(),
        false => format!("long:{}:{}", data::content_mark(id), id.len()),
    }
}

impl List {
    /// Something in it may be another one now.
    pub fn changed(&mut self) {
        self.new = true;
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Home asks for the rows of a new version, and until they are there it
    /// knows no row that a person could press. So a version goes up only when
    /// a row is another one. `writes` are the conversations with an answer
    /// under way.
    pub fn refresh(&mut self, document: &Document, writes: &[&str]) {
        if !std::mem::take(&mut self.new) {
            return;
        }
        self.arrange(document);
        let mut hasher = DefaultHasher::new();
        for entry in &self.entries {
            match *entry {
                Entry::Project { place, unfolded } => {
                    let project = &document.projects[place];
                    (&project.id, &project.title, unfolded).hash(&mut hasher);
                }
                Entry::Chat { place, level } => {
                    let chat = &document.chats[place];
                    let writes = writes.contains(&chat.id.as_str());
                    (&chat.id, &chat.head, level, writes).hash(&mut hasher);
                }
            }
        }
        let shows = hasher.finish();
        if self.version == 0 || shows != self.shows {
            self.version += 1;
        }
        self.shows = shows;
    }

    fn arrange(&mut self, document: &Document) {
        self.entries.clear();
        let wanted = Wanted::of(&self.find);
        if !self.find.trim().is_empty() {
            let chats = document.chats.iter().enumerate();
            let found = chats.filter(|(_, chat)| workspace::finds(chat, &wanted));
            self.entries
                .extend(found.map(|(place, _)| Entry::Chat { place, level: 0 }));
            return;
        }
        let own = |chat: &Chat| {
            let project = chat.head.project.as_deref()?;
            document
                .projects
                .iter()
                .position(|other| other.id == project)
        };
        let mut inside: Vec<Vec<usize>> = vec![Vec::new(); document.projects.len()];
        let mut alone: [Vec<usize>; 3] = Default::default();
        for (place, chat) in document.chats.iter().enumerate() {
            if chat.head.archived {
                continue;
            }
            match (own(chat), chat.head.pinned, chat.head.earlier) {
                (Some(project), ..) => inside[project].push(place),
                (None, true, _) => alone[0].push(place),
                (None, false, false) => alone[1].push(place),
                (None, false, true) => alone[2].push(place),
            }
        }
        for (place, mut chats) in inside.into_iter().enumerate() {
            let unfolded = !self.folded.contains(&document.projects[place].id);
            self.entries.push(Entry::Project { place, unfolded });
            if unfolded {
                chats.sort_by_key(|place| !document.chats[*place].head.pinned);
                let below = chats
                    .into_iter()
                    .map(|place| Entry::Chat { place, level: 1 });
                self.entries.extend(below);
            }
        }
        let alone = alone.into_iter().flatten();
        self.entries
            .extend(alone.map(|place| Entry::Chat { place, level: 0 }));
    }
}

/// What can be done with one conversation, from its row or from its own menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deed {
    Pin,
    Move,
    Rename,
    Copy,
    Archive,
    AsText,
    AsData,
    Delete,
}

impl Deed {
    pub const ALL: [(Self, &'static str); 8] = [
        (Self::Pin, "pin"),
        (Self::Move, "move"),
        (Self::Rename, "rename"),
        (Self::Copy, "copy"),
        (Self::Archive, "archive"),
        (Self::AsText, "as-text"),
        (Self::AsData, "as-data"),
        (Self::Delete, "delete"),
    ];

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .find(|(_, own)| *own == name)
            .map(|(deed, _)| *deed)
    }
}

impl Assistant {
    pub fn chat_of(&self, row: &str) -> Option<&Chat> {
        self.work.now.chats.iter().find(|chat| key(&chat.id) == row)
    }

    pub fn project_of(&self, row: &str) -> Option<&Project> {
        let row = row.strip_prefix("project:")?;
        self.work
            .now
            .projects
            .iter()
            .find(|project| key(&project.id) == row)
    }

    pub fn fold(&mut self, row: &str, unfolded: bool) {
        let Some(id) = self.project_of(row).map(|project| project.id.clone()) else {
            return;
        };
        match unfolded {
            true => self.list.folded.remove(&id),
            false => self.list.folded.insert(id),
        };
        self.list.changed();
    }

    pub async fn do_with_chat(
        &mut self,
        home: &impl Home,
        id: &str,
        deed: Deed,
        press: Option<u64>,
    ) {
        self.capture();
        let Some(head) = self.work.now.chat(id).map(|chat| chat.head.clone()) else {
            return self.say("This conversation is not there any more.", Tone::Warning);
        };
        let id = id.to_string();
        match deed {
            Deed::Pin => self.change_chat(&id, |fields| {
                fields.insert("pinned".into(), (!head.pinned).into());
            }),
            Deed::Move => {
                let project = head.project.and_then(|id| {
                    let mut projects = self.work.now.projects.iter();
                    projects
                        .any(|project| project.id == id)
                        .then(|| format!("project:{}", key(&id)))
                });
                self.name = project.unwrap_or_else(|| "none".into());
                self.asked = Some(Asked::MoveChat(id));
            }
            Deed::Rename => {
                self.name = head.title;
                self.asked = Some(Asked::RenameChat(id));
            }
            Deed::Delete => self.asked = Some(Asked::DeleteChat(id)),
            Deed::Copy => self.copy_chat(home, &id),
            Deed::Archive => {
                self.change_chat(&id, |fields| {
                    fields.insert("archived".into(), (!head.archived).into());
                });
                let said = match head.archived {
                    true => "The conversation is back in the list.",
                    false => "Put away. Search for \u{201c}archived:\u{201d} to find it again.",
                };
                self.say(said, Tone::Good);
                if !head.archived && self.open_id() == id {
                    self.show_another(home, &id);
                }
            }
            Deed::AsText | Deed::AsData => {
                let text = deed == Deed::AsText;
                self.write_out(home, &id, text, press).await;
            }
        }
    }

    /// After the open conversation went away.
    fn show_another(&mut self, home: &impl Home, gone: &str) {
        let chats = self.work.now.chats.iter();
        let mut other = chats.filter(|chat| !chat.head.archived && chat.id != gone);
        match other.next().map(|chat| chat.id.clone()) {
            Some(next) => self.show_chat(&next),
            None => {
                let id = self.new_id(home, "s");
                self.blank_chat(id);
            }
        }
    }

    /// A copy to go on in another way from here.
    fn copy_chat(&mut self, home: &impl Home, id: &str) {
        let Some(chat) = self.work.now.chat(id) else {
            return;
        };
        let mut fields = match chat.fields() {
            Ok(fields) => fields,
            Err(why) => return self.say(why, Tone::Bad),
        };
        let title = words(&fields, "title").trim_end();
        let title = title.strip_suffix("(fork)").unwrap_or(title).trim_end();
        let title = format!("{title} (fork)");
        let new = self.new_id(home, "s");
        fields.insert("id".into(), new.clone().into());
        fields.insert("title".into(), title.into());
        fields.insert("group".into(), "Today".into());
        fields.insert("pinned".into(), false.into());
        fields.insert("archived".into(), false.into());
        fields.insert("forkedFrom".into(), id.into());
        fields.remove("recoveryIdentity");
        self.time().stamp(&mut fields, "updatedAt");
        if let Some(Value::Object(turn)) = fields.get_mut("lastTurn") {
            // An answer under way belongs to the first one alone.
            turn.insert("attachmentAllowed".into(), false.into());
        }
        match Chat::from_fields(&fields) {
            Ok(chat) => self.work.now.chats.insert(0, chat),
            Err(why) => return self.say(why, Tone::Bad),
        }
        self.list.changed();
        self.show_chat(&new);
    }

    pub fn delete_chat(&mut self, home: &impl Home, id: &str) {
        self.capture();
        let ends = self.lives.iter().filter(|live| live.chat == id);
        let mut ends: Vec<String> = ends.filter_map(|live| live.run.clone()).collect();
        // One that this window does not follow would go on for nobody.
        let fields = self.work.now.chat(id).and_then(|chat| chat.fields().ok());
        let turn = fields.as_ref().and_then(crate::turn::turn);
        if let Some(turn) = turn.filter(|turn| workspace::open_turn(turn)) {
            let run = words(turn, "providerRunId").to_string();
            if !run.is_empty() && !ends.contains(&run) {
                ends.push(run);
            }
        }
        for run in ends {
            self.later(Step::End(run));
        }
        self.lives.retain(|live| live.chat != id);
        let was_open = self.open_id() == id;
        if was_open {
            // Nothing of it is written back by the next save.
            self.open = None;
            self.queue.clear();
            self.take_draft(None);
        }
        self.work.now.chats.retain(|chat| chat.id != id);
        self.list.changed();
        self.touched();
        if was_open {
            self.show_another(home, id);
        }
    }

    pub fn new_project(&mut self, home: &impl Home, name: &str, chat: Option<String>) {
        let id = self.new_id(home, "proj");
        let mut fields = Fields::new();
        fields.insert("id".into(), id.clone().into());
        fields.insert("title".into(), name.into());
        fields.insert("rootRef".into(), Value::Null);
        self.time().stamp(&mut fields, "createdAt");
        match Project::of(data::text_of(&Value::Object(fields)).into()) {
            Ok(project) => self.work.now.projects.insert(0, project),
            Err(why) => return self.say(why, Tone::Bad),
        }
        // Today's page puts the open conversation in when it has no project.
        self.capture();
        let chat = chat.or_else(|| {
            let open = self.work.now.chat(self.open_id())?;
            open.head.project.is_none().then(|| open.id.clone())
        });
        if let Some(chat) = chat {
            self.move_chat(&chat, Some(&id));
        }
        self.list.changed();
        self.touched();
    }

    pub fn move_chat(&mut self, chat: &str, project: Option<&str>) {
        self.change_chat(chat, |fields| {
            fields.insert("projectId".into(), project.into());
        });
    }

    pub fn rename_project(&mut self, id: &str, name: &str) {
        let projects = &mut self.work.now.projects;
        let Some(project) = projects.iter_mut().find(|project| project.id == id) else {
            return;
        };
        if let Ok(Value::Object(mut fields)) = data::parse(&project.raw) {
            fields.insert("title".into(), name.into());
            if let Ok(renamed) = Project::of(data::text_of(&Value::Object(fields)).into()) {
                *project = renamed;
            }
        }
        self.list.changed();
        self.touched();
    }

    /// The project goes, its conversations stay.
    pub fn remove_project(&mut self, id: &str) {
        self.capture();
        self.work.now.projects.retain(|project| project.id != id);
        let chats = self.work.now.chats.iter();
        let inside = chats.filter(|chat| chat.head.project.as_deref() == Some(id));
        let inside: Vec<String> = inside.map(|chat| chat.id.clone()).collect();
        for chat in inside {
            self.move_chat(&chat, None);
        }
        self.list.changed();
        self.touched();
    }

    /// The answer to a dialog.
    pub async fn confirm(&mut self, home: &impl Home) {
        let Some(asked) = self.asked.clone() else {
            return;
        };
        let name = self.list_name();
        let named = !name.is_empty();
        match &asked {
            Asked::RenameChat(_) | Asked::NewProject(_) | Asked::RenameProject(_) if !named => {
                self.problem = "Write a name first.".into();
                return;
            }
            Asked::RenameChat(_) | Asked::NewProject(_) | Asked::RenameProject(_)
                if self.name_too_long().is_some() =>
            {
                self.problem = self.name_too_long().unwrap_or_default();
                return;
            }
            Asked::DeleteMessage(serial) => self.delete_message(*serial),
            Asked::Again(serial) => {
                if !self.answer_again_now(home, *serial) {
                    return;
                }
            }
            Asked::DeleteChat(id) => self.delete_chat(home, id),
            Asked::RenameChat(id) => self.change_chat(id, |fields| {
                fields.insert("title".into(), name.into());
            }),
            Asked::MoveChat(_) => {}
            Asked::NewProject(chat) => self.new_project(home, &name, chat.clone()),
            Asked::RenameProject(id) => self.rename_project(id, &name),
            Asked::RemoveProject(id) => self.remove_project(id),
            Asked::Text(writing) => {
                if !self.text_written(home, *writing).await {
                    return;
                }
            }
        }
        self.close_dialog();
    }

    pub fn close_dialog(&mut self) {
        self.asked = None;
        self.problem.clear();
        self.name.clear();
        self.writing = None;
        self.written = false;
        self.saving.unread = None;
        self.follow_start();
    }

    fn list_name(&self) -> String {
        data::label(&self.name, 200, "")
    }

    /// A name is never cut: the person makes it shorter.
    pub fn name_too_long(&self) -> Option<String> {
        if data::is_full(&self.name, MAX_LINE) {
            let said = format!("The field is full, and the end of the name may be missing. {MAX_NAME} letters fit. Shorten it.");
            return Some(said);
        }
        let letters = data::label(&self.name, usize::MAX, "").chars().count();
        let said = format!("This name has {letters} letters, and {MAX_NAME} fit. Shorten it.");
        (letters > MAX_NAME).then_some(said)
    }

    // ---- a conversation as a file ----

    async fn write_out(&mut self, home: &impl Home, id: &str, as_text: bool, press: Option<u64>) {
        let Some(chat) = self.work.now.chat(id) else {
            return;
        };
        let title = chat.head.title.clone();
        let (ending, kind, bytes) = match as_text {
            true => match chat.fields() {
                Ok(fields) => ("md", "text/markdown", as_markdown(&fields).into_bytes()),
                Err(why) => return self.say(why, Tone::Bad),
            },
            false => {
                let at = self.time().0;
                let before = json!({ "schema": "elastos.home.agent.session/v1", "exportedAt": at });
                let before = before.to_string();
                let before = before.trim_end_matches('}');
                let text = format!("{before},\"session\":{}}}\n", chat.raw);
                ("json", "application/json", text.into_bytes())
            }
        };
        let name = format!("{}.{ending}", file_name(&title));
        let file = (name.as_str(), kind, crate::home::Target::Device);
        self.file_out(home, press, file, &bytes).await;
    }
}

/// A name that every computer takes.
pub fn file_name(title: &str) -> String {
    let kept: String = title
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let mut name = String::new();
    for ch in kept.trim_matches('_').chars() {
        if ch != '_' || !name.ends_with('_') {
            name.push(ch);
        }
    }
    match data::cut(&name, 48).trim_matches('_') {
        "" => "chat".into(),
        name => name.into(),
    }
}

pub fn as_markdown(fields: &Fields) -> String {
    let mut lines = vec![format!("# {}", words(fields, "title")), String::new()];
    for message in workspace::messages(fields)
        .iter()
        .filter_map(Value::as_object)
    {
        let who = match words(message, "role") {
            "user" => "You",
            "agent" => "Assistant",
            _ => continue,
        };
        let thinking = words(message, "thinking");
        if !thinking.is_empty() && who == "Assistant" {
            lines.extend([
                "## Thinking".into(),
                String::new(),
                thinking.into(),
                String::new(),
            ]);
        }
        let text = workspace::message_text(message);
        lines.extend([
            format!("## {who}"),
            String::new(),
            text.into(),
            String::new(),
        ]);
    }
    lines.join("\n")
}

/// Where a person goes from the menu beside "New chat".
pub fn place(id: &str) -> Option<View> {
    Some(match id {
        "go-settings" | "menu-facts" => View::Settings(Default::default()),
        "go-pictures" => View::Pictures,
        "go-waiting" => View::Waiting,
        "go-agents" => View::Agents,
        "go-chat" => View::Chat,
        _ => return None,
    })
}
