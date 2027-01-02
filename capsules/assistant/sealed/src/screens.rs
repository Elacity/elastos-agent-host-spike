//! What the person sees. Each function draws one part from the state and
//! changes nothing.

use crate::app::{Asked, Assistant, Page as Tab, Phase, View, Writing};
use crate::compose::{MAX_PARTS, STILL_HERE};
use crate::context;
use crate::data::{self, words};
use crate::home::*;
use crate::lines::said;
use crate::list::{Deed, Entry};
use crate::markdown::{self, Block, Piece};
use crate::models::{Makes, Model, Place};
use crate::sheet::{self, button, field, item, Sheet};
use crate::turn::Told;
use crate::waiting::in_ms;
use crate::workspace::{self, Head};

/// A message above this goes into an editor, where Home holds all of it.
pub const LONG: usize = 200_000;
/// Elements and bytes that one message may take of the screen; Home allows
/// 2,000 and 512 KiB for all of it.
const MOST_ELEMENTS: usize = 1_300;
const MOST_WEIGHT: usize = 320_000;

pub fn rows(label: &str, look: RowsLook, version: u64, total: usize, empty: &str) -> Rows {
    Rows {
        label: sheet::name(label),
        look,
        columns: Vec::new(),
        version,
        total: total as u32,
        choose: Choose::None,
        chosen: Vec::new(),
        sort: None,
        opens: false,
        drags: false,
        accepts: Drops::default(),
        menu: None,
        empty: sheet::note(empty),
        show: None,
    }
}

fn deeds(before: &str, head: Option<&Head>) -> Vec<MenuItem> {
    let (pinned, archived) = head.map_or((None, None), |head| {
        (Some(head.pinned), Some(head.archived))
    });
    Deed::ALL
        .iter()
        .map(|(deed, name)| {
            let (label, icon) = match deed {
                Deed::Pin => match pinned {
                    Some(true) => ("Unpin", "pin"),
                    Some(false) => ("Pin", "pin"),
                    None => ("Pin or unpin", "pin"),
                },
                Deed::Move => ("Move to a project…", "folder"),
                Deed::Rename => ("Rename…", "edit"),
                Deed::Copy => ("Go on in a copy", "copy"),
                Deed::Archive => match archived {
                    Some(true) => ("Take back from the archive", "restore"),
                    Some(false) => ("Put away", "archive"),
                    None => ("Put away or take back", "archive"),
                },
                Deed::AsText => ("Save as text", "download"),
                Deed::AsData => ("Save as data", "download"),
                Deed::Delete => ("Delete…", "trash"),
            };
            let danger = *deed == Deed::Delete;
            MenuItem {
                danger,
                ..item(&format!("{before}{name}"), label, icon)
            }
        })
        .collect()
}

pub fn model_item(model: &Model) -> String {
    format!("use-{}", data::content_mark(&model.id))
}

pub fn place_of(model: &Model) -> String {
    match (&model.getting, model.ready) {
        (Some((done, of)), false) if *of > 0 => {
            format!("On its way: {} of {}", data::size(*done), data::size(*of))
        }
        (Some(_), false) if !model.why.is_empty() => model.why.clone(),
        (Some(_), false) => "On its way".into(),
        (None, false) if !model.why.is_empty() => model.why.clone(),
        (None, false) => "Not ready".into(),
        (_, true) => match model.place {
            Place::Here => "On this Home".into(),
            Place::Someone => format!("From {}", model.goes_to),
            Place::Outside => format!("Runs at {}", model.goes_to),
        },
    }
}

impl Assistant {
    pub fn elements(&self) -> Vec<Element> {
        let mut sheet = Sheet::default();
        match &self.phase {
            Phase::Starting => {
                sheet.status("starting", "Opening your conversations…", Tone::Neutral)
            }
            Phase::Closed { said, may_go_on } => {
                sheet.group("closed", Arrangement::Column, |sheet| {
                    sheet.heading("closed-title", 1, "Your conversations are not open");
                    sheet.status("closed-why", said, Tone::Bad);
                    sheet.group("closed-ways", Arrangement::Row, |sheet| {
                        sheet.button_with(
                            "load-again",
                            "Try again",
                            "refresh",
                            Look::Primary,
                            true,
                        );
                        if *may_go_on {
                            sheet.button("go-on-without", "Go on without keeping anything", "");
                        }
                    });
                });
            }
            Phase::Ready if self.list_away && self.width != WindowWidth::Compact => {
                // Home gives the messages all the room only when they stand in
                // the window itself, and not in a group of it.
                self.main(&mut sheet);
                if let Some(asked) = &self.asked {
                    sheet.apart(|sheet| self.dialog(sheet, asked));
                }
            }
            Phase::Ready => {
                let split = Split {
                    side_label: "Conversations".into(),
                    main_label: "Assistant".into(),
                    main_shown: self.main_shown,
                };
                sheet.within("room", Body::Split(split), |sheet| {
                    sheet.group("side", Arrangement::Column, |sheet| self.side(sheet));
                    self.main_pane(sheet);
                });
                if let Some(asked) = &self.asked {
                    sheet.apart(|sheet| self.dialog(sheet, asked));
                }
            }
        }
        sheet.elements
    }

    // ---- the side ----

