//! What a person did on the screen, by the name of the element.

use serde_json::json;

use crate::app::{Asked, Assistant, GoingOut, Page, Step, View, Writing};
use crate::context;
use crate::data;
use crate::home::{
    Dropped, Ending, Given, Happening, Home, NewFile, Refused, Service, Target, Tone, Why,
    MAX_LINES, MAX_PART,
};
use crate::lines::{said, serial_of, Part};
use crate::list::{self, Deed};
use crate::models::Model;
use crate::screens::{model_item, LONG};

/// The most that Home puts on the clipboard at once.
const MAX_COPY: usize = 256 * 1024;

fn target_of(library: bool) -> Target {
    match library {
        true => Target::Library,
        false => Target::Device,
    }
}

/// Where the record has a text of the settings that is too long to be used.
pub fn too_long(key: &str) -> String {
    format!("{key}TooLong")
}

fn number_in(id: &str, before: &str) -> Option<u32> {
    id.strip_prefix(before)?.parse().ok()
}

impl Assistant {
    pub async fn person(&mut self, home: &impl Home, press: Option<u64>, what: Happening) {
        match what {
            Happening::Pressed(id) => self.pressed(home, press, &id).await,
            Happening::RowPressed(list, row, id) => {
                self.row_pressed(home, press, &list, &row, &id).await;
            }
            Happening::RowOpened(list, row) => match list.as_str() {
                "chats" => self.open_row(&row),
                "messages" => match serial_of(&row) {
                    Some((Part::Text, serial)) => self.read_message(serial),
                    Some((Part::Thought, serial)) => self.fold_thought(serial),
                    None => {}
                },
                "models" => self.model_row(&row),
                _ => {}
            },
            Happening::RowsChosen(list, rows) => {
                // One press opens; with the keyboard, choosing does the same.
                let [row] = &rows[..] else { return };
                match list.as_str() {
                    "chats" if *row != list::key(self.open_id()) => {
                        // A finger that rests on a row chooses it for its menu.
                        // The list stays in front of a person with a phone.
                        let shown = self.main_shown;
                        self.open_row(row);
                        self.main_shown = shown;
                    }
                    "models" => self.model_row(row),
                    _ => {}
                }
            }
            Happening::RowUnfolded(list, row, unfolded) => match (list.as_str(), serial_of(&row)) {
                ("chats", _) => self.fold(&row, unfolded),
                ("messages", Some((_, serial))) => self.fold_thought(serial),
                _ => {}
            },
            Happening::Typed(id, text) => self.wrote(&id, text),
            Happening::Edited(id, _) if id == "long-text" => {
                self.written = true;
                self.problem.clear();
                self.draft_touched();
            }
            Happening::FormSent(form, values) if form == "composer" => {
                let mut later = None;
                for value in values {
                    if let ("question", Given::Text(text)) = (value.id.as_str(), value.value) {
                        later = self.sent_from_field(&text);
                        self.composer.text = text;
                    }
                }
                self.send(home);
                if let Some(words) = later {
                    self.add_words(&words);
                }
            }
            Happening::Toggled(id, on) if id == "thoughts" => {
                self.work.now.set("reasoningVisible", on.into());
                self.lines.all_new();
                self.touched();
            }
            Happening::Chosen(id, keys) => {
                let Some(key) = keys.into_iter().next() else {
                    return;
                };
                match id.as_str() {
                    "asked-project" => self.name = key,
                    "painter" => {
                        let chosen = |model: &&Model| list::key(&model.id) == key;
                        let id = self.models.painters().find(chosen);
                        if let Some(id) = id.map(|model| model.id.clone()) {
                            self.choose_painter(&id);
                        }
                    }
                    _ => {}
                }
            }
            Happening::PageShown(tabs, page) if tabs == "settings" => {
                let page = if page == "page-words" {
                    Page::Words
                } else {
                    Page::Models
                };
                self.go(View::Settings(page));
            }
            Happening::Confirmed(id) if id == "asked" => self.confirmed(home).await,
            Happening::Left(id) => match id.as_str() {
                "asked" => match self.asked.clone() {
                    Some(Asked::Text(writing)) => self.text_left(home, writing).await,
                    _ => self.close_dialog(),
                },
                "room" => self.main_shown = false,
                _ => {}
            },
            Happening::FilesChosen(id, files) if id == "attach" => {
                self.later(Step::Attach(files));
            }
            Happening::DroppedOn(id, _, Dropped::Files(files))
                if matches!(id.as_str(), "main" | "messages" | "empty") =>
            {
                self.later(Step::Attach(files));
            }
            Happening::FilesRefused(_, why) => self.say(why, Tone::Bad),
            _ => {}
        }
    }

