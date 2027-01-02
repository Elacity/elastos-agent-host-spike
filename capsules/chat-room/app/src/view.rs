//! The screens of Chat, drawn from what it knows.

use elastos_frame_rules::v3::{
    check_link, check_part, Arrangement, Badge, Body, Button, Choice, ChoiceLook, Choose, Dialog,
    Drops, Element, Field, FieldKind, FileButton, Form, Group, Image, Look, Menu, MenuItem, Moment,
    MomentLook, OptionRow, Page as Tab, Pick, Picture, Progress, Row, RowButton, Rows, RowsLook,
    RowsPart, ShownOn, Size, Span, Split, Status, Style, Tabs, Tells, Text, TextRole, Toggle, Tone,
    MAX_LABEL, MAX_LINES, MAX_LINK, MAX_NOTE, MAX_ROW_BUTTONS,
};

use crate::chat::{
    leads, too_long, Chat, Found, Front, Hours, Leads, Looks, Page, Post, Shared, Step, Tray,
    Which, Window,
};
use crate::facts::{self, Attached, Hit, Message, Person, Way, SHARED};
use crate::text::{
    format_bytes, is_shared_file_uri, shared_file_post_name, size_words, split_text_links,
    TextSegment,
};
use crate::words::{cut, is_mark, is_ours, named_size, theirs};

/// The signs beside the message field: their name here, the sign, and what a
/// screen reader says.
pub const EMOJI: [(&str, &str, &str); 12] = [
    ("wave", "👋", "Wave"),
    ("thumbsup", "👍", "Thumbs up"),
    ("heart", "❤️", "Heart"),
    ("joy", "😂", "Joy"),
    ("fire", "🔥", "Fire"),
    ("party", "🎉", "Party"),
    ("clap", "👏", "Clap"),
    ("eyes", "👀", "Eyes"),
    ("pray", "🙏", "Thanks"),
    ("sad", "😢", "Sad"),
    ("think", "🤔", "Thinking"),
    ("elephant", "🐘", "Elephant"),
];

/// What everybody has to know before they write to Community.
const PUBLIC: &str = "Everybody in Community can read this. It cannot be taken back.";
const POSTED_FROM_HOME: &str = "Your contacts can get it from the post while your Home is open.";
const KEEPS: &str = "Your Home keeps up to 4,096 direct messages (24 MB) for you. When that is \
    full, the oldest in long conversations go first. Chat shows all of them: scroll up to read \
    earlier ones.";
/// More links than this in one message stand there as plain words.
const LINKS: usize = 400;