    fn side(&self, sheet: &mut Sheet) {
        sheet.named("side-bar", Arrangement::Toolbar, "Conversations", |sheet| {
            sheet.button_with("new-chat", "New chat", "plus", Look::Primary, true);
            let badge = match self.waiting.count() {
                0 => None,
                count => Some(Badge {
                    label: format!("{count} waiting"),
                    tone: Tone::Accent,
                }),
            };
            let menu = Some("places-menu".to_string());
            let icon = Some("menu".to_string());
            let places = Button {
                menu,
                icon,
                badge,
                ..button("More")
            };
            sheet.put("places", Body::Button(places));
        });
        let mut places = vec![item("go-settings", "Settings", "settings")];
        if self.shows_pictures() {
            places.push(item("go-pictures", "Pictures", "picture"));
        }
        let waiting = match self.waiting.count() {
            0 => "Waiting for you".to_string(),
            count => format!("Waiting for you ({count})"),
        };
        places.push(item("go-waiting", &waiting, "bell"));
        places.push(item("go-agents", "Agents", "people"));
        places.push(item("new-project", "New project…", "folder"));
        places.push(item("go-archived", "What was put away", "archive"));
        if self.width != WindowWidth::Compact {
            places.push(item("list-away", "Hide the conversations", "list"));
        }
        sheet.menu("places-menu", "Assistant", places);

        let mut find = field(
            "Search conversations",
            FieldKind::Search,
            &self.list.find,
            200,
        );
        find.hint = "Words, #tag, or archived:".into();
        sheet.put("find", Body::Field(find));

        let entries = self.list.entries();
        let searching = !self.list.find.trim().is_empty();
        let empty = match searching {
            true => "No conversation has these words.",
            false => "No conversations yet.",
        };
        let mut chats = rows(
            "Conversations",
            RowsLook::List,
            self.list.version,
            entries.len(),
            empty,
        );
        chats.opens = true;
        chats.choose = Choose::One;
        chats.menu = Some("chat-menu".into());
        let open = entries.iter().any(|entry| match entry {
            Entry::Chat { place, .. } => self
                .work
                .now
                .chats
                .get(*place)
                .is_some_and(|chat| chat.id == self.open_id()),
            Entry::Project { .. } => false,
        });
        if open {
            chats.chosen = vec![crate::list::key(self.open_id())];
        }
        sheet.put("chats", Body::Rows(chats));
        sheet.menu("chat-menu", "This conversation", deeds("chat-", None));
    }

    // ---- the main pane ----

    fn main_pane(&self, sheet: &mut Sheet) {
        // Files that are dropped on a conversation go along with the next
        // question.
        let (label, accepts) = match self.view {
            View::Chat => ("Conversation", Drops::FILES),
            _ => ("", Drops::default()),
        };
        let main = Group {
            label: label.into(),
            arrangement: Arrangement::Column,
            accepts,
            scrolls: false,
        };
        sheet.within("main", Body::Group(main), |sheet| self.main(sheet));
    }

    /// Brings the list back. A phone shows one of the two anyway.
    fn list_button(&self, sheet: &mut Sheet) {
        if self.list_away && self.width != WindowWidth::Compact {
            let label = "Show the conversations";
            sheet.button_with("list-back", label, "list", Look::Quiet, true);
        }
    }

    fn main(&self, sheet: &mut Sheet) {
        self.notices(sheet);
        match self.view {
            View::Chat => self.chat(sheet),
            View::Reading(serial) => self.reading(sheet, serial),
            View::Settings(tab) => self.settings(sheet, tab),
            View::Pictures => self.pictures(sheet),
            View::Waiting => self.waits(sheet),
            View::Agents => self.agent_list(sheet),
        }
    }

    fn notices(&self, sheet: &mut Sheet) {
        if let Some(why) = &self.saving.failed {
            sheet.group("save-notice", Arrangement::Row, |sheet| {
                let said = format!(
                    "Your changes are still open here, but Home could not keep them. {why}"
                );
                sheet.status("save-note", &said, Tone::Bad);
                sheet.button("save-now", "Save again", "save");
            });
        }
        if self.saving.failed.is_none() && self.saving.size >= workspace::MUCH {
            let said = format!(
                "Your conversations take {} of the {} Home keeps for them. {}",
                data::size(self.saving.size as u64),
                data::size(workspace::MAX_BYTES as u64),
                self.how_to_make_room()
            );
            sheet.status("room-note", &said, Tone::Warning);
        }
        if self.saving.both_kept {
            sheet.group("joined-notice", Arrangement::Row, |sheet| {
                let said = "Two windows changed the same conversation. Both versions are in the list; the one of this window is called \u{201c}recovered changes\u{201d}.";
                sheet.status("joined-note", said, Tone::Warning);
                sheet.button("joined-seen", "I have seen it", "check");
            });
        }
        if !self.keeps {
            let said =
                "Home does not keep these conversations. They are gone when you close Assistant.";
            sheet.status("guest-note", said, Tone::Warning);
        }
        // It stands here also when it is empty, so a screen reader hears what
        // it says next.
        let (text, tone) = match &self.note {
            Some(note) => (note.text.as_str(), note.tone),
            None => ("", Tone::Neutral),
        };
        sheet.status("note", text, tone);
    }

    fn head(&self, sheet: &mut Sheet, title: &str) {
        sheet.group("head", Arrangement::Row, |sheet| {
            self.list_button(sheet);
            sheet.button_with(
                "to-chat",
                "Back to the conversation",
                "back",
                Look::Quiet,
                true,
            );
            sheet.heading("title", 1, title);
        });
    }

    fn model_menu(&self) -> Vec<MenuItem> {
        let choice = self.choice();
        let chosen = self.models.chosen(&choice).map(|model| model.id.clone());
        let mut items: Vec<MenuItem> = self
            .models
            .writers()
            .take(60)
            .map(|model| {
                // Who gets the messages, before it is chosen.
                let about = match (model.ready, model.is_here()) {
                    (true, false) => match model.payer() {
                        Some(payer) => format!("{} · {payer} pays", model.privacy()),
                        None => model.privacy(),
                    },
                    _ => place_of(model),
                };
                let label = format!("{} · {about}", data::cut(&model.name, 60));
                let icon = if model.is_here() { "home" } else { "globe" };
                let checked = Some(chosen.as_ref() == Some(&model.id));
                MenuItem {
                    checked,
                    ..item(&model_item(model), &label, icon)
                }
            })
            .collect();
        items.push(item("menu-facts", "About these models", "info"));
        items.push(item("menu-look", "Look again for models", "refresh"));
        if !self.models.only_outside {
            items.push(item("menu-find", "Find models", "search"));
        }
        items.push(item("menu-manage", "Manage models", "settings"));
        items
    }

