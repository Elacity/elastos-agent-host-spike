//! Every element of the larger screen, `elastos:ui@0.3`, in one small app.
//!
//! Each part of the app is one tab. A tab shows what it is about and what the
//! person did there last. `docs/UI_V03.md` says what each element is for.
//!
//! ```text
//! cargo test                      the app without a Home
//! elastos capsule build .         the app as people install it
//! ```

mod files;
mod game;
mod notes;
mod paint;

use elastos_capsule_os::v3::{
    text_in, Answer, App, Arrangement, Ending, Event, Happening, Home, MomentLook, OptionRow,
    Picture, Row, Screen, Service, Size, Span, Style, TextRole, Tone, WindowWidth, Work,
};

/// Noon on the day this contract was written. Home writes it out for each
/// person in their own way.
const WRITTEN: u64 = 1_798_113_600_000;
const PICTURE: &str = "sunrise";

pub struct Kit {
    tab: String,
    /// What the person did last, for the line at the foot.
    did: String,
    form: Form,
    files: files::Files,
    notes: notes::Notes,
    game: game::Game,
    home: HomePart,
    dialog: bool,
    /// The second window, while it is open.
    second: Option<u32>,
    has_picture: bool,
}

/// What stands in the fields.
struct Form {
    name: String,
    about: String,
    find: String,
    pieces: String,
    day: String,
    mail: String,
    site: String,
    alerts: bool,
    country: String,
    size: String,
    days: Vec<String>,
    volume: i64,
}

/// What Home's services answered.
#[derive(Default)]
struct HomePart {
    people: String,
    question: String,
    copying: Option<u64>,
    copied: (u64, Option<u64>),
}

impl Default for Kit {
    fn default() -> Self {
        Self {
            tab: "basics".into(),
            did: String::new(),
            form: Form {
                name: String::new(),
                about: String::new(),
                find: String::new(),
                pieces: "3".into(),
                day: "2026-12-24".into(),
                mail: String::new(),
                site: String::new(),
                alerts: true,
                country: "c5".into(),
                size: "m".into(),
                days: vec!["mon".into()],
                volume: 40,
            },
            files: files::Files::default(),
            notes: notes::Notes::default(),
            game: game::Game::default(),
            home: HomePart::default(),
            dialog: false,
            second: None,
            has_picture: false,
        }
    }
}

impl App for Kit {
    fn windows(&self) -> Vec<u32> {
        [Some(0), self.second].into_iter().flatten().collect()
    }

    fn screen(&self, window: u32, page: &mut Screen) {
        if window != 0 {
            page.title("A second window");
            page.heading("title", 1, "The same app, another window");
            page.text("text", "What you do here comes to the same program.");
            page.button("close", "Close this window").icon("close");
            return;
        }
        page.title("Screen kit");
        page.heading("title", 1, "Screen kit");
        page.tabs("tabs", "Parts", &self.tab, |page| {
            page.page("basics", "Basics", |page| self.basics(page));
            page.page("form", "Fields", |page| self.fields(page));
            page.page("files", "Files", |page| self.files.screen(page))
                .icon("folder");
            let unread = self.notes.unread();
            let notes = page.page("notes", "Notes", |page| self.notes.screen(page));
            if unread > 0 {
                notes.badge(&unread.to_string(), Tone::Accent);
            }
            page.page("game", "Game", |page| self.game.screen(page))
                .icon("game");
            page.page("home", "Home", |page| self.of_home(page));
        });
        page.status("did", &self.did);
        if self.dialog {
            page.dialog("rename", "Rename the kit", |page| {
                page.field("new-name", "New name").value(&self.form.name);
            })
            .confirm("Rename");
        }
    }

    fn rows(&self, _: u32, list: &str, first: u32, count: u32) -> Vec<Row> {
        match list {
            "table" | "tiles" => self.files.rows(first, count),
            list => self.notes.rows(list, first, count),
        }
    }

    fn is_live(&self) -> bool {
        self.tab == "game" && self.game.plays()
    }

    async fn beat<H: Home>(&mut self, home: &mut H) -> Answer {
        self.game.beat(home).await
    }

    async fn on_event<H: Home>(&mut self, event: Event, home: &mut H) -> Answer {
        if !self.has_picture {
            home.put_picture(PICTURE, "image/png", &paint::sunrise())
                .await?;
            self.has_picture = true;
        }
        // One part may refuse; the person reads why, and the app goes on.
        let answer = match event.what() {
            Some(Happening::PageShown(_, page)) => {
                self.tab = page.clone();
                Ok(())
            }
            Some(Happening::WindowClosed) => {
                self.second = self.second.filter(|own| *own != event.window());
                Ok(())
            }
            _ => self.part(&event, home).await,
        };
        if let Err(why) = answer {
            self.did = why.said;
        }
        Ok(())
    }
}

impl Kit {
    async fn part<H: Home>(&mut self, event: &Event, home: &mut H) -> Answer {
        self.on_basics(event, home).await?;
        self.on_fields(event);
        self.on_home(event, home).await?;
        self.game.on_event(event);
        if let Some(did) = self.files.on_event(event, home).await? {
            self.did = did;
        }
        self.notes.on_event(event, home).await
    }