/// A minute of the day, as a clock shows it.
pub fn clock(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// Words of others, as one line that fits a label.
pub(crate) fn label(words: &str, instead: &str) -> String {
    let ours = is_ours(words);
    let line: String = words
        .chars()
        .filter(|ch| !is_mark(*ch))
        .map(|ch| if ch.is_whitespace() { ' ' } else { ch })
        .filter(|ch| elastos_frame_rules::control_refusal(ch.encode_utf8(&mut [0; 4])).is_none())
        .collect();
    let line = cut(line.trim(), MAX_LABEL);
    match line.is_empty() {
        true => instead.into(),
        false if ours => line,
        false => theirs(&line),
    }
}

fn clean(words: &str) -> String {
    let fine =
        |ch: &char| elastos_frame_rules::control_refusal(ch.encode_utf8(&mut [0; 4])).is_none();
    words.chars().filter(fine).collect()
}

fn quiet(text: impl Into<String>) -> Span {
    Span {
        style: Style::QUIET,
        ..Span::plain(text)
    }
}

/// How long ago something was, behind the name in a list. The line below it is
/// for the words alone.
fn ago(at: u64) -> Option<Span> {
    let mut ago = quiet(" · ");
    ago.when = Some(when(at, MomentLook::Ago)?);
    Some(ago)
}

fn when(at: u64, look: MomentLook) -> Option<Moment> {
    let at_ms = at.saturating_mul(1_000);
    (at > 0).then_some(Moment { at_ms, look })
}

/// A screen that grows element by element.
#[derive(Default)]
struct Screen(Vec<Element>);

impl Screen {
    fn put(&mut self, parent: Option<&str>, id: &str, body: Body) {
        self.0.push(Element {
            id: id.into(),
            parent: parent.map(Into::into),
            shown_on: ShownOn::EveryWidth,
            body,
        });
    }

    fn group(&mut self, parent: Option<&str>, id: &str, label: &str, arrangement: Arrangement) {
        let group = Group {
            label: label.into(),
            arrangement,
            accepts: Drops::default(),
            scrolls: false,
        };
        self.put(parent, id, Body::Group(group));
    }

    fn text(&mut self, parent: &str, id: &str, role: TextRole, words: &str) {
        let spans = vec![Span::plain(clean(words))];
        self.put(Some(parent), id, Body::Text(Text { role, spans }));
    }

    fn status(&mut self, parent: &str, id: &str, words: &str, tone: Tone) {
        let text = cut(&clean(words), MAX_NOTE);
        self.put(Some(parent), id, Body::Status(Status { text, tone }));
    }

    fn button(&mut self, parent: &str, id: &str, words: &str, look: Look, icon: &str) {
        self.put(Some(parent), id, Body::Button(button(words, look, icon)));
    }

    fn toggle(&mut self, parent: &str, id: &str, words: &str, on: bool, enabled: bool) {
        let label = words.into();
        self.put(
            Some(parent),
            id,
            Body::Toggle(Toggle { label, on, enabled }),
        );
    }

    fn spans(&mut self, parent: &str, id: &str, role: TextRole, spans: Vec<Span>) {
        self.put(Some(parent), id, Body::Text(Text { role, spans }));
    }

    fn list(&mut self, parent: &str, which: Which, rows: Rows) {
        self.put(Some(parent), which.id(), Body::Rows(rows));
    }

    fn dialog(&mut self, id: &str, title: &str, confirm: &str, cancel: &str, enabled: bool) {
        let dialog = Dialog {
            title: title.into(),
            confirm: confirm.into(),
            cancel: cancel.into(),
            danger: false,
            enabled,
        };
        self.put(None, id, Body::Dialog(dialog));
    }
}

fn button(words: &str, look: Look, icon: &str) -> Button {
    Button {
        label: words.into(),
        icon: (!icon.is_empty()).then(|| icon.into()),
        look,
        enabled: true,
        menu: None,
        copies: None,
        badge: None,
    }
}

fn list(label: &str, look: RowsLook, version: u64, total: u32, empty: &str) -> Rows {
    Rows {
        label: label.into(),
        look,
        columns: Vec::new(),
        version,
        total,
        choose: Choose::None,
        chosen: Vec::new(),
        sort: None,
        opens: false,
        drags: false,
        accepts: Drops::default(),
        menu: None,
        empty: empty.into(),
        show: None,
    }
}

fn item(id: &str, words: &str, icon: &str) -> MenuItem {
    MenuItem {
        id: id.into(),
        label: words.into(),
        icon: (!icon.is_empty()).then(|| icon.into()),
        enabled: true,
        checked: None,
        danger: false,
        copies: None,
        menu: None,
    }
}

impl Chat {
    /// The whole screen of one window.
    pub fn screen(&self, window: u32) -> Vec<Element> {
        let mut elements = self.drawn(window);
        self.words.say_screen(&mut elements);
        elements
    }

    /// The same in English, with the words of others marked.
    fn drawn(&self, window: u32) -> Vec<Element> {
        let mut screen = Screen::default();
        let Some(it) = self.windows.get(&window) else {
            return Vec::new();
        };
        if !self.trouble.is_empty() {
            let column = Arrangement::Column;
            screen.group(None, "closed", "", column);
            screen.text("closed", "closed-title", TextRole::Heading(1), "Chat");
            screen.status("closed", "closed-why", &self.trouble, Tone::Warning);
            return screen.0;
        }
        let title = self.title(it);
        let split = Split {
            side_label: "Conversations".into(),
            main_label: title.clone(),
            main_shown: it.main,
        };
        screen.put(None, "chat", Body::Split(split));
        self.side(&mut screen, window, it);
        self.main(&mut screen, window, it, &title);
        self.menus(&mut screen, it);
        self.fronts(&mut screen, window, it);
        screen.0
    }

    fn title(&self, it: &Window) -> String {
        match it.talk.as_deref() {
            Some(SHARED) if self.news.is_some() && !self.community() => "Chat".into(),
            Some(SHARED) => "Community".into(),
            Some(id) => match self.whose(id) {
                Some(chat) => label(&chat.name, "Conversation"),
                // Until Home has said whose it is, it is nobody else's.
                None => "Opening…".into(),
            },
            None => "Chat".into(),
        }
    }

    /// Whether this Home has a way to other people.
    fn can_invite(&self) -> bool {
        self.news.as_ref().is_some_and(|news| !news.alone)
    }

    /// What is wrong, and what the person can do about it, in the part of the
    /// window that they see.
    fn trouble(&self, screen: &mut Screen, window: u32, it: &Window, pane: &str) {
        let list = it.phone() && !it.main;
        if (pane == "side") != list {
            return;
        }
        if self.silent {
            if list {
                screen.status(pane, "silent", facts::SILENT, Tone::Warning);
            }
            screen.button(pane, "again", "Try again", Look::Plain, "refresh");
        }
        let said = self.still_said(it, list);
        if !said.is_empty() {
            screen.status(pane, "said", said, Tone::Neutral);
        }
        // The two stand beside each other: a photo can fail while a message waits.
        let retry = self.retry_notice(it).filter(|_| !list).map(String::from);
        let waits = retry.or_else(|| self.unsent_notice(window, list));
        if let Some(words) = waits.filter(|words| words != said) {
            screen.status(pane, "unsent", &words, Tone::Neutral);
        }
    }

    fn side(&self, screen: &mut Screen, window: u32, it: &Window) {
        screen.group(Some("chat"), "side", "", Arrangement::Column);
        screen.text("side", "side-title", TextRole::Heading(1), "Chats");
        if self.can_invite() {
            screen.button("side", "invite", "Invite someone", Look::Quiet, "plus");
        }
        self.trouble(screen, window, it, "side");
        let news = self.news.as_ref();
        if news.is_some_and(|news| news.chats_failed) {
            let words = "Your conversations with contacts could not be read just now. Chat keeps \
                trying.";
            screen.status("side", "chats-failed", words, Tone::Warning);
        }
        if self.chats.known || !self.find.is_empty() {
            let field = Field {
                label: "Search your chats".into(),
                kind: FieldKind::Search,
                value: self.find.clone(),
                hint: String::new(),
                max_bytes: 512,
                enabled: true,
                required: false,
                problem: String::new(),
                tells: Tells::WhileTyping,
            };
            screen.put(Some("side"), "find", Body::Field(field));
        }
        let empty = match (self.chats.known, self.find.is_empty()) {
            (false, _) => "Opening your conversations…",
            (true, false) => "No conversation has this name.",
            (true, true) => "No conversations yet.",
        };
        let total = self.chats.total;
        let version = self.chats.version;
        let mut chats = list("Conversations", RowsLook::List, version, total, empty);
        chats.choose = Choose::One;
        chats.opens = true;
        // A phone shows one of the two: whoever is back in the list can open
        // the same conversation again.
        if it.main || !it.phone() {
            chats.chosen = it.talk.iter().cloned().collect();
        }
        // Keep the selected talk in the screen even when the search has no hits.
        if chats.chosen.is_empty() && self.chats.known && total == 0 && !self.find.is_empty() {
            screen.text("side", "no-chats", TextRole::Caption, empty);
        } else {
            screen.list("side", Which::Chats, chats);
        }
        if !self.find.is_empty() {
            let again = "find-again";
            found_messages(screen, "side", Which::Found, again, &self.found);
        }
    }

    fn main(&self, screen: &mut Screen, window: u32, it: &Window, title: &str) {
        // Two contacts can have the same name. A press that was meant for the one
        // before does not reach the next one.
        let main = &it
            .talk
            .as_deref()
            .map_or("main".into(), |talk| self.main_id(talk));
        screen.group(Some("chat"), main, "", Arrangement::Column);
        screen.group(Some(main), "head", "", Arrangement::Row);
        screen.text("head", "title", TextRole::Heading(2), title);
        if it.talk.is_none() {
            self.trouble(screen, window, it, main);
            return self.start(screen);
        }
        let shared = it.talk.as_deref() == Some(SHARED);
        self.state(screen, it, shared);
        let news = self.news.as_ref();
        let presence = news.and_then(|news| news.presence.as_deref());
        let joined = news.is_some_and(|news| news.community && news.state != Way::Left);
        let hidden = matches!(
            presence,
            Some("requested" | "deferred" | "refused" | "hidden")
        );
        let mut more = button("More", Look::Quiet, "more");
        more.menu = Some("more-menu".into());
        screen.put(Some("head"), "more", Body::Button(more));
        self.trouble(screen, window, it, main);
        if shared && joined && hidden {
            let words = "Nobody sees that you are here. Change it in System → Security, under \
                Community.";
            screen.status(main, "hidden", words, Tone::Neutral);
        }
        if shared && joined && presence == Some("requested") {
            screen.button(
                main,
                "inbox",
                "Show the question in Inbox",
                Look::Plain,
                "bell",
            );
        }
        if shared && joined && presence == Some("deferred") {
            screen.button(main, "show-me", "Join", Look::Plain, "eye");
        }
        let Some(talk) = it.talk.as_deref() else {
            return;
        };
        if !shared {
            self.talk(screen, window, it, talk, main);
            return;
        }
        let tabs = Tabs {
            label: "This conversation".into(),
            chosen: match it.page {
                Page::People if !self.shows_people() => Page::Talk,
                Page::Access if self.access.is_none() => Page::Talk,
                page => page,
            }
            .id()
            .into(),
        };
        screen.put(Some(main), "pages", Body::Tabs(tabs));
        let page = |label: String, icon: &str, count: u32| {
            let badge = (count > 0).then(|| Badge {
                label: format!("{count} waiting"),
                tone: Tone::Accent,
            });
            let icon = Some(icon.into());
            Body::Page(Tab { label, icon, badge })
        };
        let messages = page("Messages".into(), "chat", 0);
        screen.put(Some("pages"), Page::Talk.id(), messages);
        self.talk(screen, window, it, talk, Page::Talk.id());
        if self.shows_people() {
            let people = format!("People · {}", self.people.total);
            screen.put(Some("pages"), Page::People.id(), page(people, "people", 0));
            self.people_page(screen);
        }
        if self.access.is_some() {
            let waiting = news.and_then(|news| news.access.as_ref());
            let waiting = waiting.map_or(0, |access| access.waiting);
            let tab = page("Access".into(), "key", waiting);
            screen.put(Some("pages"), Page::Access.id(), tab);
            self.access_page(screen);
        }
    }

    /// Whoever left Community sees nobody there.
    fn shows_people(&self) -> bool {
        self.news
            .as_ref()
            .is_none_or(|news| news.state != Way::Left)
    }

    /// Nothing is open yet: what the person can do here.
    fn start(&self, screen: &mut Screen) {
        let Some(news) = &self.news else {
            let words = if self.silent {
                facts::SILENT
            } else {
                "Opening…"
            };
            return screen.text("main", "choose", TextRole::Paragraph, words);
        };
        if self.has_people || news.chats_failed {
            let words = "Choose a chat from the list.";
            return screen.text("main", "choose", TextRole::Paragraph, words);
        }
        if news.alone {
            let none = "This Home has no way to other people.";
            let words = news.detail.as_deref().map_or(none.into(), theirs);
            return screen.text("main", "choose", TextRole::Paragraph, &words);
        }
        let title = TextRole::Heading(3);
        screen.text("main", "start-title", title, "Your chats will be here");
        let words = "Invite someone, and write to each other.";
        screen.text("main", "choose", TextRole::Paragraph, words);
        screen.button(
            "main",
            "start-invite",
            "Invite someone",
            Look::Primary,
            "plus",
        );
    }

    /// How it stands with this conversation, beside its name.
    fn state(&self, screen: &mut Screen, it: &Window, shared: bool) {
        let closed = it.talk.as_deref().and_then(|id| self.whose(id));
        let closed = closed.map_or("", facts::Chat::closed);
        let (words, tone) = match &self.news {
            None if self.silent => (facts::SILENT.to_string(), Tone::Warning),
            None => ("Opening…".into(), Tone::Neutral),
            Some(_) if self.silent => (facts::SILENT.into(), Tone::Warning),
            Some(_) if it.talk.is_none() => return,
            Some(_) if !closed.is_empty() => (closed.into(), Tone::Neutral),
            Some(_) if !shared => ("Direct message".into(), Tone::Neutral),
            Some(news) => match (&news.closed, &news.notice) {
                (Some(why), _) => (theirs(why), Tone::Warning),
                (None, Some(notice)) if news.state == Way::Live => (theirs(notice), Tone::Neutral),
                (None, _) => {
                    let told = matches!(
                        news.state,
                        Way::Reconnecting | Way::Starting | Way::Waiting | Way::NotJoined
                    );
                    let detail = news.detail.clone().filter(|_| told);
                    let known = || news.state.words().into();
                    let words = detail.as_deref().map_or_else(known, theirs);
                    let tone = match news.state {
                        Way::Live | Way::Here => Tone::Good,
                        _ => Tone::Warning,
                    };
                    (words, tone)
                }
            },
        };
        screen.status("head", "state", &words, tone);
    }

    fn talk(&self, screen: &mut Screen, window: u32, it: &Window, talk: &str, parent: &str) {
        let shared = talk == SHARED;
        let Some(messages) = self.talks.get(talk) else {
            return;
        };
        if let Some(search) = &it.search {
            search_bar(screen, parent, search);
        }
        // What was written here and not sent stays in its field below.
        if self
            .newest_window(talk)
            .is_some_and(|newest| newest > window)
        {
            let words = "This conversation is open in a newer window.";
            screen.status(parent, "newer", words, Tone::Neutral);
            let words = "Go to that window";
            screen.button(parent, "newer-go", words, Look::Plain, "open");
        }
        let missing = self.lacks(talk);
        if missing {
            let words = "Some messages could not be loaded just now.";
            screen.status(parent, "not-loaded", words, Tone::Warning);
            let again = "Load them again";
            screen.button(parent, "read-again", again, Look::Plain, "refresh");
        }
        let empty = match (missing, messages.known) {
            (true, _) => "",
            (_, true) => "No messages yet.",
            (_, false) => "Opening…",
        };
        let look = RowsLook::Messages;
        let mut rows = list("Messages", look, messages.version, messages.total, empty);
        rows.menu = Some("message-menu".into());
        if self.writes(talk).is_ok() {
            rows.accepts = Drops::FILES;
        }
        rows.show = self.opens_at(it, talk, messages.version);
        screen.put(Some(parent), &self.list_id(talk), Body::Rows(rows));
        // Home has these. The next look brings them into the list.
        let taken = self.taken.iter().filter(|(of, ..)| of == talk);
        for (_, request, words) in taken {
            let id = format!("taken-{}", request.rsplit(':').next().unwrap_or_default());
            let words = format!("On its way: {}", label(words, "Message"));
            screen.text(parent, &id, TextRole::Caption, &words);
        }
        if shared {
            if let Some(post) = self.posts.get(&window) {
                self.post_panel(screen, parent, post);
            }
        }
        for (id, going) in [
            (
                "bringing",
                self.bringing
                    .as_ref()
                    .filter(|it| it.window == window)
                    .map(|it| (&it.name, it.from, it.size)),
            ),
            (
                "saving",
                self.saving
                    .as_ref()
                    .filter(|it| it.window == window)
                    .map(|it| (&it.name, it.from, it.size)),
            ),
        ] {
            if let Some((name, done, of)) = going {
                let name = label(name, "a file");
                let label = match id {
                    "bringing" => format!("Bringing {name}"),
                    _ => format!("Saving {name}"),
                };
                let cancel = true;
                let progress = Progress {
                    label,
                    done,
                    of,
                    cancel,
                };
                screen.put(Some(parent), id, Body::Progress(progress));
                // Home ends Chat with its first window, and nobody goes on with this.
                let words = "Keep Chat open until this is done.";
                let id = format!("{id}-stay");
                screen.text(parent, &id, TextRole::Caption, words);
            }
        }
        if self.is_unkept(it) {
            let words = "Home has not kept what you wrote here yet. Send it or copy it before you \
                close Chat.";
            screen.status(parent, "unkept", words, Tone::Warning);
        }
        let writes = self.writes(talk);
        if let Err(why) = writes {
            if !why.is_empty() {
                screen.text(parent, "read-only", TextRole::Caption, why);
            }
        }
        if writes.is_ok() {
            screen.group(
                Some(parent),
                "tools",
                "Add to the message",
                Arrangement::Row,
            );
            let mut emoji = button("Emoji", Look::Quiet, "");
            emoji.menu = Some("emoji-menu".into());
            screen.put(Some("tools"), "emoji", Body::Button(emoji));
            let attach = FileButton {
                label: match shared {
                    true => "Attach a file",
                    false => "Add photos or files",
                }
                .into(),
                icon: Some("plus".into()),
                pick: if shared {
                    Pick::OneFile
                } else {
                    Pick::ManyFiles
                },
                accepts: Vec::new(),
                may_change: false,
                enabled: true,
            };
            let id = self.attach_id(talk);
            screen.put(Some("tools"), &id, Body::FileButton(attach));
        }
        let tray = it.trays.get(talk).filter(|_| writes.is_ok());
        if let Some(tray) = tray {
            self.tray_card(screen, parent, tray, talk);
        }
        let going = self.is_going(window, talk);
        let form = Form {
            label: "Message".into(),
            send_label: if going { "Sending" } else { "Send" }.into(),
            enabled: writes.is_ok() && !going && !self.silent,
        };
        let id = self.write_id(talk);
        screen.put(Some(parent), &id, Body::Form(form));
        let draft = it.draft();
        let field = Field {
            label: "Message".into(),
            kind: FieldKind::Lines,
            value: draft.into(),
            hint: String::new(),
            // More than fits, so that a person sees what is too much. The
            // texts of two windows can come together here.
            max_bytes: MAX_LINES as u32,
            enabled: writes.is_ok(),
            required: false,
            problem: too_long(talk, draft.trim()).unwrap_or_default().into(),
            tells: Tells::WhileTyping,
        };
        screen.put(Some(&id), "text", Body::Field(field));
        if shared && self.community() {
            screen.text(parent, "public", TextRole::Caption, PUBLIC);
        }
    }

    /// What goes with the next message: the one that it answers, and files.
    fn tray_card(&self, screen: &mut Screen, parent: &str, tray: &Tray, talk: &str) {
        if tray.answers.is_none() && tray.files.is_empty() {
            return;
        }
        let words = "With your message";
        screen.group(Some(parent), "tray", words, Arrangement::Card);
        if let Some(answers) = &tray.answers {
            screen.group(Some("tray"), "tray-answer", "", Arrangement::Row);
            let name = self.whose(talk).map_or("", |chat| chat.name.as_str());
            let whom = match answers.own {
                true => "Answer to yourself".to_string(),
                false => format!("Answer to {}", label(name, "this contact")),
            };
            let mut who = Span::plain(whom);
            who.style = Style::STRONG;
            let said = quiet(format!("\n{}", label(&answers.text, "Message")));
            screen.spans(
                "tray-answer",
                "answer-text",
                TextRole::Paragraph,
                vec![who, said],
            );
            let words = "Do not answer this message";
            screen.button("tray-answer", "answer-drop", words, Look::Quiet, "close");
        }
        for file in &tray.files {
            let row = format!("beside-{}", file.number);
            screen.group(Some("tray"), &row, "", Arrangement::Row);
            let name = Span::plain(label(&file.name, "File"));
            let state = match &file.kept {
                Some(_) => format_bytes(file.size),
                None => "Adding…".into(),
            };
            let id = format!("beside-{}-text", file.number);
            let about = quiet(format!("\n{state}"));
            screen.spans(&row, &id, TextRole::Paragraph, vec![name, about]);
            let id = format!("take-out-{}", file.number);
            let name = label(&file.name, "the file");
            let words = format!("Take {name} out");
            screen.button(&row, &id, &words, Look::Quiet, "close");
        }
    }

    fn people_page(&self, screen: &mut Screen) {
        let page = Page::People.id();
        let empty = match self.people.known {
            true => "No one is here yet.",
            false => "Opening…",
        };
        let (version, total) = (self.people.version, self.people.total);
        let mut people = list("People", RowsLook::List, version, total, empty);
        people.opens = true;
        screen.list(page, Which::People, people);
    }

    fn access_page(&self, screen: &mut Screen) {
        let page = Page::Access.id();
        let Some(access) = &self.access else {
            return;
        };
        let changes = self.may_write;
        let mut named = |which: Which, words: &str, total: usize, empty: &str| {
            let title = format!("{}-title", which.id());
            screen.text(page, &title, TextRole::Heading(3), words);
            let (version, total) = (self.access_version, total as u32);
            screen.list(
                page,
                which,
                list(words, RowsLook::List, version, total, empty),
            );
        };
        named(
            Which::Waiting,
            "Join requests",
            access.waiting.len(),
            "Nobody waits for an answer.",
        );
        named(
            Which::Guests,
            "Web guests",
            access.guests.len(),
            "No web guests are here.",
        );
        let label = "Guests from the web";
        screen.group(Some(page), "web", label, Arrangement::Section);
        let words = "People without a Home may ask to join";
        screen.toggle("web", "web-door", words, access.door, changes);
        let words = match (access.door, &access.link) {
            (false, _) => {
                "They need no account and use a page of their own. You answer each \
                one in Inbox, and can remove them here."
            }
            (true, Some(_)) => "Anyone with this link can ask to join. You answer in Inbox.",
            (true, None) => {
                "This Home has no address that others can open yet, so there is no \
                link to give away."
            }
        };
        screen.text("web", "guest-link-about", TextRole::Paragraph, words);
        if let (true, Some(link)) = (access.door, &access.link) {
            screen.text("web", "guest-link", TextRole::Code, &theirs(link));
            let mut copy = button("Copy the link", Look::Plain, "copy");
            copy.copies = Some(link.clone());
            screen.put(Some("web"), "guest-link-copy", Body::Button(copy));
        }
        if let (false, Some(why)) = (access.open, &access.why) {
            screen.text(page, "access-why", TextRole::Caption, &theirs(why));
        }
        screen.group(
            Some(page),
            "access-rules",
            "Who may join",
            Arrangement::Section,
        );
        for (id, words, about, on) in [
            (
                "guests-ask",
                "Web guests may ask",
                "People who come with the link still need your yes.",
                access.guests_ask,
            ),
            (
                "members-invite",
                "Members may invite",
                "They can invite another person with a Home.",
                access.members_invite,
            ),
            (
                "members-host",
                "Members may let guests in",
                "They can say yes to a web guest.",
                access.members_host,
            ),
        ] {
            screen.toggle("access-rules", id, words, on, changes);
            screen.text(
                "access-rules",
                &format!("{id}-about"),
                TextRole::Caption,
                about,
            );
        }
        let mut named = |which: Which, words: &str, total: usize, empty: &str| {
            let title = format!("{}-title", which.id());
            screen.text(page, &title, TextRole::Heading(3), words);
            let (version, total) = (self.access_version, total as u32);
            screen.list(
                page,
                which,
                list(words, RowsLook::List, version, total, empty),
            );
        };
        let empty = "No invitations are open.";
        named(
            Which::Invites,
            "Open invitations",
            access.invites.len(),
            empty,
        );
        named(
            Which::Members,
            "Members",
            access.members.len(),
            "No members yet.",
        );
    }

    fn menus(&self, screen: &mut Screen, it: &Window) {
        let menu = |label: &str, items| {
            Body::Menu(Menu {
                label: label.into(),
                items,
            })
        };
        if let Some(talk) = it.talk.as_deref() {
            let friend = talk != SHARED;
            let mut items = vec![
                item("search-open", "Search in this conversation", "search"),
                item("window", "Open in its own window", "open"),
            ];
            if friend {
                let quiet = self.news.as_ref().and_then(|news| news.quiet);
                let words = match quiet {
                    Some(it) => {
                        let (from, to) = (clock(it.from), clock(it.to));
                        format!("Quiet hours, {from} to {to}")
                    }
                    None => "Quiet hours, off".into(),
                };
                items.push(item("quiet", &words, "moon"));
                items.push(item("keeps", "How long messages stay", "info"));
            }
            screen.put(None, "more-menu", menu("More", items));
            let mut items = Vec::new();
            if friend && self.writes(talk).is_ok() {
                items.push(item("answer", "Answer", "back"));
            }
            items.push(item("copy", "Copy the text", "copy"));
            if friend {
                items.push(item("unread", "Mark unread from here", "mail"));
                items.push(item("arrival", "When it arrived", "clock"));
                let mut delete = item("delete", "Delete for me", "trash");
                delete.danger = true;
                items.push(delete);
            } else {
                items.push(item("who-wrote", "Who wrote this", "person"));
            }
            screen.put(None, "message-menu", menu("Message", items));
            let items = EMOJI.iter().map(|(name, sign, words)| {
                let words = self.words.say(words);
                item(&format!("emoji-{name}"), &format!("{sign} {words}"), "")
            });
            screen.put(None, "emoji-menu", menu("Emoji", items.collect()));
        }
    }

    // -- what stands in front --------------------------------------------------

    fn fronts(&self, screen: &mut Screen, window: u32, it: &Window) {
        let asks = |post: &&Post| post.step == Step::Ask;
        if let Some(post) = self.posts.get(&window).filter(asks) {
            let name = label(&post.name, "this file");
            let title = format!("Post \"{name}\" in Community?");
            screen.dialog("post", &title, "Post", "Cancel", true);
            let size = size_words(Some(post.size));
            screen.text("post", "post-size", TextRole::Caption, &size);
            screen.text("post", "post-about", TextRole::Paragraph, POSTED_FROM_HOME);
            if !post.in_library {
                let words = "Home keeps it in your Library. You can stop sharing it there.";
                screen.text("post", "post-keeps", TextRole::Paragraph, words);
            }
            return;
        }
        // A receipt can arrive while either question is on screen.
        let messages = it.talk.as_ref().and_then(|id| self.talks.get(id));
        match &it.front {
            None => {}
            Some(Front::Person { person, busy, said }) => {
                person_card(screen, person, it.asked, *busy, said, self.may_write);
            }
            Some(Front::Shared(shared)) => shared_card(screen, shared),
            Some(Front::Leads(message)) => leads_card(screen, message),
            Some(Front::Files { message }) => self.files_card(screen, message),
            Some(Front::Picture(shows)) => {
                let name = label(&shows.file.name, "Picture");
                screen.dialog("picture", &name, "Save to this device", "Close", true);
                let image = Image {
                    source: Picture::Own(shows.file.id.clone()),
                    alt: name,
                    size: Size::Full,
                };
                screen.put(Some("picture"), "picture-large", Body::Image(image));
            }
            Some(Front::Delete(message)) => {
                let message = messages
                    .and_then(|list| list.find(&message.key))
                    .unwrap_or(message);
                let title = "Delete this message for you?";
                let dialog = Dialog {
                    title: title.into(),
                    confirm: "Delete".into(),
                    cancel: "Cancel".into(),
                    danger: true,
                    enabled: true,
                };
                screen.put(None, "delete-message", Body::Dialog(dialog));
                let friend = self.friend(it);
                let words = match message.state.as_str() {
                    "pending" | "held" => {
                        "It has not arrived yet. Your Home stops delivering it.".into()
                    }
                    "stopped" | "expired" => {
                        "Your Home no longer delivers it, and nobody confirmed that it arrived."
                            .into()
                    }
                    _ => format!(
                        "It goes from your Home, with its photos and files. {friend} keeps it."
                    ),
                };
                let id = format!("delete-about-{}", it.asked);
                screen.text("delete-message", &id, TextRole::Paragraph, &words);
            }
            Some(Front::State(message)) => {
                let message = messages
                    .and_then(|list| list.find(&message.key))
                    .unwrap_or(message);
                self.state_card(screen, it, message);
            }
            Some(Front::Quiet(hours)) => {
                let on = self.news.as_ref().is_some_and(|news| news.quiet.is_some());
                quiet_card(screen, hours, on);
            }
            Some(Front::Keeps) => {
                screen.dialog("keeps-card", "How long messages stay", "", "Close", true);
                screen.text("keeps-card", "keeps-about", TextRole::Paragraph, KEEPS);
            }
            Some(Front::RemoveGuest { name, .. }) => {
                let name = label(name, "this guest");
                let title = format!("Remove {name}?");
                screen.dialog("remove-guest", &title, "Remove", "Cancel", true);
                let words = "They leave the conversation at once. They can ask to join again.";
                let id = format!("remove-about-{}", it.asked);
                screen.text("remove-guest", &id, TextRole::Paragraph, words);
            }
        }
    }

    fn friend(&self, it: &Window) -> String {
        let chat = it.talk.as_deref().and_then(|id| self.whose(id));
        label(chat.map_or("", |chat| &chat.name), "Your contact")
    }

    /// Where a message to or from a contact is, and since when.
    fn state_card(&self, screen: &mut Screen, it: &Window, message: &Message) {
        let friend = self.friend(it);
        let contact = it.talk.as_deref().and_then(|id| self.whose(id));
        let new_key = contact.is_some_and(|chat| chat.on_hold);
        let look = MomentLook::DayAndClock;
        let at = |words: &str, at: Option<u64>, after: &str| {
            let mut span = Span::plain(words);
            span.when = at.and_then(|at| when(at, look));
            vec![span, Span::plain(after)]
        };
        let (title, spans) = match message.state.as_str() {
            "" if message.written.is_some() => {
                let mut spans = at("Written ", message.written, ", ");
                spans.extend(at("arrived ", message.arrived, "."));
                ("It came later", spans)
            }
            "" => ("It is here", at("Written ", Some(message.at), ".")),
            "arrived" => {
                let after = format!(". {friend}’s Home has confirmed it.");
                ("It arrived", at("Arrived ", message.arrived, &after))
            }
            "held" => {
                let words = format!(
                    "You blocked {friend}, so your Home holds it back. It goes out when you end \
                    the block. Delete it if it should not."
                );
                ("Not there yet", vec![Span::plain(words)])
            }
            "pending" if new_key => {
                let words = format!(
                    "{friend} has a new key, so your Home holds it back. It goes out when you \
                    confirm the key in People. Delete it if it should not."
                );
                ("Not there yet", vec![Span::plain(words)])
            }
            "pending" if message.newer => {
                ("Not there yet", vec![Span::plain(needs_update(&friend))])
            }
            "pending" => {
                let words = match message.files.is_empty() {
                    true => format!(
                        "Your Home keeps it and delivers it as soon as it reaches {friend}’s Home. \
                        You need not do anything."
                    ),
                    false => format!(
                        "Your Home keeps it and delivers it as soon as {friend}’s Home can take \
                        it. You need not do anything."
                    ),
                };
                ("Not there yet", vec![Span::plain(words)])
            }
            _ => {
                let words =
                    "Your Home no longer delivers it, and nobody confirmed that it arrived.";
                ("Not confirmed", vec![Span::plain(words)])
            }
        };
        screen.dialog("message-state", title, "", "OK", true);
        screen.spans(
            "message-state",
            "message-state-about",
            TextRole::Paragraph,
            spans,
        );
    }

    /// All photos and files of one message.
    fn files_card(&self, screen: &mut Screen, message: &Message) {
        let count = message.attached().count();
        screen.dialog("files", &format!("{count} files"), "", "Close", true);
        for (at, file) in message.attached().enumerate() {
            let card = format!("file-{at}");
            screen.group(Some("files"), &card, "", Arrangement::Card);
            if self.picture_is_ready(&file.id) {
                let image = Image {
                    source: Picture::Own(file.id.clone()),
                    alt: label(&file.name, "Picture"),
                    size: Size::Medium,
                };
                screen.put(
                    Some(&card),
                    &format!("file-{at}-picture"),
                    Body::Image(image),
                );
            }
            let name = Span::plain(label(&file.name, "File"));
            let about = quiet(format!("\n{}", self.about_file(file)));
            let id = format!("file-{at}-name");
            screen.spans(&card, &id, TextRole::Paragraph, vec![name, about]);
            let row = format!("file-{at}-does");
            screen.group(Some(&card), &row, "", Arrangement::Row);
            for (does, words, icon) in [
                ("open", "Open", "open"),
                ("keep", "Keep in Library", "folder"),
                ("save", "Save to this device", "download"),
            ] {
                screen.button(&row, &format!("{does}-{at}"), words, Look::Plain, icon);
            }
        }
    }

    /// The size of a file, its kind, and whether its picture is on the way.
    fn about_file(&self, file: &Attached) -> String {
        let mut about = format_bytes(file.size);
        if let Some(kind) = kind_words(&file.media_type) {
            about.push_str(&format!(" · {kind}"));
        }
        if self.picture_comes(file) {
            about.push_str(" · ");
            about.push_str("Loading the picture…");
        }
        about
    }

    /// A file for Community after the question: what happened to it.
    fn post_panel(&self, screen: &mut Screen, parent: &str, post: &Post) {
        let file = named_size(&post.name, &format_bytes(post.size));
        let shared_at = |link: &str| format!("Shared: {}", theirs(link));
        let library = "Shared from Library. You can stop sharing it there.".to_string();
        let mut lines = vec![file];
        // An address that Home has given stays there, whatever comes later.
        lines.extend(post.link.as_deref().map(shared_at));
        let (title, words, again) = match &post.step {
            Step::Ask => return,
            Step::Looking => ("Looking at the file…", vec![], ""),
            Step::Working => ("Sharing and posting…", vec![], ""),
            Step::Posted => ("Posted in Community", vec![], ""),
            Step::NotPosted(words) => (
                "Shared, not posted",
                vec![words.clone(), library],
                "Retry post",
            ),
            Step::Failed(words) => ("Not posted", vec![words.clone()], ""),
            Step::Unsure => (
                "Post not confirmed",
                vec!["Couldn't confirm the post. Check Community, or try again.".into()],
                "Try again",
            ),
            Step::Stopped => (
                "Post not confirmed",
                vec![
                    "Sharing stopped in Library. Check Community to see whether it was posted."
                        .into(),
                ],
                "",
            ),
        };
        lines.extend(words);
        screen.group(Some(parent), "post-panel", title, Arrangement::Card);
        screen.status("post-panel", "post-title", title, Tone::Accent);
        for (at, line) in lines.iter().enumerate() {
            let id = format!("post-line-{at}");
            screen.text("post-panel", &id, TextRole::Paragraph, line);
        }
        if matches!(post.step, Step::Looking | Step::Working) {
            return;
        }
        screen.group(Some("post-panel"), "post-buttons", "", Arrangement::Row);
        if !again.is_empty() {
            screen.button(
                "post-buttons",
                "post-retry",
                again,
                Look::Primary,
                "refresh",
            );
        }
        if post.folder.is_some() || post.link.is_some() || post.in_library {
            let words = "Open in Library";
            screen.button("post-buttons", "post-library", words, Look::Plain, "folder");
        }
        screen.button("post-buttons", "post-close", "Close", Look::Plain, "close");
    }

    // -- rows ----------------------------------------------------------------

    /// The rows of one block for the screen of a window, when it still shows
    /// that list.
    pub fn part(&self, window: u32, which: Which, block: u32) -> Option<RowsPart> {
        let it = self.windows.get(&window)?;
        let access = self.access.as_ref();
        let (version, first, mut rows): (u64, u32, Vec<Row>) = match which {
            Which::Chats => {
                let (first, rows) = self.chats.block(block)?;
                let rows = rows.iter().map(|chat| self.chat_row(chat));
                (self.chats.version, first, rows.collect())
            }
            Which::People => {
                let (first, rows) = self.people.block(block)?;
                (
                    self.people.version,
                    first,
                    rows.iter().map(person_row).collect(),
                )
            }
            Which::Talk => {
                let talk = it.talk.as_deref()?;
                let list = self.talks.get(talk)?;
                let (first, rows) = list.block(block)?;
                let rows = rows
                    .iter()
                    .map(|message| self.message_row(it, talk, message));
                (list.version, first, rows.collect())
            }
            Which::Found => (self.found.version, 0, hit_rows(&self.found, true)),
            Which::Hits => {
                let search = it.search.as_ref()?;
                (search.version, 0, hit_rows(search, false))
            }
            Which::Waiting => {
                let rows = access?.waiting.iter().map(|guest| {
                    let answer = row_button("answer", "Answer in Inbox", "check");
                    let refuse = row_button("refuse", "Refuse", "close");
                    let asks = |device: &str| format!("{device} wants to join. ");
                    guest_row(guest, asks, vec![answer, refuse])
                });
                (self.access_version, 0, rows.collect())
            }
            Which::Guests => {
                let rows = access?.guests.iter().map(|guest| {
                    let remove = row_button("remove", "Remove", "close");
                    let came = |device: &str| format!("{device} is here with the link. ");
                    guest_row(guest, came, vec![remove])
                });
                (self.access_version, 0, rows.collect())
            }
            Which::Members => {
                let rows = access?.members.iter().enumerate().map(|(at, member)| {
                    let name = member.name.as_deref().unwrap_or_default();
                    let role = match member.role.as_str() {
                        "owner" | "admin" => "Conversation manager",
                        _ => "Member",
                    };
                    let name = Span::plain(label(name, "Unverified member"));
                    let cells = vec![vec![name], vec![quiet(role)]];
                    row(format!("member-{at}"), cells, "person")
                });
                (self.access_version, 0, rows.collect())
            }
            Which::Invites => {
                let rows = access?.invites.iter().map(|invite| {
                    let mut ends = quiet("Ends ");
                    ends.when = when(invite.ends, MomentLook::DayAndClock);
                    let cells = vec![vec![Span::plain("Invitation")], vec![ends]];
                    let mut row = row(invite.id.clone(), cells, "mail");
                    row.buttons = vec![row_button("cancel", "Cancel", "close")];
                    row
                });
                (self.access_version, 0, rows.collect())
            }
        };
        // A block can be newer than the length that Home named before it.
        let total = match which {
            Which::Chats => self.chats.total,
            Which::People => self.people.total,
            Which::Talk => self.talks.get(it.talk.as_deref()?)?.total,
            _ => rows.len() as u32,
        };
        rows.truncate(total.saturating_sub(first) as usize);
        self.words.say_rows(&mut rows);
        let id = match which {
            Which::Talk => self.list_id(it.talk.as_deref()?),
            _ => which.id().into(),
        };
        let mut part = RowsPart {
            id,
            version,
            first,
            rows,
        };
        // Home takes all rows of a part or none. One that it would refuse must
        // not hide the messages beside it, so it says only its words.
        if check_part(&part).is_err() {
            part.rows.iter_mut().for_each(plainer);
        }
        Some(part)
    }

    fn chat_row(&self, chat: &facts::Chat) -> Row {
        let state = self.news.as_ref().map(|news| news.state);
        let detail = match (chat.shared, !chat.closed().is_empty(), &chat.last) {
            (true, ..) => state.map_or("Opening", Way::words).into(),
            (_, true, _) => chat.closed().into(),
            (.., Some(last)) if last.own => {
                let words = label(&last.text, "Message");
                format!("You: {words}")
            }
            (.., Some(last)) => label(&last.text, "Message"),
            _ if chat.unread => "New message".into(),
            _ if chat.last_unknown => "Direct message".into(),
            _ => "No messages yet".into(),
        };
        let mut name = Span::plain(label(&chat.name, "Contact"));
        if chat.unread {
            name.style = Style::STRONG;
        }
        let icon = if chat.shared { "people" } else { "person" };
        let mut title = vec![name];
        let at = chat.last.as_ref().map_or(0, |last| last.at);
        title.extend(ago(at));
        let mut row = row(chat.id.clone(), vec![title, vec![quiet(detail)]], icon);
        if chat.unread {
            let count = match chat.count {
                count @ 0..=99 => count.to_string(),
                _ => "99+".into(),
            };
            let label = match chat.count {
                0 => "Unread".into(),
                _ => format!("{count} unread"),
            };
            row.badges.push(Badge {
                label,
                tone: Tone::Accent,
            });
        }
        row
    }

    fn message_row(&self, it: &Window, talk: &str, message: &Message) -> Row {
        let shared = talk == SHARED;
        let mut text = Vec::new();
        if let Some(answers) = &message.answers {
            let whom = match answers.own {
                true => "You".into(),
                false => self.friend(it),
            };
            let gone = "This message is not here any more";
            let words = answers.text.as_deref();
            let words = words.map_or(gone.into(), |words| label(words, "Message"));
            // Each half is somebody's words or a sentence of Chat.
            text.push(quiet(self.words.quoted(&whom, &words)));
        }
        text.extend(body(message));
        for file in message.attached() {
            let start = if text.is_empty() { "" } else { "\n" };
            let name = label(&file.name, "File");
            text.push(Span::plain(format!("{start}{name}")));
            text.push(quiet(format!("\n{}", self.about_file(file))));
        }
        if text.iter().all(|span| span.text.trim().is_empty()) {
            text = vec![quiet("Empty message")];
        }
        let mut row = row(message.key.clone(), Vec::new(), "");
        let mut at = Span::plain("");
        at.when = when(message.at, MomentLook::DayAndClock);
        if message.kind.as_deref() == Some("system") {
            // It happened and nobody wrote it. Without a name beside it Home
            // shows it as a quiet line, whoever came or went.
            row.cells = vec![text, Vec::new(), vec![at]];
            return row;
        }
        row.own = message.own;
        let mark = |label: &str| Badge {
            label: label.into(),
            tone: Tone::Warning,
        };
        let on_its_way = self.is_on_its_way(message);
        let long = message.long;
        // Nothing goes to somebody who is no longer a contact.
        let contact = self.whose(talk);
        let removed = contact.is_some_and(|chat| chat.removed);
        let held = contact.is_some_and(|chat| chat.on_hold);
        match message.state.as_str() {
            "arrived" => row.badges.push(Badge {
                label: "Arrived".into(),
                tone: Tone::Good,
            }),
            "held" => row.badges.push(mark("Not there yet")),
            "sending" | "unconfirmed" | "pending" if held => row.badges.push(mark("Not there yet")),
            "sending" | "unconfirmed" | "pending" if removed => row.badges.push(mark("Expired")),
            "sending" => row.badges.push(mark("Sending")),
            "unconfirmed" => row.badges.push(mark("Delivery unconfirmed")),
            "unknown" => row.badges.push(mark("Delivery status unavailable")),
            "pending" if long && !message.home_delivers => row.badges.push(mark("Unconfirmed")),
            "pending" if message.newer => {
                row.badges.push(mark("Not there yet"));
                text.push(quiet(format!("\n{}", needs_update(&self.friend(it)))));
            }
            "pending" => row.badges.push(mark("Sending")),
            "expired" => row.badges.push(mark("Expired")),
            "stopped" => row.badges.push(mark("Not delivered")),
            _ => {}
        }
        for (key, words) in [(&it.new_from, "New from here"), (&it.found, "Found")] {
            if key.as_ref() == Some(&message.key) {
                row.badges.push(Badge {
                    label: words.into(),
                    tone: Tone::Accent,
                });
            }
        }
        if message.written.is_some() && message.arrived.is_some() {
            let mut arrived = quiet("\nArrived ");
            arrived.when = message
                .arrived
                .and_then(|at| when(at, MomentLook::DayAndClock));
            text.push(arrived);
        }
        let waits = matches!(message.state.as_str(), "pending" | "expired");
        let ended = self.ended(message);
        let can_send = !message.home_delivers && (message.files.is_empty() || ended.is_none());
        if message.own && !shared && !removed && waits && message.request.is_some() && can_send {
            let writes = self.writes(talk).is_ok();
            let tried = self.tried_again(message);
            let note = ended.map(str::to_string);
            let waits = long || tried.is_some() || stopped_at_home(message);
            let note = note.or_else(|| waits.then(|| waiting_note(message, writes)));
            if let Some(note) = note {
                text.push(quiet(format!("\n{note}")));
            }
            if let (Some(tried), None) = (tried, ended) {
                let mut again = quiet(" Tried again ");
                again.when = tried.and_then(|at| when(at, MomentLook::Clock));
                text.push(again);
            }
            if stopped_at_home(message) {
                // The note says what helps.
            } else if writes && !self.is_sending(talk) {
                row.buttons.push(match ended {
                    Some(_) => row_button("again", "Send again", ""),
                    None => row_button("retry", "Retry", ""),
                });
            } else if on_its_way {
                row.badges.push(mark("Trying again"));
            }
        }
        let mut offers = Vec::new();
        let found = leads(message);
        match found.len() {
            0 => {}
            // All of them have a card. Two still stand at the message itself.
            1 | 2 => offers.extend(found.iter().enumerate().map(|(at, one)| {
                let number = at + 1;
                let words = match (one, found.len()) {
                    (Leads::File(..), 1) => "Open the file".into(),
                    (Leads::File(..), _) => format!("Open the file ({number})"),
                    (Leads::Person(_), 1) => "Add this ID".into(),
                    (Leads::Person(_), _) => format!("Add this ID ({number})"),
                };
                row_button(&format!("lead-{at}"), &words, "")
            })),
            count => offers.push(row_button("leads", &format!("{count} files and IDs"), "")),
        }
        let first = message.attached().next();
        if let Some(file) = message
            .attached()
            .find(|file| self.picture_is_ready(&file.id))
        {
            row.picture = Some(Picture::Own(file.id.clone()));
            row.picture_alt = label(&file.name, "Picture");
        }
        match (first, message.attached().count()) {
            (Some(_), 1) => {
                offers.push(row_button("open", "Open", ""));
                offers.push(row_button("save", "Save to this device", ""));
                offers.push(row_button("keep", "Keep in Library", ""));
            }
            (Some(_), count) => {
                offers.push(row_button("files", &format!("Show all {count} files"), ""));
            }
            (None, _) => {}
        }
        let answers = message.answers.as_ref();
        if answers.is_some_and(|answers| answers.message.is_some()) {
            offers.push(row_button("quote", "Show what it answers", ""));
        }
        let room = MAX_ROW_BUTTONS - row.buttons.len();
        row.buttons.extend(offers.into_iter().take(room));
        let who = match message.own {
            true => "You".into(),
            false => label(message.who.as_deref().unwrap_or_default(), "Someone"),
        };
        row.cells = vec![text, vec![Span::plain(who)], vec![at]];
        row
    }
}

fn needs_update(friend: &str) -> String {
    format!(
        "{friend}’s Home needs its next update before it can take photos and files. \
        Your Home keeps this and delivers it then. You need not do anything."
    )
}

mod rows;
use rows::*;