    /// The person chose a model of this Home.
    fn misses_own(&self) -> bool {
        self.choice().selected_model_cid.is_some()
    }

    fn model_name(&self) -> String {
        if let Some(model) = self.models.chosen(&self.choice()) {
            return model.name.clone();
        }
        match (self.models.getting(), self.choice().is_none()) {
            (Some(model), true) => model.on_its_way().trim_end_matches('.').into(),
            _ if self.models.is_empty(self.misses_own()) => "None yet".into(),
            _ if self.models.writers().next().is_some()
                && self.models.gap(self.misses_own()).is_none() =>
            {
                "Choose a model".into()
            }
            _ => "Not known yet".into(),
        }
    }

    fn chat(&self, sheet: &mut Sheet) {
        let head = self.work.now.chat(self.open_id()).map(|chat| &chat.head);
        let own = self.open.as_ref().map(|open| words(&open.fields, "title"));
        let title = data::label(own.unwrap_or_default(), 200, workspace::NEW_CHAT);
        sheet.group("head", Arrangement::Row, |sheet| {
            self.list_button(sheet);
            sheet.heading("title", 2, &title);
            let more = Button {
                menu: Some("own-menu".into()),
                icon: Some("more".into()),
                look: Look::Quiet,
                ..button("This conversation")
            };
            sheet.put("chat-more", Body::Button(more));
        });
        sheet.menu("model-menu", "Model", self.model_menu());
        let mut own = deeds("own-", head);
        if self.lines.all.len() > 2 {
            own.insert(0, item("own-newest", "To the newest words", "down"));
        }
        if self.width == WindowWidth::Compact {
            own.insert(0, item("find-here", "Search conversations", "search"));
        }
        sheet.menu("own-menu", "This conversation", own);

        if self.lines.all.is_empty() {
            self.empty_chat(sheet);
        } else {
            let total = self.lines.all.len();
            let mut list = rows(
                "Messages",
                RowsLook::Messages,
                self.lines.version,
                total,
                "",
            );
            list.show = self.lines.show.filter(|show| (*show as usize) < total);
            list.accepts = Drops::FILES;
            sheet.put("messages", Body::Rows(list));
        }
        self.turn_told(sheet);
        if self.kept_change().is_some() && !self.busy() {
            sheet.group("change", Arrangement::Row, |sheet| {
                let said = "A question that you changed was not sent yet.";
                sheet.status("change-note", said, Tone::Neutral);
                sheet.button("change-go-on", "Go on with it", "edit");
                sheet.button_with(
                    "change-drop",
                    "Leave it as it was",
                    "close",
                    Look::Quiet,
                    true,
                );
            });
        }
        self.queued(sheet);
        self.parts(sheet);
        if !self.lines.all.is_empty() {
            if let Some(said) = self.not_now() {
                sheet.text("model-note", TextRole::Caption, &said);
            }
        }
        // The composer says the same while an answer is written, so a question
        // that the person sends before the page shows that still arrives.
        let form = Form {
            label: "Your question".into(),
            send_label: "Send".into(),
            enabled: true,
        };
        sheet.within("composer", Body::Form(form), |sheet| {
            let text = &self.composer.text;
            sheet.put(
                "question",
                Body::Field(field("Your question", FieldKind::Lines, text, MAX_LINES)),
            );
            sheet.group("tools", Arrangement::Row, |sheet| self.tools(sheet));
        });
    }

    /// What goes along with a question, and who answers it.
    fn tools(&self, sheet: &mut Sheet) {
        let attach = FileButton {
            label: "Add files".into(),
            icon: Some("plus".into()),
            pick: Pick::ManyFiles,
            accepts: Vec::new(),
            may_change: false,
            enabled: self.composer.parts.len() < MAX_PARTS,
        };
        sheet.put("attach", Body::FileButton(attach));
        sheet.button("write-long", "Write a long text", "edit");
        let model = Button {
            menu: Some("model-menu".into()),
            look: Look::Quiet,
            ..button(&format!("Model: {}", self.model_name()))
        };
        sheet.put("model", Body::Button(model));
    }

    fn empty_chat(&self, sheet: &mut Sheet) {
        let empty = Group {
            label: "A new conversation".into(),
            arrangement: Arrangement::Column,
            accepts: Drops::FILES,
            scrolls: false,
        };
        sheet.within("empty", Body::Group(empty), |sheet| {
            sheet.heading("empty-title", 1, "What\u{2019}s on your mind?");
            let told = match (self.not_now(), self.models.chosen(&self.choice())) {
                (Some(problem), _) => problem,
                (None, Some(model)) => model.privacy(),
                (None, None) => String::new(),
            };
            sheet.text("empty-note", TextRole::Caption, &told);
            if let Some(model) = self.models.getting().filter(|model| !model.ready) {
                let (done, of) = model.getting.unwrap_or_default();
                let label = sheet::name(model.on_its_way().trim_end_matches('.'));
                let progress = Progress {
                    label,
                    done: done.min(of),
                    of,
                    cancel: false,
                };
                sheet.put("empty-getting", Body::Progress(progress));
            }
            if self.models.is_empty(self.misses_own()) {
                sheet.button_with("get-model", "Get a model", "download", Look::Primary, true);
            }
            let gave_up = self.models.gap(self.misses_own()).is_some()
                && (self.models.unread || !self.models.is_looking());
            if self.models.error.is_some()
                || (gave_up || self.models.other_away) && self.not_now().is_some()
            {
                sheet.button("look-again", "Look again", "refresh");
            }
        });
    }

