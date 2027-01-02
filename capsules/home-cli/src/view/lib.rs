//! Home's Terminal view: type a command, or press a button.
//!
//! The view holds no right. Home sends it the words to show, again each time
//! they change, and Home's page does what a person presses here: it opens the
//! app, changes the view or signs out. So a mistake in this program can show
//! wrong words, and nothing else.
//!
//! The same package has the program of `elastos home`. For that one nothing of
//! this is built: a sealed app is for the worker alone.
#![cfg(any(test, target_arch = "wasm32"))]
use elastos_capsule_os::{
    export_app, App, Block, Bus, Choice, Confirmation, Control, Document, Event, HostError, Item,
    Span, Table,
};

mod words;
use words::{plain, Home, Told};

const COMMAND: &str = "command";
const SHOW: &str = "show";
const MORE_APPS: &str = "apps.more";
// Home's page knows these names (docs/HOME_SHELL_HOST_CONTRACT.md).
const OPEN: &str = "home.open.";
const DESKTOP: &str = "home.view.home-desk";
const SIGN_OUT: &str = "home.sign-out";

/// A screen has eight controls: the field, the choice and six more.
const APPS_AT_ONCE: usize = 5;
const NEWS_AT_ONCE: usize = 10;
const PEOPLE_AT_ONCE: usize = 30;

const PAGES: [(&str, Page); 6] = [
    ("home", Page::Home),
    ("apps", Page::Apps),
    ("inbox", Page::Inbox),
    ("people", Page::People),
    ("system", Page::System),
    ("help", Page::Help),
];
const COMMANDS: [(&str, &str); 9] = [
    ("home", "Your name, news and version"),
    ("apps", "Your apps, five at a time"),
    ("open library", "Open an app by its name or number"),
    ("inbox", "What is new, and what waits for you"),
    ("people", "Your contacts"),
    ("system", "Version and Home view"),
    ("desktop", "Go to the Desktop"),
    ("sign out", "Sign out of this Home"),
    ("help", "This list"),
];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Home,
    Apps,
    Inbox,
    People,
    System,
    Help,
}

#[derive(Default)]
struct Terminal {
    /// What Home told last. Nothing to show before that.
    home: Option<Home>,
    page: Page,
    first_app: usize,
    /// The app a command named, by its id. Home may tell a new list meanwhile.
    asked: Option<String>,
    notice: String,
}

fn words(text: &str) -> Vec<Span> {
    vec![Span::Plain(text.into())]
}

/// The name of the button that opens this app, when Home's page can open it.
fn open_action(id: &str) -> Option<String> {
    let known =
        |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_.".contains(&byte);
    let short = !id.is_empty() && OPEN.len() + id.len() <= 64;
    (short && id.bytes().all(known)).then(|| format!("{OPEN}{id}"))
}

impl Terminal {
    fn go(&mut self, page: Page) {
        self.page = page;
        self.asked = None;
        self.notice.clear();
        self.first_app = 0;
    }

    fn offers_people(&self) -> bool {
        self.home.as_ref().is_none_or(Home::has_people)
    }

    fn command(&mut self, line: &str) {
        let line = plain(line, 200).to_lowercase();
        let mut parts = line.split_whitespace();
        let (first, rest) = (
            parts.next().unwrap_or(""),
            parts.collect::<Vec<_>>().join(" "),
        );
        let page = match (first, rest.as_str()) {
            ("", _) => return,
            ("open", "") => Page::Apps,
            ("open", app) => return self.ask_to_open(app),
            // Home tells the news by itself, so to refresh is to look again.
            ("home" | "status" | "summary" | "whoami" | "refresh" | "r", "") => Page::Home,
            ("apps" | "ls" | "app" | "targets", "") => Page::Apps,
            ("inbox" | "news" | "requests" | "approvals" | "approval" | "approve", "") => {
                Page::Inbox
            }
            ("people" | "contacts" | "contact" | "discovery", "") if self.offers_people() => {
                Page::People
            }
            ("system" | "settings" | "sys", "") => Page::System,
            ("wallets", "") => return self.ask_to_open("wallet"),
            ("exits" | "exit-nodes" | "invoke" | "call" | "debug" | "dev", _) => {
                self.go(Page::Help);
                self.notice = "This one is in the terminal window of your computer. \
                               Type elastos home there."
                    .into();
                return;
            }
            ("help" | "?", "") => Page::Help,
            ("desktop" | "exit" | "close" | "quit" | "q" | "/q" | "/quit", "")
            | ("system", "shell home-desk" | "shell home-gui") => {
                self.go(Page::System);
                self.notice = "Press Desktop, and Home changes the view.".into();
                return;
            }
            ("signout" | "logout" | "sign-out", "") | ("sign", "out") | ("log", "out") => {
                self.go(Page::System);
                self.notice = "Press Sign out, and Home asks once more.".into();
                return;
            }
            _ => return self.ask_to_open(&line),
        };
        self.go(page);
    }