    // -- words, buttons and pictures -----------------------------------------

    fn basics(&self, page: &mut Screen) {
        page.toolbar("tools", "Tools", |page| {
            page.button("hello", "Say hello").icon("chat").primary();
            page.button("more", "More").menu("more-menu");
            page.button("copy", "Copy the greeting")
                .icon("copy")
                .copies("Hello from the kit");
            page.button("not-now", "Not now").enabled(false).quiet();
        });
        page.menu("more-menu", "More")
            .icon_item("ask-name", "Rename…", "edit")
            .checked_item("star", "Star", self.did == "Starred")
            .below("sub", "Open", "open-menu")
            .danger_item("reset", "Start over", "trash");
        page.menu("open-menu", "Open")
            .item("second", "A second window");
        let words = vec![
            Span::plain("Words can be "),
            Span::styled("strong", Style::STRONG),
            Span::plain(", "),
            Span::styled("stressed", Style::EMPHASIS),
            Span::plain(" or a "),
            Span::link("link", "https://elastos.info/"),
            Span::plain(". Written "),
            Span::time(WRITTEN, MomentLook::DayAndClock),
            Span::plain("."),
        ];
        page.rich("words", TextRole::Paragraph, words);
        page.code("code", "let kit = Screen::default();");
        let quote = vec![Span::plain("Home draws it. The app says what it is.")];
        page.rich("quote", TextRole::Quote, quote);
        page.rule("rule");
        page.group("points", Arrangement::Bullets, "", |page| {
            page.text("point-1", "No program of an app reaches Home's page.");
            page.text("point-2", "Every control has a name.");
        });
        page.grid("cards", |page| {
            page.card("card-1", |page| {
                page.heading("card-1-title", 2, "A picture");
                if self.has_picture {
                    let source = Picture::Own(PICTURE.into());
                    page.image("sunrise", source, "A sunrise in twelve colours")
                        .size(Size::Medium);
                }
                page.caption("card-1-text", "Drawn by the app itself.");
            });
            page.card("card-2", |page| {
                page.heading("card-2-title", 2, "Labels");
                page.row("labels", |page| {
                    page.badge("label-1", "New", Tone::Accent);
                    page.badge("label-2", "Done", Tone::Good);
                    page.badge("label-3", "Soon", Tone::Warning);
                    page.badge("label-4", "Late", Tone::Bad);
                });
            });
        });
        page.section("widths", "By width", |page| {
            page.text("wide", "This stands on wide windows only.")
                .wide_only();
            page.text("phone", "This stands on phones only.")
                .phone_only();
        });
    }

    async fn on_basics<H: Home>(&mut self, event: &Event, home: &mut H) -> Answer {
        match event.pressed() {
            Some("hello") => self.did = "Hello!".into(),
            Some("copy") => self.did = "The greeting is copied.".into(),
            Some("star") => self.did = "Starred".into(),
            Some("ask-name") => self.dialog = true,
            Some("reset") => {
                *self = Self {
                    second: self.second,
                    has_picture: self.has_picture,
                    ..Self::default()
                };
                self.did = "Everything is as it was at the start.".into();
            }
            Some("second") if self.second.is_none() => {
                let window = home.open_window("A second window", WindowWidth::Compact);
                self.second = Some(window.await?);
            }
            Some("close") => {
                home.close_window(event.window()).await?;
                self.second = None;
            }
            _ => {}
        }
        if let Some(name) = event.typed("new-name") {
            self.form.name = name.into();
        }
        if event.confirmed("rename") {
            self.did = format!("The kit is called {}.", self.form.name);
        }
        if event.confirmed("rename") || event.left("rename") {
            self.dialog = false;
        }
        Ok(())
    }

    // -- fields ----------------------------------------------------------------

    fn fields(&self, page: &mut Screen) {
        let form = &self.form;
        page.form("about-you", "About you", "Send", |page| {
            page.field("name", "Name")
                .value(&form.name)
                .hint("As on your door")
                .required();
            page.field("about", "About you").value(&form.about).lines();
            page.field("pieces", "Pieces")
                .value(&form.pieces)
                .number()
                .problem(match form.pieces.trim().parse::<u32>() {
                    Ok(_) => "",
                    Err(_) => "This is no whole number.",
                });
            page.field("day", "Day").value(&form.day).date();
            page.field("mail", "Mail").value(&form.mail).email();
            page.field("site", "Web page")
                .value(&form.site)
                .web_address();
        });
        page.field("find", "Find").value(&form.find).search();
        page.caption("found", &format!("{} letters", form.find.chars().count()));
        page.toggle("alerts", "Alerts", form.alerts);
        let mut country = page.choice("country", "Country").chosen(&form.country);
        for number in 1..=40 {
            country = country.option_row(OptionRow {
                key: format!("c{number}"),
                label: format!("Country {number}"),
                detail: if number % 2 == 0 { "warm" } else { "cool" }.into(),
                icon: Some("flag".into()),
            });
        }
        page.choice("size", "Size")
            .segments()
            .option("s", "Small")
            .option("m", "Medium")
            .option("l", "Large")
            .chosen(&form.size);
        let mut days = page.choice("days", "Days").radio().many();
        for (key, label) in [("mon", "Monday"), ("tue", "Tuesday"), ("wed", "Wednesday")] {
            days = days.option(key, label);
        }
        for day in &form.days {
            days = days.chosen(day);
        }
        page.slider("volume", "Volume", 0..=100, form.volume)
            .step(10);
    }