    async fn pressed(&mut self, home: &impl Home, press: Option<u64>, id: &str) {
        if let Some(view) = list::place(id) {
            return self.go(view);
        }
        match id {
            "new-chat" => {
                let id = self.new_id(home, "s");
                self.blank_chat(id);
            }
            "new-project" => self.ask_name(Asked::NewProject(None), ""),
            "go-archived" => {
                self.list.find = "archived:".into();
                self.list.changed();
                self.main_shown = false;
                self.later(Step::Focus("find"));
            }
            "to-chat" => self.view = View::Chat,
            "list-away" => self.list_away = true,
            "list-back" => self.list_away = false,
            // On a phone the search stands beside the list.
            "find-here" => {
                self.main_shown = false;
                self.later(Step::Focus("find"));
            }
            "own-newest" => {
                self.view = View::Chat;
                self.lines.begin_at_end();
            }
            "save-now" => self.later(Step::Save),
            "joined-seen" => self.saving.both_kept = false,
            "look-again" | "menu-look" => {
                self.models.look_anew();
                self.later(Step::Models);
            }
            "get-model" if self.models.only_outside => self.open_page(home, "models").await,
            "get-model" | "find-models" | "menu-find" => {
                let start = json!({ "category": "models" });
                self.open_app(home, press, "marketplace", start).await;
            }
            "manage-models" | "menu-manage" => self.open_page(home, "models").await,
            "manage-agents" => self.open_page(home, "agents").await,
            "agents-again" => self.go(View::Agents),
            "waiting-again" | "review" => self.go(View::Waiting),
            "open-inbox" => self.open_app(home, press, "inbox", json!({})).await,
            "go-on" | "ask-again" => self.ask_again(home),
            "turn-look" => self.look_again(),
            "leave-turn" => self.leave_turn(home),
            "stop" => self.stop(home),
            "change-go-on" => {
                if let Some(serial) = self.kept_change() {
                    self.write_long(Writing::Question(serial));
                }
            }
            "change-drop" => self.drop_change(),
            "write-long" => self.write_long(Writing::NewPart),
            "asked-new-project" => {
                let chat = match &self.asked {
                    Some(Asked::MoveChat(chat)) => Some(chat.clone()),
                    _ => None,
                };
                self.ask_name(Asked::NewProject(chat), "");
            }
            "usual-words" => {
                self.keep_words("systemPrompt", "", "", context::MAX_INSTRUCTION);
            }
            "make-picture" => self.make_picture(home),
            "picture-look" => self.picture_look(),
            "read-again" | "read-edit" | "read-delete" => {
                let View::Reading(serial) = self.view else {
                    return;
                };
                self.view = View::Chat;
                match id {
                    "read-again" => self.answer_again(home, serial),
                    "read-edit" => self.write_long(Writing::Question(serial)),
                    _ => self.delete_asked(serial),
                }
            }
            "copy-read" | "save-read" | "library-read" => {
                let View::Reading(serial) = self.view else {
                    return;
                };
                let Some((_, message)) = self.message(serial) else {
                    return;
                };
                let (_, text) = said(message);
                match id {
                    "copy-read" => self.copy(home, press, &text).await,
                    _ => {
                        let chat = self.work.now.chat(self.open_id());
                        let title = chat.map_or("answer", |chat| chat.head.title.as_str());
                        let name = format!("{}.md", list::file_name(title));
                        let target = target_of(id == "library-read");
                        let file = (name.as_str(), "text/markdown", target);
                        self.file_out(home, press, file, text.as_bytes()).await;
                    }
                }
            }
            _ => self.pressed_one_of_many(home, press, id).await,
        }
    }