    fn turn_told(&self, sheet: &mut Sheet) {
        let live = self.lives.iter().find(|live| live.chat == self.open_id());
        let making = live.map(|_| Told {
            text: "The model is at work.".into(),
            ..Told::default()
        });
        let Some(told) = self.told().or(making) else {
            return;
        };
        sheet.group("turn", Arrangement::Row, |sheet| {
            let tone = match (told.bad, told.review) {
                (true, _) => Tone::Bad,
                (_, true) => Tone::Warning,
                _ => Tone::Neutral,
            };
            sheet.status("turn-note", &told.text, tone);
            if told.review {
                sheet.button_with("review", "See what is asked", "bell", Look::Primary, true);
            }
            if told.go_on && self.not_now().is_none() {
                sheet.button_with("go-on", "Ask it now", "send", Look::Primary, true);
            }
            if told.look {
                sheet.button("turn-look", "Look again", "refresh");
            }
            if told.again && self.not_now().is_none() {
                sheet.button("ask-again", "Ask again", "refresh");
            }
            if told.leave {
                sheet.button("leave-turn", "Leave it at that", "check");
            }
            if let Some(live) = live {
                sheet.button_with("stop", "Stop", "stop", Look::Danger, !live.stopping);
            }
        });
    }

    fn queued(&self, sheet: &mut Sheet) {
        if self.queue.is_empty() {
            return;
        }
        sheet.named(
            "queue",
            Arrangement::Section,
            "Questions that wait",
            |sheet| {
                for next in self.queue.iter().take(50) {
                    let serial = next.serial;
                    let first = next.parts.first().map(|part| words(part, "name"));
                    let text = match next.text.trim() {
                        "" => first.unwrap_or("A file"),
                        text => text,
                    };
                    let text = data::label(text, 300, "A question");
                    // The name of the row says which one its button takes out.
                    let id = format!("queue-{serial}");
                    sheet.named(&id, Arrangement::Row, &text, |sheet| {
                        sheet.text(&format!("queued-{serial}"), TextRole::Paragraph, &text);
                        let id = format!("drop-{serial}");
                        sheet.button_with(&id, "Take out", "close", Look::Quiet, true);
                    });
                }
            },
        );
    }

    fn parts(&self, sheet: &mut Sheet) {
        if self.composer.parts.is_empty() {
            return;
        }
        sheet.named(
            "parts",
            Arrangement::Section,
            "Goes with your question",
            |sheet| {
                for part in self.composer.parts.iter().take(50) {
                    let (serial, fields) = (part.serial, &part.fields);
                    let text = words(fields, "text");
                    let name = [words(fields, "name"), words(fields, "title")];
                    let name = name.into_iter().find(|name| !name.is_empty());
                    let title = data::label(name.unwrap_or_default(), 60, "A text");
                    let about = match words(fields, "kind") {
                        "image" => "A picture. The model gets only its name.".to_string(),
                        _ if text.is_empty() => "The model gets only its name.".to_string(),
                        _ => {
                            let has = text.chars().count() as u64;
                            let whole = data::number(fields.get("chars"));
                            match whole > has {
                                true => format!(
                                    "Only the first {} of its {} letters go along",
                                    data::count(has),
                                    data::count(whole)
                                ),
                                false => format!("{} letters", data::count(has)),
                            }
                        }
                    };
                    let id = format!("part-{serial}");
                    sheet.named(&id, Arrangement::Row, &title, |sheet| {
                        let name = Span::plain(format!("{title}  "));
                        let said = Text {
                            role: TextRole::Paragraph,
                            spans: vec![name, sheet::quiet(about)],
                        };
                        sheet.put(format!("part-name-{serial}"), Body::Text(said));
                        if !text.is_empty() {
                            let id = format!("see-{serial}");
                            sheet.button_with(&id, "Read or change", "edit", Look::Quiet, true);
                        }
                        let id = format!("take-{serial}");
                        sheet.button_with(&id, "Take out", "close", Look::Quiet, true);
                    });
                }
            },
        );
    }

    // ---- one message on a page of its own ----

    fn reading(&self, sheet: &mut Sheet, serial: u32) {
        let Some((_, message)) = self.message(serial) else {
            self.head(sheet, "This message is not there any more");
            return;
        };
        let own = words(message, "role") == "user";
        self.head(sheet, if own { "Your question" } else { "The answer" });
        let (thought, text) = said(message);
        sheet.named("read-bar", Arrangement::Toolbar, "This message", |sheet| {
            sheet.button("copy-read", "Copy all of it", "copy");
            sheet.button("save-read", "Save as a file", "download");
            sheet.button("library-read", "Keep in Library", "folder");
            match own {
                true => sheet.button("read-edit", "Change and ask again", "edit"),
                false => sheet.button("read-again", "Answer again", "refresh"),
            }
            sheet.button("read-delete", "Delete", "trash");
        });
        if text.len() > LONG {
            sheet.put(
                "whole-text",
                Body::Editor(Editor {
                    label: "The whole text".into(),
                    read_only: true,
                    wraps: true,
                    fixed_width: false,
                }),
            );
            return;
        }
        if !thought.is_empty() && self.shows_thoughts() {
            sheet.named(
                "read-thought",
                Arrangement::Section,
                "What the model thought",
                |sheet| {
                    let line = crate::lines::as_thought(&thought, MAX_SPANS, 60_000);
                    let spans = sheet::spans(&line);
                    sheet.put(
                        "thought",
                        Body::Text(Text {
                            role: TextRole::Paragraph,
                            spans,
                        }),
                    );
                },
            );
        }
        let blocks = match own {
            true => vec![Block::Paragraph(crate::lines::as_written(&text))],
            false => markdown::blocks(&text),
        };
        let mut more = false;
        sheet.group("read", Arrangement::Column, |sheet| {
            for (place, block) in blocks.iter().enumerate() {
                if sheet.elements.len() > MOST_ELEMENTS || sheet.weight > MOST_WEIGHT {
                    more = true;
                    break;
                }
                draw(sheet, place, block);
            }
        });
        if more {
            let said = "There is more of it. Save it as a file to read all.";
            sheet.status("read-more", said, Tone::Warning);
        }
    }