    fn on_fields(&mut self, event: &Event) {
        let form = &mut self.form;
        let fields = [
            ("name", &mut form.name),
            ("about", &mut form.about),
            ("pieces", &mut form.pieces),
            ("day", &mut form.day),
            ("mail", &mut form.mail),
            ("site", &mut form.site),
            ("find", &mut form.find),
        ];
        for (id, field) in fields {
            if let Some(text) = event.typed(id) {
                *field = text.into();
            }
        }
        if let Some(on) = event.toggled("alerts") {
            form.alerts = on;
            self.did = if on {
                "Alerts are on."
            } else {
                "Alerts are off."
            }
            .into();
        }
        for (id, field) in [("country", &mut form.country), ("size", &mut form.size)] {
            if let Some([key]) = event.chosen(id) {
                field.clone_from(key);
            }
        }
        if let Some(days) = event.chosen("days") {
            form.days = days.to_vec();
        }
        if let Some(volume) = event.slid("volume") {
            form.volume = volume;
        }
        if let Some(values) = event.sent("about-you") {
            let name = text_in(values, "name").unwrap_or_default();
            self.did = format!("Thank you, {name}.");
        }
    }

    // -- what Home does for an app ---------------------------------------------

    fn of_home(&self, page: &mut Screen) {
        page.row("home-buttons", |page| {
            page.button("people", "Count my contacts").icon("people");
            page.button("badge", "Count to three on the icon");
            page.button("library", "Open Library").icon("open");
            page.button("settings", "Show the lock").icon("lock");
        });
        page.text("home-people", &self.home.people);
        page.form("ask", "Ask the assistant", "Ask", |page| {
            page.field("question", "Question").required();
        });
        if self.home.copying.is_some() {
            let (done, of) = self.home.copied;
            page.progress("answering", "Waiting for the answer", done, of.unwrap_or(0))
                .can_stop();
        }
        page.text("answer", &self.home.question);
    }

    async fn on_home<H: Home>(&mut self, event: &Event, home: &mut H) -> Answer {
        match event.pressed() {
            Some("people") => {
                let people = Service::Contacts.resource();
                home.allow(&people, "read", "To count them").await?;
                let list = home.ask(Service::Contacts, "list", "{}").await?;
                let count = list.matches("\"id\"").count();
                self.home.people = format!("Home knows {count} contacts and people nearby.");
            }
            Some("badge") => home.badge(3).await?,
            Some("library") => home.open_app(event.press(), "library", "{}").await?,
            Some("settings") => {
                let settings = Service::Settings.resource();
                home.allow(&settings, "write", "To show you the page of the lock")
                    .await?;
                let page = r#"{"page":"lock"}"#;
                home.ask(Service::Settings, "open", page).await?;
            }
            _ => {}
        }
        if let Some(values) = event.sent("ask") {
            let question = text_in(values, "question").unwrap_or_default();
            let assistant = Service::Assistant.resource();
            for right in ["read", "write"] {
                home.allow(&assistant, right, "To ask your question")
                    .await?;
            }
            let models = home.ask(Service::Assistant, "models", "{}").await?;
            let Some(model) = files::first_text(&models, "id") else {
                self.home.question = "No assistant is there yet. Add one in Marketplace.".into();
                return Ok(());
            };
            let work = Work::Service {
                service: Service::Assistant,
                operation: "ask".into(),
            };
            let params = format!(
                r#"{{"model":{},"messages":[{{"who":"person","text":{}}}]}}"#,
                files::quoted(model),
                files::quoted(question)
            );
            self.home.question.clear();
            self.home.copied = (0, None);
            self.home.copying = Some(home.start(work, params.into_bytes()).await?);
        }
        let Some(task) = self.home.copying else {
            return Ok(());
        };
        if let Some(moved) = event.moved(task) {
            self.home.copied = moved;
        }
        if event.left("answering") {
            home.cancel_task(task).await?;
        }
        if let Some(ending) = event.ended(task) {
            self.home.question = match ending {
                Ending::Done(_) => String::from_utf8_lossy(&home.task_result(task).await?).into(),
                // What the model said before it broke off, and then why.
                Ending::Failed(why) => {
                    let words = home.task_result(task).await.unwrap_or_default();
                    let words = String::from_utf8_lossy(&words);
                    format!("{words}\n\n{}", why.said).trim().into()
                }
                Ending::Cancelled => "You stopped it.".into(),
            };
            self.home.copying = None;
        }
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
elastos_capsule_os::export_screen_app!(Kit);

#[cfg(test)]
mod tests;