    /// Elements that stand there once for each thing carry its name.
    async fn pressed_one_of_many(&mut self, home: &impl Home, press: Option<u64>, id: &str) {
        if let Some(deed) = id.strip_prefix("own-").and_then(Deed::named) {
            let chat = self.open_id().to_string();
            return self.do_with_chat(home, &chat, deed, press).await;
        }
        if id.starts_with("use-") {
            let named = |model: &&Model| model_item(model) == id;
            let model = self.models.writers().find(named);
            let model = model.map(|model| model.id.clone());
            return match model {
                Some(model) => self.choose_model(&model),
                None => self.say("This model is not offered any more.", Tone::Warning),
            };
        }
        if let Some(serial) = number_in(id, "drop-") {
            self.queue.retain(|next| next.serial != serial);
            return self.draft_touched();
        }
        if let Some(serial) = number_in(id, "take-") {
            return self.drop_part(serial);
        }
        if let Some(serial) = number_in(id, "see-") {
            return self.write_long(Writing::Part(serial));
        }
        if let Some(place) = number_in(id, "copy-code-") {
            if let Some((code, _)) = self.code(place as usize) {
                self.copy(home, press, &code).await;
            }
            return;
        }
        for (before, library) in [("save-code-", false), ("library-code-", true)] {
            let Some(place) = number_in(id, before) else {
                continue;
            };
            if let Some((code, ending)) = self.code(place as usize) {
                let name = format!("snippet.{ending}");
                let file = (name.as_str(), "text/plain", target_of(library));
                self.file_out(home, press, file, code.as_bytes()).await;
            }
            return;
        }
        if let Some(name) = id.strip_prefix("no-") {
            return self.answer_waiting(home, name, None).await;
        }
        if let Some((place, name)) = id
            .strip_prefix("answer-")
            .and_then(|rest| rest.split_once('-'))
        {
            if let Ok(place) = place.parse() {
                self.answer_waiting(home, name, Some(place)).await;
            }
        }
    }