    /// A command never opens an app by itself. It finds the app, and the
    /// person presses the button that Home acts on.
    fn ask_to_open(&mut self, name: &str) {
        let found = self.home.as_ref().and_then(|home| home.find(name));
        self.go(if found.is_some() {
            Page::Apps
        } else {
            self.page
        });
        match found {
            Some(id) => self.asked = Some(id),
            None => {
                self.notice = format!("Nothing here is called “{}”. Type help.", plain(name, 60));
            }
        }
    }

    fn apps(&self, home: &Home, page: &mut Document) -> Result<(), String> {
        if let Some(app) = home
            .apps
            .iter()
            .find(|app| Some(&app.id) == self.asked.as_ref())
        {
            page.heading(1, &app.title)?;
            if !app.about.is_empty() {
                page.paragraph(&app.about)?;
            }
            return match open_action(&app.id) {
                Some(action) => page.button(&action, &format!("Open {}", app.title)),
                None => page.paragraph("Open it on the Desktop."),
            };
        }
        page.heading(1, "Apps")?;
        if home.apps.is_empty() {
            return page.paragraph("There are no apps.");
        }
        let first = if self.first_app < home.apps.len() {
            self.first_app
        } else {
            0
        };
        let shown = home.apps.iter().enumerate().skip(first).take(APPS_AT_ONCE);
        // Two columns: a phone has no room for one that holds only the number.
        let row = |(place, app): (usize, &words::Entry)| {
            vec![format!("{}. {}", place + 1, app.title), app.about.clone()]
        };
        let headers = ["App", "What it does"].map(String::from).to_vec();
        page.push(Block::Table(Table(
            headers,
            shown.clone().map(row).collect(),
        )))?;
        for (_, app) in shown {
            if let Some(action) = open_action(&app.id) {
                page.button(&action, &format!("Open {}", app.title))?;
            }
        }
        if home.apps.len() > APPS_AT_ONCE {
            page.button(MORE_APPS, "More apps")?;
        }
        Ok(())
    }

    fn inbox(&self, home: &Home, page: &mut Document) -> Result<(), String> {
        page.heading(1, "Inbox")?;
        if home.news.is_empty() {
            page.paragraph("Nothing is new.")?;
        } else {
            let line = |news: &words::News| {
                let mark = if news.unread { "New: " } else { "" };
                let title = Span::Strong(format!("{mark}{}", news.title));
                Item::Spans(vec![title, Span::Plain(format!(" {}", news.text))])
            };
            let items = home.news.iter().take(NEWS_AT_ONCE).map(line).collect();
            page.push(Block::List {
                ordered: false,
                items,
            })?;
        }
        self.offer(home, page, "inbox")
    }

    fn people(&self, home: &Home, page: &mut Document) -> Result<(), String> {
        page.heading(1, "People")?;
        if home.people.is_empty() {
            page.paragraph("You have no contacts yet.")?;
        } else {
            let names = home.people.iter().take(PEOPLE_AT_ONCE);
            let items = names.map(|name| Item::Spans(words(name))).collect();
            page.push(Block::List {
                ordered: false,
                items,
            })?;
            if let Some(more) = home.people.len().checked_sub(PEOPLE_AT_ONCE + 1) {
                page.paragraph(&format!("And {} more.", more + 1))?;
            }
        }
        self.offer(home, page, "people")
    }

    /// The button for an app that this Home has.
    fn offer(&self, home: &Home, page: &mut Document, id: &str) -> Result<(), String> {
        match home.apps.iter().find(|app| app.id == id) {
            Some(app) => page.button(&format!("{OPEN}{id}"), &format!("Open {}", app.title)),
            None => Ok(()),
        }
    }

    fn leave(&self, page: &mut Document) -> Result<(), String> {
        page.button(DESKTOP, "Desktop")?;
        page.push(Block::ModalConfirm(Confirmation(
            Control::new(SIGN_OUT, "Sign out"),
            words("Sign out of this Home?"),
        )))
    }