    // ---- settings ----

    fn settings(&self, sheet: &mut Sheet, tab: Tab) {
        self.head(sheet, "Settings");
        let chosen = match tab {
            Tab::Models => "page-models",
            Tab::Words => "page-words",
        };
        let tabs = Tabs {
            label: "Settings".into(),
            chosen: chosen.into(),
        };
        sheet.within("settings", Body::Tabs(tabs), |sheet| {
            let page = |label: &str, icon: &str| {
                Body::Page(Page {
                    label: label.into(),
                    icon: Some(icon.into()),
                    badge: None,
                })
            };
            sheet.within("page-models", page("Models", "shield"), |sheet| {
                self.model_page(sheet)
            });
            sheet.within("page-words", page("Instructions", "edit"), |sheet| {
                self.word_page(sheet)
            });
        });
    }

    fn model_page(&self, sheet: &mut Sheet) {
        if let Some(said) = self.model_problem() {
            sheet.status("models-note", &said, Tone::Warning);
        }
        if let Some(model) = self.models.chosen(&self.choice()) {
            sheet.named(
                "model-facts",
                Arrangement::Section,
                "The model of this conversation",
                |sheet| {
                    sheet.heading("model-name", 2, &model.name);
                    sheet.text("model-privacy", TextRole::Paragraph, &model.privacy());
                    for (place, (term, value)) in model.facts.iter().enumerate() {
                        let term = Span {
                            style: Style::STRONG,
                            ..Span::plain(format!("{term}: "))
                        };
                        let spans = vec![term, Span::plain(value.clone())];
                        let text = Text {
                            role: TextRole::Paragraph,
                            spans,
                        };
                        sheet.put(format!("fact-{place}"), Body::Text(text));
                    }
                },
            );
        }
        let total = self.models.writers().count();
        let version = self.versions.of("models");
        let empty = match self.models.is_empty(self.misses_own()) {
            true => "No model on this Home yet.",
            false => "",
        };
        let mut list = rows("Models", RowsLook::List, version, total, empty);
        list.choose = Choose::One;
        list.opens = true;
        let chosen = self.models.chosen(&self.choice());
        list.chosen = chosen
            .map(|model| crate::list::key(&model.id))
            .into_iter()
            .collect();
        sheet.put("models", Body::Rows(list));
        sheet.group("model-ways", Arrangement::Row, |sheet| {
            sheet.button_with(
                "look-again",
                "Look again",
                "refresh",
                Look::Plain,
                !self.models.asking,
            );
            if !self.models.only_outside {
                sheet.button("find-models", "Find models", "search");
            }
            sheet.button("manage-models", "Manage models", "settings");
        });
    }

    fn word_page(&self, sheet: &mut Sheet) {
        let (own, problem) = self.words_of_setting("systemPrompt", context::MAX_INSTRUCTION);
        // A full field of spaces counts as none, and stands there all the same.
        let usual = problem.is_empty() && context::instruction(&own) == context::INSTRUCTION;
        let own = if usual { context::INSTRUCTION } else { &own };
        let letters = own.trim().chars().count();
        // `problem` says it when the field shows only the beginning.
        let own = data::cut_bytes(own, MAX_LINES);
        let mut instruction = field(
            "Instructions for the model",
            FieldKind::Lines,
            own,
            MAX_LINES,
        );
        instruction.tells = Tells::OnSend;
        // `problem` says how much there is, or that nobody knows it.
        if problem.is_empty() {
            instruction.hint = format!("{letters} of {} letters", context::MAX_INSTRUCTION);
        }
        instruction.problem = problem;
        sheet.put("instruction", Body::Field(instruction));
        sheet.button_with(
            "usual-words",
            "Take the usual instructions",
            "restore",
            Look::Plain,
            !usual,
        );
        let (notes, problem) = self.words_of_setting("agentNotes", context::MAX_NOTES);
        let notes = data::cut_bytes(&notes, MAX_LINES);
        let mut notes = field("Notes on this Home", FieldKind::Lines, notes, MAX_LINES);
        notes.problem = problem;
        notes.tells = Tells::OnSend;
        notes.hint = "What a model should know every time. Only models on this Home get it; models of other people and services do not.".into();
        sheet.put("notes", Body::Field(notes));
        let on = self.shows_thoughts();
        let toggle = Toggle {
            label: "Show what the model thinks".into(),
            on,
            enabled: true,
        };
        sheet.put("thoughts", Body::Toggle(toggle));
        let tokens = match data::number(Some(&self.setting("maxTokens"))) {
            0 => context::MOST_TOKENS,
            tokens => context::clamp_tokens(tokens),
        };
        let mut most = field("Longest answer", FieldKind::Number, &tokens.to_string(), 8);
        most.tells = Tells::OnSend;
        most.hint = "In tokens, from 16 to 8192. One is about four letters. What the answer may take, the conversation cannot use.".into();
        sheet.put("tokens", Body::Field(most));
    }

    // ---- pictures ----