    async fn row_pressed(
        &mut self,
        home: &impl Home,
        press: Option<u64>,
        list: &str,
        row: &str,
        id: &str,
    ) {
        match list {
            "chats" => {
                if let Some(project) = self.project_of(row) {
                    let (project, title) = (project.id.clone(), project.title.clone());
                    // The menu of the list is for conversations; what it can
                    // do for a project is these two.
                    match id {
                        "project-remove" | "chat-delete" => {
                            self.asked = Some(Asked::RemoveProject(project));
                        }
                        "project-rename" | "chat-rename" => {
                            self.ask_name(Asked::RenameProject(project), &title);
                        }
                        _ => self.say(
                            "This works for a conversation. A project can be renamed or removed.",
                            Tone::Neutral,
                        ),
                    }
                    return;
                }
                let chat = self.chat_of(row).map(|chat| chat.id.clone());
                let deed = id.strip_prefix("chat-").and_then(Deed::named);
                if let (Some(chat), Some(deed)) = (chat, deed) {
                    self.do_with_chat(home, &chat, deed, press).await;
                }
            }
            "messages" => {
                let Some((part, serial)) = serial_of(row) else {
                    return;
                };
                match id {
                    "line-copy" => {
                        let text = self.whole_text(part, serial).unwrap_or_default();
                        self.copy(home, press, &text).await;
                    }
                    "line-code" => {
                        let code = self.only_code(serial).unwrap_or_default();
                        self.copy(home, press, &code).await;
                    }
                    "line-fold" => self.fold_thought(serial),
                    "line-read" => self.read_message(serial),
                    "line-again" => self.answer_again(home, serial),
                    "line-edit" => self.write_long(Writing::Question(serial)),
                    "line-delete" => self.delete_asked(serial),
                    _ => {}
                }
            }
            "agents" if id == "agent-task" => {
                let Some(agent) = self.agents.all.iter().find(|a| list::key(&a.id) == row) else {
                    return;
                };
                let params = json!({"page": "agents", "agent": agent.id});
                self.open_settings(home, params).await;
            }
            "agents" if id == "agent-stop" => self.stop_agent(home, row).await,
            "made" => {
                let Some(place) = number_in(row, "made-") else {
                    return;
                };
                let Some(made) = self.made().into_iter().nth(place as usize) else {
                    return;
                };
                match id {
                    "made-copy" => {
                        let name = made.resource.unwrap_or_default();
                        self.copy(home, press, &name).await;
                    }
                    "made-words" => self.picture_typed(&made.prompt),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn open_row(&mut self, row: &str) {
        if let Some(id) = self.chat_of(row).map(|chat| chat.id.clone()) {
            if id == self.open_id() {
                self.view = View::Chat;
                self.main_shown = true;
            } else {
                self.show_chat(&id);
            }
        }
    }

    fn model_row(&mut self, row: &str) {
        let model = self
            .models
            .writers()
            .find(|model| list::key(&model.id) == row);
        if let Some(id) = model.map(|model| model.id.clone()) {
            self.choose_model(&id);
        }
    }

    fn fold_thought(&mut self, serial: u32) {
        if !self.lines.unfolded.remove(&serial) {
            self.lines.unfolded.insert(serial);
        }
        self.lines.stale.insert(serial);
    }

    fn read_message(&mut self, serial: u32) {
        let Some((_, message)) = self.message(serial) else {
            return;
        };
        let (_, text) = said(message);
        self.view = View::Reading(serial);
        self.main_shown = true;
        if text.len() > LONG {
            self.later(Step::Fill("whole-text", data::plain(&text)));
        }
        self.later(Step::Focus("to-chat"));
    }

    fn ask_name(&mut self, asked: Asked, name: &str) {
        self.problem.clear();
        self.name = name.to_string();
        self.asked = Some(asked);
    }

    fn wrote(&mut self, id: &str, text: String) {
        match id {
            "question" => self.typed(text),
            "find" => {
                self.list.find = text;
                self.list.changed();
            }
            "picture-words" => self.picture_typed(&text),
            "asked-name" => {
                self.name = text;
                self.problem = self.name_too_long().unwrap_or_default();
            }
            "instruction" => {
                let own = context::saved_instruction(&text);
                self.keep_words("systemPrompt", &text, &own, context::MAX_INSTRUCTION);
            }
            "notes" => self.keep_words("agentNotes", &text, text.trim(), context::MAX_NOTES),
            "tokens" => {
                // Something that is no number leaves it as it was.
                let typed = text.trim().parse::<f64>().ok().map(f64::round);
                let typed = typed.filter(|typed| typed.is_finite());
                let tokens = typed.map(|typed| context::clamp_tokens(typed as u64));
                if let Some(tokens) = tokens {
                    self.work.now.set("maxTokens", tokens.into());
                    self.touched();
                }
                if typed.is_none() || typed != tokens.map(|tokens| tokens as f64) {
                    let said = "The longest answer is a number from 16 to 8192.";
                    self.say(said, Tone::Warning);
                }
            }
            _ => {}
        }
    }

    /// Saves a text of the settings when it fits. One that is too long is never
    /// cut: it stays in the record beside the one that is in use, and in the
    /// field, until the person made it shorter.
    fn keep_words(&mut self, key: &str, typed: &str, saves: &str, most: usize) {
        if typed.trim().chars().count() > most || data::is_full(typed, MAX_LINES) {
            self.work.now.set(&too_long(key), typed.into());
        } else {
            self.forget_too_long(key);
            self.work.now.set(key, saves.into());
        }
        self.touched();
    }

    fn forget_too_long(&mut self, key: &str) {
        let key = too_long(key);
        if self.setting(&key).is_string() {
            self.work.now.set(&key, serde_json::Value::Null);
        }
    }

    /// A text of the settings, whole, and what is wrong with it.
    pub fn words_of_setting(&self, key: &str, most: usize) -> (String, String) {
        let count = |text: &str| text.trim().chars().count();
        let (has, fits) = (
            |text: &str| data::count(count(text) as u64),
            data::count(most as u64),
        );
        if let Some(text) = self.setting(&too_long(key)).as_str() {
            let problem = match data::is_full(text, MAX_LINES) {
                true => format!("The field is full, and the end of your text may be missing. {fits} letters fit. Models get it when it is shorter; until then they get what was saved before."),
                false => format!("This has {} letters, and {fits} fit. Models get it when it is shorter; until then they get what was saved before.", has(text)),
            };
            return (data::plain(text), problem);
        }
        let saved = self.setting(key);
        let saved = data::plain(saved.as_str().unwrap_or_default().trim());
        let mut problem = String::new();
        if count(&saved) > most {
            let letters = has(&saved);
            problem = format!("This has {letters} letters. Models get only the first {fits}.");
        }
        if saved.len() > MAX_LINES {
            problem += " The field shows only its beginning. All of it stays saved until you write one that fits.";
        }
        (saved, problem)
    }

    async fn confirmed(&mut self, home: &impl Home) {
        if let Some(Asked::MoveChat(chat)) = self.asked.clone() {
            let project = self
                .project_of(&self.name)
                .map(|project| project.id.clone());
            self.move_chat(&chat, project.as_deref());
            return self.close_dialog();
        }
        self.confirm(home).await;
    }

    // ---- what needs the press ----

    fn pressed_needed(&mut self) {
        self.say(
            "Press once more; Home needs to see that it is you.",
            Tone::Neutral,
        );
    }

    async fn copy(&mut self, home: &impl Home, press: Option<u64>, text: &str) {
        if press.is_none() {
            return self.pressed_needed();
        }
        if text.is_empty() {
            return self.say("There is nothing to copy.", Tone::Neutral);
        }
        if text.len() > MAX_COPY {
            let said = "This is too long to copy. Save it as a file instead.";
            return self.say(said, Tone::Warning);
        }
        match home.copy(press, text).await {
            // Home says when the clipboard has it, or asks for one press more.
            Ok(()) => self.note = None,
            Err(refused) => self.refused(&refused),
        }
    }

    async fn open_app(
        &mut self,
        home: &impl Home,
        press: Option<u64>,
        app: &str,
        start: serde_json::Value,
    ) {
        if press.is_none() {
            return self.pressed_needed();
        }
        if let Err(refused) = home.open_app(press, app, &start.to_string()).await {
            self.refused(&refused);
        }
    }

    /// One of Home's own pages.
    async fn open_page(&mut self, home: &impl Home, page: &str) {
        self.open_settings(home, json!({ "page": page })).await;
    }

    async fn open_settings(&mut self, home: &impl Home, params: serde_json::Value) {
        let opened = self.ask(home, Service::Settings, "open", params).await;
        if let Err(refused) = opened {
            self.refused(&refused);
        }
    }

    /// Saves a file to the device the person sits at, or into Library, where
    /// Home asks for the place.
    pub async fn file_out(
        &mut self,
        home: &impl Home,
        press: Option<u64>,
        (name, media_type, target): (&str, &str, Target),
        bytes: &[u8],
    ) {
        if press.is_none() {
            return self.pressed_needed();
        }
        let file = NewFile {
            name: name.into(),
            media_type: media_type.into(),
            size: bytes.len() as u64,
            target: target.clone(),
        };
        let save = match home.start_save(press, file).await {
            Ok(save) => save,
            Err(refused) => return self.refused(&refused),
        };
        self.going_out.push(GoingOut {
            save,
            name: name.into(),
            library: target == Target::Library,
        });
        let mut from = 0;
        for part in bytes.chunks(MAX_PART) {
            if let Err(refused) = home.put_part(save, from, part.to_vec()).await {
                self.going_out.retain(|out| out.save != save);
                // What was sent so far is no file; Home forgets it.
                let _ = home.cancel_save(save).await;
                return self.refused(&refused);
            }
            from += part.len() as u64;
        }
    }

    /// Home says how a save ended. `false`: this was no save.
    pub fn file_kept(&mut self, save: u64, ending: &Ending) -> bool {
        let Some(place) = self.going_out.iter().position(|out| out.save == save) else {
            return false;
        };
        let out = self.going_out.remove(place);
        match ending {
            Ending::Done(_) if out.library => {
                self.say(format!("{} is in Library.", out.name), Tone::Good);
            }
            Ending::Done(_) => self.say(format!("{} is saved.", out.name), Tone::Good),
            Ending::Cancelled => {}
            Ending::Failed(Refused {
                why: Why::Denied, ..
            }) => {
                self.say(format!("{} was not saved.", out.name), Tone::Neutral);
            }
            Ending::Failed(refused) => self.refused(refused),
        }
        true
    }
}