    fn welcome(&self, home: &Home, page: &mut Document) -> Result<(), String> {
        page.heading(
            1,
            &match home.person.as_str() {
                "" => "Hello".to_string(),
                name => format!("Hello, {name}"),
            },
        )?;
        page.paragraph(&match home.unread {
            0 => "Nothing in Inbox is new.".to_string(),
            many => format!("New in Inbox: {many}."),
        })?;
        page.paragraph(&format!(
            "{} apps. ElastOS {}.",
            home.apps.len(),
            home.version
        ))?;
        self.offer(home, page, "inbox")?;
        self.leave(page)
    }

    fn system(&self, home: &Home, page: &mut Document) -> Result<(), String> {
        page.heading(1, "System")?;
        page.paragraph(&format!("ElastOS {}. This view is Terminal.", home.version))?;
        self.offer(home, page, "system")?;
        self.leave(page)
    }

    fn help(&self, page: &mut Document) -> Result<(), String> {
        page.heading(1, "Help")?;
        let headers = ["Type", "To see"].map(String::from).to_vec();
        let offered =
            (COMMANDS.iter()).filter(|(name, _)| *name != "people" || self.offers_people());
        let rows = offered.map(|(name, about)| vec![name.to_string(), about.to_string()]);
        page.push(Block::Table(Table(headers, rows.collect())))
    }
}

impl App for Terminal {
    fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        let Some(home) = &self.home else {
            page.paragraph("Waiting for Home…")?;
            return Ok(page);
        };
        if !self.notice.is_empty() {
            page.paragraph(&self.notice)?;
        }
        let shown = match self.page {
            Page::People if !home.has_people() => Page::Home,
            page => page,
        };
        match shown {
            Page::Home => self.welcome(home, &mut page)?,
            Page::Apps => self.apps(home, &mut page)?,
            Page::Inbox => self.inbox(home, &mut page)?,
            Page::People => self.people(home, &mut page)?,
            Page::System => self.system(home, &mut page)?,
            Page::Help => self.help(&mut page)?,
        }
        page.text_field(COMMAND, "Type a command, or help")?;
        let selected = PAGES.iter().find(|(_, page)| *page == shown);
        let offered = (PAGES.iter()).filter(|(_, page)| *page != Page::People || home.has_people());
        page.push(Block::Choice {
            control: Control::new(SHOW, "Show"),
            state: Choice::Select {
                options: offered.map(|(name, _)| name.to_string()).collect(),
                selected: selected.map_or("home", |(name, _)| name).to_string(),
            },
        })?;
        Ok(page)
    }

    async fn on_event<B: Bus>(&mut self, event: Event, _bus: &mut B) -> Result<(), HostError> {
        match event {
            // Words that cannot be read change nothing on the screen.
            Event::Message(bytes) => {
                if let Ok(Told { home_view }) = serde_json::from_slice(&bytes) {
                    self.home = Some(home_view.plain());
                }
            }
            Event::TextSubmitted { text, .. } => self.command(&text),
            Event::SelectChanged { option, .. } => {
                if let Some((_, page)) = PAGES.iter().find(|(name, _)| *name == option) {
                    self.go(*page);
                }
            }
            Event::Pressed(action) if action == MORE_APPS => {
                let all = self.home.as_ref().map_or(0, |home| home.apps.len());
                let next = self.first_app + APPS_AT_ONCE;
                self.first_app = if next < all { next } else { 0 };
            }
            // Home's page does it. These words stay only when it could not.
            Event::Pressed(_) | Event::Confirmed(_) => {
                self.notice = "Home is on it. If nothing happens, press again.".into();
            }
            _ => {}
        }
        Ok(())
    }
}

export_app!(Terminal, "wit/core-0.1", "wit/ui-0.2", "wit/modules-0.1");

#[test]
fn desktop_commands_offer_the_same_desktop_button() {
    let mut terminal = Terminal {
        home: Some(Home {
            version: "test".into(),
            person: "Ada".into(),
            unread: 0,
            apps: vec![],
            news: vec![],
            people: vec![],
        }),
        ..Terminal::default()
    };
    let desktop = Block::Button(Control::new("home.view.home-desk", "Desktop"));
    for command in ["desktop", "system shell home-gui", "system shell home-desk"] {
        terminal.command(command);
        assert!(terminal.page == Page::System, "{command}");
        assert_eq!(terminal.notice, "Press Desktop, and Home changes the view.");
        assert!(terminal.screen().unwrap().blocks().contains(&desktop));
    }
}

#[cfg(test)]
mod tests;