    fn pictures(&self, sheet: &mut Sheet) {
        self.head(sheet, "Pictures");
        let painters: Vec<&Model> = self.models.painters().take(200).collect();
        if painters.is_empty() {
            let said = "No model for pictures or films is available on this Home.";
            sheet.status("pictures-note", said, Tone::Neutral);
        } else {
            let options = painters.iter().map(|model| OptionRow {
                key: crate::list::key(&model.id),
                label: model.name.clone(),
                detail: place_of(model),
                icon: Some(
                    if model.makes == Makes::Video {
                        "video"
                    } else {
                        "picture"
                    }
                    .into(),
                ),
            });
            let chosen = self.painter().map(|model| crate::list::key(&model.id));
            let choice = Options {
                label: "Model".into(),
                look: ChoiceLook::Menu,
                options: options.collect(),
                chosen: chosen.into_iter().collect(),
                many: false,
                enabled: !self.busy(),
            };
            sheet.put("painter", Body::Choice(choice));
            if let Some(model) = self.painter() {
                sheet.text("painter-privacy", TextRole::Caption, &model.privacy());
                if model.waits_for.is_some() {
                    sheet.group("painter-asks", Arrangement::Row, |sheet| {
                        let said = "This model needs your yes first. Your words are kept here.";
                        sheet.status("painter-ask", said, Tone::Warning);
                        sheet.button("review", "See what is asked", "bell");
                    });
                }
            } else {
                let said = "Choose the model that gets your words.";
                sheet.text("painter-privacy", TextRole::Caption, said);
            }
        }
        let text = self.picture_words();
        let problem = match text.len() > MAX_LINES {
            true => "The field shows only the beginning of these words. \u{201c}Make it\u{201d} takes all of them; a change here keeps only what you see.",
            false if data::is_full(&text, MAX_LINES) => "The field is full, and the end of your words may be missing.",
            false => "",
        };
        let text = data::cut_bytes(&text, MAX_LINES);
        let mut words = field(
            "Describe the picture or the film",
            FieldKind::Lines,
            text,
            MAX_LINES,
        );
        words.problem = problem.into();
        sheet.put("picture-words", Body::Field(words));
        let live = self
            .lives
            .iter()
            .find(|live| live.chat == self.open_id() && !live.words);
        sheet.group("picture-ways", Arrangement::Row, |sheet| {
            let can = live.is_none() && self.painter().is_some_and(|model| model.ready);
            sheet.button_with("make-picture", "Make it", "picture", Look::Primary, can);
            if let Some(live) = live {
                sheet.button_with("stop", "Stop", "stop", Look::Danger, !live.stopping);
            }
            if self.picture_is_open() {
                sheet.button("picture-look", "Look again", "refresh");
            }
        });
        if let Some(live) = live {
            let said = match (live.stopping, live.run.is_some()) {
                (true, _) => "Stopping…",
                (_, false) => "Asking the model…",
                (_, true) => "The model is at work. You can close Assistant; it goes on.",
            };
            sheet.status("picture-told", said, Tone::Neutral);
        }
        let made = self.made().len();
        if made > 0 {
            let version = self.versions.of("made");
            sheet.put(
                "made",
                Body::Rows(rows("What was made", RowsLook::Tiles, version, made, "")),
            );
        }
    }

    // ---- what waits, agents ----

    fn waits(&self, sheet: &mut Sheet) {
        self.head(sheet, "Waiting for you");
        let free = self.waiting.asked.is_none();
        if !free {
            sheet.status(
                "waiting-answer",
                "Waiting for your answer in Home…",
                Tone::Neutral,
            );
        }
        if let Some(said) = &self.waiting.error {
            // What was known before stays below it.
            sheet.status("waiting-error", said, Tone::Bad);
            sheet.button("waiting-again", "Try again", "refresh");
            if self.waiting.entries.is_empty() {
                return;
            }
        }
        if !self.waiting.known {
            return sheet.status("waiting-note", "Looking…", Tone::Neutral);
        }
        if self.waiting.entries.is_empty() {
            let said = "Nothing waits for you. Models outside this Home and the plans of your agents ask here first.";
            return sheet.status("waiting-note", said, Tone::Neutral);
        }
        for entry in &self.waiting.entries {
            let name = &entry.name;
            sheet.named(
                &format!("wait-{name}"),
                Arrangement::Section,
                &entry.title,
                |sheet| {
                    sheet.text(
                        &format!("wait-body-{name}"),
                        TextRole::Paragraph,
                        &entry.body,
                    );
                    if entry.cut {
                        let said = "This is part of the request. Read the full request in Home before you approve it.";
                        sheet.status(&format!("wait-cut-{name}"), said, Tone::Warning);
                    }
                    if entry.at > 0 {
                        let spans = vec![Span {
                            text: "Asked ".into(),
                            ..sheet::when(in_ms(entry.at), MomentLook::Ago)
                        }];
                        let text = Text {
                            role: TextRole::Caption,
                            spans,
                        };
                        sheet.put(format!("wait-at-{name}"), Body::Text(text));
                    }
                    sheet.group(&format!("wait-ways-{name}"), Arrangement::Row, |sheet| {
                        for (place, answer) in entry.answers.iter().enumerate() {
                            let id = format!("answer-{place}-{name}");
                            let (icon, look) = match answer.yes {
                                true => ("check", Look::Primary),
                                false => ("close", Look::Plain),
                            };
                            sheet.button_with(&id, &answer.label, icon, look, free);
                        }
                        if entry.can_refuse {
                            let id = format!("no-{name}");
                            sheet.button_with(&id, "Say no", "close", Look::Plain, free);
                        }
                    });
                },
            );
        }
        if self.waiting.more > 0 {
            let said = format!("{} more wait in your inbox.", self.waiting.more);
            sheet.text("waiting-more", TextRole::Paragraph, &said);
        }
        sheet.button("open-inbox", "Open the inbox", "mail");
    }

    fn agent_list(&self, sheet: &mut Sheet) {
        self.head(sheet, "Agents");
        let waiting = self.waiting.count();
        if waiting > 0 {
            sheet.group("agents-ask", Arrangement::Row, |sheet| {
                let said = match waiting {
                    1 => "One thing waits for your yes.".to_string(),
                    count => format!("{count} things wait for your yes."),
                };
                sheet.status("agents-ask-note", &said, Tone::Accent);
                sheet.button("review", "See what is asked", "bell");
            });
        }
        let agents = &self.agents;
        let said = if let Some(error) = &agents.error {
            error.as_str()
        } else if !agents.known {
            "Looking…"
        } else if agents.elsewhere {
            "Your agents and what they do are on Home\u{2019}s own page."
        } else if !agents.on {
            "Agents are off for this Home. An agent is an app that works for you while you do something else, and asks before it changes anything. Its owner turns them on."
        } else {
            ""
        };
        if !said.is_empty() {
            let tone = if agents.error.is_some() {
                Tone::Bad
            } else {
                Tone::Neutral
            };
            sheet.status("agents-note", said, tone);
        }
        if agents.on && !agents.elsewhere {
            let empty = "You have no agents on this Home.";
            let list = rows(
                "Agents",
                RowsLook::List,
                agents.version,
                agents.all.len(),
                empty,
            );
            sheet.put("agents", Body::Rows(list));
        }
        sheet.group("agent-ways", Arrangement::Row, |sheet| {
            sheet.button("agents-again", "Look again", "refresh");
            sheet.button("manage-agents", "Make, start and manage agents", "settings");
        });
    }

    // ---- dialogs ----

    fn dialog(&self, sheet: &mut Sheet, asked: &Asked) {
        let title_of = |id: &str| {
            let chat = self.work.now.chat(id).map(|chat| chat.head.title.clone());
            chat.unwrap_or_default()
        };
        let project = |id: &str| {
            let mut projects = self.work.now.projects.iter();
            projects
                .find(|project| project.id == id)
                .map(|project| project.title.clone())
        };
        let (title, confirm, cancel, danger) = match asked {
            Asked::DeleteMessage(_) => ("Delete this message?", "Delete", "Keep it", true),
            Asked::Again(_) => ("Write this answer anew?", "Write it anew", "Keep it", true),
            Asked::DeleteChat(_) => ("Delete this conversation?", "Delete", "Keep it", true),
            Asked::RenameChat(_) => ("Rename the conversation", "Rename", "Cancel", false),
            Asked::MoveChat(_) => ("Move to a project", "Move", "Cancel", false),
            Asked::NewProject(_) => ("A new project", "Make it", "Cancel", false),
            Asked::RenameProject(_) => ("Rename the project", "Rename", "Cancel", false),
            Asked::RemoveProject(_) => ("Remove this project?", "Remove", "Keep it", true),
            Asked::Text(Writing::NewPart) => {
                let back = match self.problem == STILL_HERE {
                    true => "Leave anyway",
                    false => "Back",
                };
                ("A long text", "Add it to the question", back, false)
            }
            Asked::Text(Writing::Part(_)) => ("Read or change", "Keep the changes", "Close", false),
            Asked::Text(Writing::Question(_)) => {
                ("Change your question", "Save and ask", "Cancel", false)
            }
        };
        let dialog = Dialog {
            title: title.into(),
            confirm: confirm.into(),
            cancel: cancel.into(),
            danger,
            enabled: true,
        };
        sheet.within("asked", Body::Dialog(dialog), |sheet| match asked {
            Asked::DeleteMessage(_) => {
                sheet.text("asked-about", TextRole::Paragraph, "The model does not get it with your next question.");
            }
            Asked::Again(serial) => {
                let goes = later_messages(self.counted);
                let said = match self.again(*serial).is_some_and(|again| again.own) {
                    true => format!("{goes} after it when the new answer comes."),
                    false => format!("It may belong to another question. Assistant answers the question above it, and {goes} when the new answer comes."),
                };
                sheet.text("asked-about", TextRole::Paragraph, &said);
                if !self.problem.is_empty() {
                    sheet.status("asked-problem", &self.problem, Tone::Bad);
                }
            }
            Asked::DeleteChat(id) => {
                let said = format!("\u{201c}{}\u{201d} goes, with everything in it. Save it as a file first if you may want it back.", title_of(id));
                sheet.text("asked-about", TextRole::Paragraph, &said);
            }
            Asked::RemoveProject(id) => {
                let said = format!("\u{201c}{}\u{201d} goes. Its conversations stay in the list.", project(id).unwrap_or_default());
                sheet.text("asked-about", TextRole::Paragraph, &said);
            }
            Asked::RenameChat(_) | Asked::NewProject(_) | Asked::RenameProject(_) => {
                let mut name = field("Name", FieldKind::Line, &self.name, MAX_LINE);
                name.required = true;
                name.problem = sheet::note(&self.problem);
                sheet.put("asked-name", Body::Field(name));
            }
            Asked::MoveChat(id) => {
                let none = OptionRow {
                    key: "none".into(),
                    label: "No project".into(),
                    detail: String::new(),
                    icon: None,
                };
                let projects = self.work.now.projects.iter().take(499).map(|project| OptionRow {
                    key: format!("project:{}", crate::list::key(&project.id)),
                    label: project.title.clone(),
                    detail: String::new(),
                    icon: Some("folder".into()),
                });
                let choice = Options {
                    label: sheet::name(&format!("Project of {}", title_of(id))),
                    look: ChoiceLook::Menu,
                    options: std::iter::once(none).chain(projects).collect(),
                    chosen: vec![self.name.clone()],
                    many: false,
                    enabled: true,
                };
                sheet.put("asked-project", Body::Choice(choice));
                sheet.button("asked-new-project", "New project…", "plus");
            }
            Asked::Text(writing) => {
                let label = match writing {
                    Writing::NewPart => "Write or paste here",
                    Writing::Part(_) => "The text",
                    Writing::Question(_) => "Your question",
                };
                sheet.put("long-text", Body::Editor(Editor {
                    label: label.into(),
                    read_only: false,
                    wraps: true,
                    fixed_width: false,
                }));
                if let Writing::Question(_) = writing {
                    let said = match self.counted {
                        0 => "Its answer is written anew.".to_string(),
                        later => format!("Its answer is written anew, and {}.", later_messages(later)),
                    };
                    sheet.text("asked-about", TextRole::Caption, &said);
                }
                let unsaved = self.saving.unread.as_ref().or(self.saving.failed.as_ref());
                if !self.problem.is_empty() {
                    sheet.status("asked-problem", &self.problem, Tone::Bad);
                } else if let Some(why) = unsaved {
                    let said = format!("Your words stand here, but Home could not keep them yet. {why}");
                    sheet.status("asked-problem", &said, Tone::Bad);
                }
            }
        });
    }
}

fn later_messages(count: usize) -> String {
    match count {
        1 => "1 later message goes".into(),
        count => format!("{} later messages go", data::count(count as u64)),
    }
}

/// One block of an answer. Text above the limit of one element goes on in the
/// next.
fn draw(sheet: &mut Sheet, place: usize, block: &Block) {
    let id = format!("b{place}");
    match block {
        Block::Heading(level, line) => {
            let role = TextRole::Heading((*level + 1).min(6));
            let spans = sheet::spans(line);
            sheet.put(id, Body::Text(Text { role, spans }));
        }
        Block::Paragraph(line) => lines(sheet, &id, TextRole::Paragraph, line),
        Block::Quote(line) => lines(sheet, &id, TextRole::Quote, line),
        Block::Formula(formula) => {
            let role = match formula.look.formula {
                true => TextRole::Code,
                false => TextRole::Paragraph,
            };
            lines(sheet, &id, role, std::slice::from_ref(formula));
        }
        Block::Rule => sheet.put(id, Body::Rule),
        Block::Code { language, text } => {
            sheet.group(&id, Arrangement::Card, |sheet| {
                sheet.text(&format!("{id}-kind"), TextRole::Caption, language);
                lines(
                    sheet,
                    &format!("{id}-code"),
                    TextRole::Code,
                    &[Piece::plain(text.clone())],
                );
                sheet.group(&format!("{id}-ways"), Arrangement::Row, |sheet| {
                    sheet.button_with(
                        &format!("copy-code-{place}"),
                        "Copy",
                        "copy",
                        Look::Quiet,
                        true,
                    );
                    sheet.button_with(
                        &format!("save-code-{place}"),
                        "Save as a file",
                        "download",
                        Look::Quiet,
                        true,
                    );
                    let id = format!("library-code-{place}");
                    sheet.button_with(&id, "Keep in Library", "folder", Look::Quiet, true);
                });
            });
        }
        Block::Table { head, rows: cells } => {
            if head.is_empty() || head.len() > 16 {
                let text = markdown::table_as_text(head, cells);
                return lines(sheet, &id, TextRole::Code, &[Piece::plain(text)]);
            }
            let mut table = rows(
                "Table",
                RowsLook::Table,
                1,
                cells.len(),
                "This table is empty.",
            );
            table.columns = head
                .iter()
                .enumerate()
                .map(|(column, line)| Column {
                    key: format!("c{column}"),
                    label: data::label(
                        &markdown::letters(line),
                        MAX_LABEL,
                        &format!("Column {}", column + 1),
                    ),
                    width: ColumnWidth::Medium,
                    sorts: false,
                    at_end: false,
                    on_phone: column < 3,
                })
                .collect();
            sheet.put(format!("table-{place}"), Body::Rows(table));
        }
        Block::List { first, items } => {
            let arrangement = match first {
                None => Arrangement::Bullets,
                Some(1) => Arrangement::Numbers,
                // Home counts from 1; another start is written out.
                Some(_) => Arrangement::Column,
            };
            sheet.group(&id, arrangement, |sheet| {
                for (index, item) in items.iter().take(200).enumerate() {
                    let mut line = item.words.clone();
                    if let Some(first) = first.filter(|first| *first != 1) {
                        line.insert(
                            0,
                            Piece::plain(format!("{}. ", first.saturating_add(index as u64))),
                        );
                    }
                    if !item.below.is_empty() {
                        line.push(Piece::plain("\n"));
                        line.extend(markdown::flat(&item.below, 500, 32_000).0);
                    }
                    if line.is_empty() {
                        line.push(Piece::plain("–"));
                    }
                    lines(sheet, &format!("{id}-{index}"), TextRole::Paragraph, &line);
                }
            });
        }
    }
}

/// A text in as many elements as it needs.
fn lines(sheet: &mut Sheet, id: &str, role: TextRole, line: &[Piece]) {
    let most = MAX_CELL - 1_024;
    let mut parts: Vec<Vec<Piece>> = vec![Vec::new()];
    let mut room = most;
    for piece in line {
        let mut rest = piece.text.as_str();
        while !rest.is_empty() {
            if room == 0 || parts.last().is_some_and(|part| part.len() >= MAX_SPANS) {
                parts.push(Vec::new());
                room = most;
            }
            let some = match data::cut_bytes(rest, room) {
                // Less than one letter fits here.
                "" => {
                    room = 0;
                    continue;
                }
                some => some,
            };
            rest = &rest[some.len()..];
            room -= some.len();
            let part = parts.last_mut().expect("there is one from the start");
            part.push(Piece {
                text: some.into(),
                ..piece.clone()
            });
        }
    }
    for (index, part) in parts.iter().filter(|part| !part.is_empty()).enumerate() {
        let id = if index == 0 {
            id.to_string()
        } else {
            format!("{id}-more-{index}")
        };
        sheet.put(
            id,
            Body::Text(Text {
                role,
                spans: sheet::spans(part),
            }),
        );
    }
}
