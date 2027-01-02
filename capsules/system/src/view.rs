//! What each section shows. Every word a person reads is here or comes from
//! Home.

use elastos_capsule_os::v3::words::*;

use crate::app::{Kept, Question, Section, System, Then, PAGE};
use crate::data::{self, *};
use crate::page::*;

mod cards;
mod device;
mod find;
mod kit;
mod notes;
mod update;

use cards::*;
use find::mark_found;
pub use find::words_of;
use kit::kit_words;
pub use notes::note_line;

const LONGEST_NAME: usize = 80;
/// Cards of one list. A screen has room for 2,000 elements, and Home's own page
/// has the rest.
const MOST_CARDS: usize = 60;
const NOBODY_ASKS: &str = "Nobody from ElastOS ever asks for your Recovery Kit, its password, \
                           your passphrase or a Wallet key.";

/// A size as people write it, in the units of the page before: 1 GB is a
/// thousand MB.
pub fn size(bytes: u64) -> String {
    let units = [(1_000_000_000, "GB"), (1_000_000, "MB"), (1_000, "KB")];
    match units.iter().find(|(unit, _)| bytes >= *unit) {
        Some((unit, name)) => {
            let tenths = (bytes * 10 + unit / 2) / unit;
            match tenths {
                0..=99 => format!("{}.{} {name}", tenths / 10, tenths % 10),
                _ => format!("{} {name}", tenths / 10),
            }
        }
        None => format!("{bytes} bytes"),
    }
}

/// 1,234,567
pub fn count(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

pub fn name_of(person: &Person) -> String {
    let name = line(&person.name, LONGEST_NAME);
    match name.is_empty() {
        true => "A contact without a name".into(),
        false => name,
    }
}

pub fn mine_name(mine: &Mine) -> String {
    match &mine.name {
        Some(name) => line(name, LONGEST_NAME),
        None => thing(&mine.kind).0.into(),
    }
}

/// What each thing is called, what sharing it means, and where it is used.
fn thing(kind: &str) -> (&'static str, &'static str, &'static str) {
    match kind {
        "remote_model" => (
            "AI model",
            "Contacts you say yes to can use the AI model on this computer. It keeps running here.",
            "Assistant",
        ),
        "browser_engine" => (
            "Browser Engine",
            "Contacts you say yes to can run their Browser pages on this computer.",
            "Browser",
        ),
        _ => (
            "Browser Exit",
            "Contacts you say yes to can open web pages through this computer.",
            "Browser",
        ),
    }
}

/// `did-provider` is written for a machine. A person reads "Identity".
fn plain_name(name: &str) -> String {
    let word = |word: &str| match word.to_lowercase().as_str() {
        "did" => "Identity".to_string(),
        "gba" => "GBA".into(),
        "ipfs" => "IPFS".into(),
        "cli" => "CLI".into(),
        "gui" => "GUI".into(),
        "net" => "Connection".into(),
        "wasm" => "WASM".into(),
        "microvm" => "microVM".into(),
        "ucity" => "uCity".into(),
        "metamask" => "MetaMask".into(),
        "unisat" => "UniSat".into(),
        "walletconnect" => "WalletConnect".into(),
        _ => {
            let mut letters = word.chars();
            let first = letters.next().map(|first| first.to_uppercase().to_string());
            first.unwrap_or_default() + letters.as_str()
        }
    };
    let words = name.split([' ', '_', '-']).filter(|word| !word.is_empty());
    let name = words.map(word).collect::<Vec<_>>().join(" ");
    match name.is_empty() {
        true => "Without a name".into(),
        false => line(&name, LONGEST_NAME),
    }
}

fn state_words(state: &str) -> String {
    match state.ends_with('.') || state.contains(". ") {
        true => line(state, MAX_NOTE),
        false if state.is_empty() => String::new(),
        false => plain_name(state),
    }
}

fn joined(words: &[String]) -> String {
    match words {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

impl System {
    pub fn screen(&self) -> Vec<Element> {
        let mut page = Paper::new();
        let split = Split {
            side_label: "Sections".into(),
            main_label: self.section.name().into(),
            main_shown: self.open,
        };
        page.with("main", Body::Split(split), |page| {
            page.group("side", "Sections", Arrangement::Column, |page| {
                self.side(page)
            });
            let body = Group {
                label: self.section.name().into(),
                arrangement: Arrangement::Column,
                accepts: Drops::default(),
                scrolls: false,
            };
            page.with("page", Body::Group(body), |page| {
                page.heading("title", 1, self.section.name());
                let said = self
                    .said
                    .as_ref()
                    .filter(|said| said.section == self.section);
                if let Some(said) = said {
                    let tone = if said.good { Tone::Good } else { Tone::Bad };
                    page.status("said", &said.text, tone);
                }
                self.section(page, self.section);
            });
        });
        self.question(&mut page);
        let mut screen = page.done();
        mark_found(&mut screen, self.find.trim());
        screen
    }

    fn side(&self, page: &mut Paper) {
        let field = Field {
            label: "Search settings".into(),
            kind: FieldKind::Search,
            value: self.find.clone(),
            hint: String::new(),
            max_bytes: 200,
            enabled: true,
            required: false,
            problem: String::new(),
            tells: Tells::WhileTyping,
        };
        page.put("find", Body::Field(field));
        let chosen = self.found().contains(&self.section);
        self.local(
            page,
            "sections",
            "Sections",
            "Nothing with this name.",
            |list| {
                list.chosen = Some(if chosen { self.section.key() } else { "" });
                // Enter opens the one with the keyboard, as everywhere.
                list.opens = true;
            },
        );
    }

    /// Agents are left out on a Home that cannot have any.
    pub fn offers(&self, section: Section) -> bool {
        let missing = |agents: &data::Agents| agents.state == "missing";
        let home = self.home.is.as_ref();
        section != Section::Agents
            || !(self.agents.is.as_ref().is_some_and(missing)
                || home.is_some_and(|home| home.agents == Some(false)))
    }

    /// A list whose rows the app has. Its version follows from what they say.
    fn local(
        &self,
        page: &mut Paper,
        id: &str,
        name: &str,
        empty: &str,
        with: impl FnOnce(&mut List<'_>),
    ) {
        let rows = self.local_rows(id).unwrap_or_default();
        let mut list = List {
            version: version(&rows),
            total: rows.len() as u32,
            empty,
            ..List::default()
        };
        with(&mut list);
        // Nothing chosen is an empty choice, which still lets a person choose.
        let nothing = list.chosen == Some("");
        page.list(id, name, list);
        if nothing {
            page.unchoose();
        }
    }

    fn section(&self, page: &mut Paper, section: Section) {
        match section {
            Section::Accounts => self.accounts(page),
            Section::Appearance => self.looks(page),
            Section::View => self.home_views(page),
            Section::Sharing => self.sharing(page),
            Section::Backup => self.backup(page),
            Section::Security => self.security(page),
            Section::Models => self.model_lists(page),
            Section::Agents => self.agent_list(page),
            Section::Updates => self.updates(page),
            Section::Storage => self.of_home(page, |page, home| {
                if let Some(disk) = &home.storage {
                    let message = match disk.level.as_str() {
                        "full" => "Make room before saving more files.",
                        "low" => "This computer is nearly full.",
                        _ => "Home keeps 2 GiB free for its work.",
                    };
                    page.text("disk.status", message);
                    page.fact("disk.total", "Capacity", &size(disk.total));
                    page.fact("disk.left", "Free space", &size(disk.available));
                    page.fact("disk.usable", "Available for new files", &size(disk.usable));
                } else {
                    page.text("disk.unknown", "Home could not check the disk. Try again.");
                }
                page.text(
                    "disk.help",
                    "Review Trash and downloaded models before you remove anything.",
                );
                page.button("open.storage", "Manage storage", Look::Primary, true);
                page.button("disk.again", "Look again", Look::Quiet, true);
            }),
            Section::Device => self.device(page),
            Section::Details => self.details(page),
        }
    }

    /// Shows what Home said last, or that it is asked, or why there is nothing.
    fn kept<T>(
        &self,
        page: &mut Paper,
        id: &str,
        kept: &Kept<T>,
        shows: impl FnOnce(&mut Paper, &T),
    ) {
        match (&kept.is, &kept.wrong) {
            (Some(is), wrong) => {
                if let Some(no) = wrong.as_ref().filter(|_| self.said.is_none()) {
                    page.status(format!("{id}.old"), &no.said, Tone::Warning);
                }
                shows(page, is);
            }
            (None, Some(no)) if !kept.busy => {
                page.status(format!("{id}.wrong"), &no.said, Tone::Bad);
                page.row(format!("{id}.go_on"), |page| {
                    page.button(format!("{id}.again"), "Try again", Look::Plain, true);
                    // Home's own page needs nothing of what is missing here. The
                    // list of blockchains is not what its button is about.
                    let step = self.section.careful_step().filter(|_| id != "chains");
                    if let Some((open, name)) = step {
                        page.button(open, name, Look::Plain, true);
                    }
                });
            }
            (None, _) => page.status(format!("{id}.wait"), "One moment…", Tone::Neutral),
        }
    }

    fn of_home(&self, page: &mut Paper, shows: impl FnOnce(&mut Paper, &Home)) {
        self.kept(page, "home", &self.home, shows);
    }

    // -- the person --

    fn accounts(&self, page: &mut Paper) {
        self.of_home(page, |page, home| {
            page.group("me", "Your account", Arrangement::Card, |page| {
                let name = match home.you.name.trim() {
                    "" => "Your account",
                    name => name,
                };
                page.row("me.row", |page| {
                    page.heading("me.name", 2, name);
                    let role = if home.admin() { "Admin" } else { "Guest" };
                    page.badge("me.role", role, Tone::Neutral);
                });
                let keys = match home.you.passkeys {
                    Some(1) => "You sign in with 1 passkey.".into(),
                    Some(many) => format!("You sign in with {many} passkeys."),
                    None => "Home could not read your passkeys now.".to_string(),
                };
                page.text("me.keys", &keys);
                if home.you.passkeys == Some(1) {
                    page.text(
                        "me.one",
                        "Add a second one, for example on another device, so that a lost device \
                         does not keep you out.",
                    );
                }
            });
            let about = match home.admin() {
                true => {
                    "Home itself adds and removes passkeys, wallets for sign-in and accounts, and \
                     asks for your passkey."
                }
                false => "Home itself shows and removes your passkeys, and asks for your passkey.",
            };
            page.text("keys.about", about);
            let name = match home.admin() {
                true => "Passkeys, wallets and accounts",
                false => "Your passkeys",
            };
            page.button("open.passkeys", name, Look::Primary, true);
            if home.admin() && home.you.passkeys.is_some() {
                page.section("people.here", "Who can sign in", |page| {
                    let many = home.you.accounts.unwrap_or(0);
                    let many = match many {
                        1 => "1 account can sign in to this Home.".into(),
                        many => format!("{} accounts can sign in to this Home.", count(many)),
                    };
                    page.text("me.accounts", &many);
                    let nobody = "No accounts yet.";
                    self.local(page, "accounts", "Accounts", nobody, |_| {});
                });
            }
        });
    }

    // -- how Home looks --

    fn looks(&self, page: &mut Paper) {
        self.of_home(page, |page, home| {
            let now = &home.appearance;
            let enabled = self.can_set();
            page.section("colours", "Colours", |page| {
                let themes = [("auto", "Auto"), ("light", "Light"), ("dark", "Dark")];
                let themes = themes.map(|(key, name)| option(key, name, ""));
                let segments = ChoiceLook::Segments;
                let chosen = Some(now.theme.as_str());
                page.choice("theme", "Theme", segments, themes.into(), chosen, enabled);
                page.caption("theme.about", "Light or dark for Home and its apps.");
                let colours = [
                    "blue", "purple", "pink", "red", "orange", "yellow", "green", "graphite",
                    "custom",
                ];
                let colours = colours.map(|key| {
                    let name = if key == "custom" { "Your own" } else { key };
                    option(key, &plain_name(name).replace("Own", "own"), "")
                });
                let chosen = Some(now.accent.as_str());
                let menu = ChoiceLook::Menu;
                page.choice(
                    "accent",
                    "Accent colour",
                    menu,
                    colours.into(),
                    chosen,
                    enabled,
                );
                if now.accent == "custom" {
                    let field = Field {
                        label: "Your own colour".into(),
                        kind: FieldKind::Line,
                        // What they wrote stays there until it is a colour.
                        value: match self.colour_problem.is_empty() {
                            true => now.accent_custom.clone(),
                            false => self.colour_typed.clone(),
                        },
                        hint: "Such as #4f7fff. Or move the three sliders below.".into(),
                        max_bytes: 16,
                        enabled,
                        required: false,
                        problem: self.colour_problem.clone(),
                        tells: Tells::OnSend,
                    };
                    page.put("accent.custom", Body::Field(field));
                    let names = [
                        ("tint.turn", "Colour, once around the wheel", 359),
                        ("tint.strong", "How strong, in percent", 100),
                        ("tint.bright", "How bright, in percent", 100),
                    ];
                    for ((id, name, most), value) in names.into_iter().zip(self.tint()) {
                        let slider = Slider {
                            label: name.into(),
                            value,
                            least: 0,
                            most,
                            step: 1,
                            enabled: self.can_pull_colour(),
                        };
                        page.put(id, Body::Slider(slider));
                    }
                }
            });
            page.section("language", "Language", |page| {
                page.text("language.note", "Home speaks English and German.");
                page.button("open.language", "Choose the language", Look::Plain, true);
            });
            page.section("desk", "Desktop", |page| {
                let name = "Hide the Dock until the pointer comes near";
                page.toggle("dock", name, now.dock_auto_hide, enabled);
                page.toggle("sounds", "Play interface sounds", now.sounds, enabled);
                page.caption(
                    "sounds.about",
                    "Three quiet sounds: for a notification, an emptied Trash and a refusal.",
                );
            });
            page.section("back", "Background", |page| self.background(page, home));
        });
    }

    fn background(&self, page: &mut Paper, home: &Home) {
        let now = &home.background;
        if let Some(picture) = now.name.clone().filter(|_| now.picture) {
            let image = Image {
                source: Picture::Home(picture),
                alt: "Your background picture".into(),
                size: Size::Medium,
            };
            page.put("back.picture", Body::Image(image));
        }
        let which = match now.picture {
            true => "Your own picture is behind the desktop.",
            false => "The picture of ElastOS is behind the desktop.",
        };
        page.text("back.which", which);
        if self.picture_busy {
            page.status("back.busy", "Bringing the picture to Home…", Tone::Neutral);
        }
        page.row("back.row", |page| {
            let pick = FileButton {
                label: "Choose a picture".into(),
                icon: Some("picture".into()),
                pick: Pick::OneFile,
                accepts: PICTURE_TYPES.iter().map(|kind| kind.to_string()).collect(),
                may_change: false,
                enabled: self.can_set(),
            };
            page.put("picture", Body::FileButton(pick));
            let can = now.picture && self.can_set();
            page.button(
                "picture.reset",
                "Use the picture of ElastOS",
                Look::Plain,
                can,
            );
        });
        page.caption("back.about", "A PNG, JPEG, WebP or GIF picture under 5 MB.");
        page.toggle(
            "contrast",
            "Darken the picture for contrast",
            now.contrast,
            self.can_set(),
        );
        if now.contrast {
            let slider = Slider {
                label: "How dark, in percent".into(),
                value: i64::from(now.strength.min(80)),
                least: 0,
                most: 80,
                step: 5,
                enabled: self.can_pull_dark(),
            };
            page.put("strength", Body::Slider(slider));
            page.caption("strength.about", "Home keeps it as soon as you let go.");
        }
    }

    fn home_views(&self, page: &mut Paper) {
        page.text("views.about", "How Home looks when you sign in.");
        let active = self.known_views().map(|views| views.active.as_str());
        // The badge is part of the spoken name. Unlike the button label it
        // can change while a press is on its way without changing its meaning.
        let desktop = ("home-desk", "Desktop", "Apps, windows and the Dock");
        let terminal = (
            "home-cli",
            "Terminal",
            "Commands and lists, without windows",
        );
        for (id, name, about) in [desktop, terminal] {
            let current = id == "home-desk" && matches!(active, Some("home-desk" | "home-gui"));
            let badge = current.then(|| Badge {
                label: "Current".into(),
                tone: Tone::Accent,
            });
            page.badged_button(format!("view.{id}"), name, Look::Plain, true, badge);
            page.caption(format!("view.{id}.about"), about);
            if self.view_closed(id) {
                page.status(format!("view.{id}.closed"), "Unavailable", Tone::Warning);
            }
        }
        // Terminal replaces this window. It is never current inside it.
        if self.view_changes > 0 || active == Some("home-cli") {
            page.status("views.busy", "Switching…", Tone::Neutral);
        } else if !self.view_known && self.views.busy {
            page.status("views.wait", "One moment…", Tone::Neutral);
        } else if let Some(no) = &self.views.wrong {
            if self.views.is.is_none() {
                page.status("views.wrong", &no.said, Tone::Bad);
            } else if self.said.is_none() {
                page.status("views.old", &no.said, Tone::Warning);
            }
            page.button("views.again", "Try again", Look::Plain, true);
        }
    }

    // -- sharing --

    fn sharing(&self, page: &mut Paper) {
        self.kept(page, "sharing", &self.sharing, |page, sharing| {
            if self.person().is_some() {
                return self.contact(page);
            }
            page.section("mine", "What you share", |page| self.mine(page, sharing));
            page.section("others", "What your contacts share", |page| {
                page.text(
                    "people.about",
                    "Choose a contact to see what you can ask them for.",
                );
                let list = List {
                    version: self.contacts.version,
                    total: self.contacts.total,
                    opens: true,
                    empty: "You have no contacts yet. Add somebody in People first.",
                    ..List::default()
                };
                page.list("people", "Contacts", list);
                if !sharing.set_up_here.is_empty() {
                    let names = sharing.set_up_here.join(", ");
                    let text = format!("Set up for this computer by its administrator: {names}");
                    page.caption("people.set-up", &text);
                }
            });
            page.button("again", "Look again", Look::Quiet, !self.sharing.busy);
        });
    }

    fn mine(&self, page: &mut Paper, sharing: &data::Sharing) {
        page.text(
            "mine.about",
            "Only your contacts can ask for these, and you answer each request in Inbox.",
        );
        if sharing.mine.is_empty() {
            let nothing = "There is nothing on this computer that you could share yet.";
            page.text("mine.none", nothing);
        }
        for (at, mine) in sharing.mine.iter().enumerate() {
            let name = mine_name(mine);
            let id = format!("mine.{at}");
            page.group(format!("{id}.card"), &name, Arrangement::Card, |page| {
                page.toggle(&id, &name, mine.shared, !self.sharing.busy);
                let meaning = match &mine.terms {
                    Some(terms) => terms.text.as_str(),
                    None => thing(&mine.kind).1,
                };
                page.caption(format!("{id}.about"), meaning);
            });
        }
    }

    fn contact(&self, page: &mut Paper) {
        let Some(person) = self.person() else { return };
        let who = name_of(person);
        page.button("people.back", "All contacts", Look::Quiet, true);
        page.heading("who", 2, &who);
        let busy = self.sharing.busy;
        if busy {
            page.status("who.busy", "One moment…", Tone::Neutral);
        }
        for (at, theirs) in person.offers.iter().enumerate() {
            let (name, _, app) = thing(&theirs.kind);
            let id = format!("theirs.{at}");
            let model = theirs.kind == "remote_model";
            let state = match theirs.state.as_str() {
                "available" => format!("You can ask {who} for this. They say yes or no."),
                "requested" => format!("You asked. {who} has not answered yet."),
                "approved" | "active" => format!("{who} said yes. Use it in {app}."),
                "expired" => "The permission has ended. You can ask again.".to_string(),
                "denied" => format!("{who} said no."),
                _ => "Not available now.".to_string(),
            };
            page.group(format!("{id}.card"), name, Arrangement::Card, |page| {
                page.heading(format!("{id}.name"), 3, name);
                page.text(format!("{id}.state"), &state);
                let again = matches!(theirs.state.as_str(), "available" | "expired");
                page.row(format!("{id}.row"), |page| {
                    if model {
                        let look = "See the AI models";
                        page.button(format!("theirs.models.{at}"), look, Look::Plain, !busy);
                    } else if again {
                        let ask = format!("Ask for the {name}");
                        page.button(format!("theirs.ask.{at}"), &ask, Look::Plain, !busy);
                    }
                    if theirs.state != "available" && (model || !again) {
                        let remove = format!("Remove the {name}");
                        page.button(format!("theirs.remove.{at}"), &remove, Look::Danger, !busy);
                    }
                });
                if model && !theirs.models.is_empty() {
                    let text = format!("Choose the one you want to use. {who} says yes or no.");
                    page.caption(format!("{id}.choose"), &text);
                    for (at, model) in theirs.models.iter().take(100).enumerate() {
                        let title = line(&model.title, LONGEST_NAME);
                        let ask = format!("Ask for: {title}");
                        page.button(format!("model.{at}"), &ask, Look::Plain, !busy);
                    }
                }
            });
        }
        page.button("again", "Look again", Look::Quiet, !busy);
    }

    // -- security --

    fn security(&self, page: &mut Paper) {
        self.of_home(page, |page, home| {
            page.section("kit", "Recovery Kit", |page| {
                let kit = kit_words(home);
                if !kit.badge.is_empty() {
                    page.badge("kit.state", kit.badge, kit.tone);
                }
                page.text("kit.note", kit.note);
                page.button("open.recovery", "Open Recovery Kit", Look::Plain, true);
            });
            page.section("lock", "Home passphrase", |page| {
                let (text, name) = match home.passphrase.as_str() {
                    "set" => (
                        "Set. After a restart Home waits until you unlock it.",
                        "Lock Home or change the passphrase",
                    ),
                    "not_set" => (
                        "Not set. A passphrase protects your private files and Wallet on the \
                         computer that runs Home.",
                        "Set a passphrase",
                    ),
                    "wanted" => (
                        "Home needs a passphrase to protect your private files and Wallet.",
                        "Set a passphrase",
                    ),
                    _ => (
                        "Home could not say how its keys are kept.",
                        "Open Home keys",
                    ),
                };
                page.text("lock.note", text);
                page.button("open.lock", name, Look::Plain, home.admin());
                if !home.admin() {
                    page.caption("lock.who", "Only an admin of this Home can change this.");
                }
                if !home.not_covered.is_empty() {
                    page.text("lock.gap", &home.not_covered);
                }
            });
            if home.passphrase == "set" && home.admin() {
                page.section("opening", "Open by itself after a restart", |page| {
                    let (text, name) = match home.opens_by_itself {
                        true => (
                            "On. After a restart Home opens without your passphrase.",
                            "Turn off opening by itself",
                        ),
                        false => (
                            "Off. After a restart Home waits for your passphrase. A server that \
                             runs without anybody beside it can open by itself.",
                            "Let Home open by itself",
                        ),
                    };
                    page.text("opening.note", text);
                    page.button("open.opening", name, Look::Plain, true);
                });
            }
            page.section("rights", "What apps may do", |page| {
                page.text(
                    "rights.note",
                    "Home lists what you allowed each app and website, and takes it back.",
                );
                page.button("open.permissions", "Permissions", Look::Plain, true);
            });
            page.section("access", "Access", |page| {
                let name = "New people can make a guest account";
                page.toggle(
                    "guests",
                    name,
                    home.guests.on,
                    home.guests.can_change && self.can_set(),
                );
                let about = match home.guests.can_change {
                    true => "They do it from the sign-in page of this Home.",
                    false => "Only an admin of this Home can change this.",
                };
                page.caption("guests.about", about);
            });
            self.community(page, home);
        });
    }

    fn community(&self, page: &mut Paper, home: &Home) {
        // Only a Home that surely has no Community leaves this out.
        if home.community.as_ref().is_some_and(|now| !now.configured) {
            return;
        }
        page.section("group", "Community", |page| {
            match &home.community {
                Some(now) => {
                    let detail = match now.detail.trim() {
                        "" if now.joined => "This Home is in Community.",
                        "" => "This Home is not in Community.",
                        detail => detail,
                    };
                    page.text("group.now", detail);
                    let name = match now.joined {
                        true => "Leave Community",
                        false => "Rejoin Community",
                    };
                    page.button(
                        "community",
                        name,
                        Look::Plain,
                        home.admin() && self.can_set(),
                    );
                }
                None => {
                    let text = "Home could not read whether it is in Community. Look again.";
                    page.status("group.unread", text, Tone::Warning);
                    page.button("again", "Look again", Look::Plain, true);
                }
            }
            // Without an answer the person is told, and nothing looks like hidden.
            if home.presence.is_none() && home.community.is_some() {
                let text = "Home could not read how you are shown in Community. Look again.";
                page.status("presence.unread", text, Tone::Warning);
                page.button("presence.again", "Look again", Look::Plain, true);
            }
            let Some(shown) = home.presence.as_ref().filter(|now| now.configured) else {
                return;
            };
            let options = vec![
                option("always", "Always while Home is online", ""),
                option("while_open", "Only while Community is open", ""),
                option("hidden", "Hidden", ""),
            ];
            let (radio, chosen) = (ChoiceLook::Radio, Some(shown.mode.as_str()));
            let name = "Show me in Community";
            page.choice(
                "presence",
                name,
                radio,
                options,
                chosen,
                shown.joined && self.can_set(),
            );
            page.caption(
                "presence.about",
                "Members on this Community see your name, Profile and when your Home is online. \
                 Public in People is separate. Also when you are hidden, the Community server \
                 gets your name and your Home's address while you are signed in. Leave Community \
                 stops sending your name.",
            );
        });
    }

    // -- models --

    fn model_lists(&self, page: &mut Paper) {
        self.kept(page, "models", &self.models, |page, models| {
            page.section("here.part", "On this Home", |page| {
                page.text(
                    "here.about",
                    "These models run on the computer that runs Home. Prompts stay there.",
                );
                match models.here.as_deref() {
                    Some([]) => page.text(
                        "here.none",
                        "No verified model is available. This version of Home offers none for \
                         this computer.",
                    ),
                    Some(all) => cards(page, "here", all, here_card),
                    None => {
                        let text = "Home could not read the list of models. Look again.";
                        page.status("here.unread", text, Tone::Warning);
                    }
                }
            });
            if let Some(hosted) = &models.hosted {
                page.section("hosted.part", "Hosted", |page| {
                    if models.unfinished.unwrap_or(0) > 0 {
                        let text = "A key is not set up completely. Go on in Manage models.";
                        page.status("hosted.unfinished", text, Tone::Warning);
                    }
                    match hosted.as_slice() {
                        [] => page.text("hosted.none", "There is no hosted model."),
                        all => cards(page, "hosted", all, hosted_card),
                    }
                });
            }
            let shared = models
                .shared
                .as_ref()
                .is_some_and(|shared| !shared.is_empty());
            if shared || models.shared_unread {
                page.section("shared.part", "Shared", |page| match models.shared_unread {
                    true => page.status(
                        "shared.unread",
                        "Home cannot read which models are shared.",
                        Tone::Warning,
                    ),
                    false => {
                        let all = models.shared.as_deref().unwrap_or_default();
                        cards(page, "shared", all, shared_card);
                    }
                });
            }
            if let Some(web) = &models.web {
                page.section("web", "Web access", |page| {
                    let text = match (web.on, web.every_host) {
                        (false, _) => "Off. Apps and hosted models reach no address.".to_string(),
                        (true, true) => {
                            "On. Apps and hosted models reach every approved address.".into()
                        }
                        (true, false) if web.hosts.is_empty() => {
                            "On, and no address is allowed.".into()
                        }
                        (true, false) => format!("On, for {}.", joined(&web.hosts)),
                    };
                    page.text("web.now", &text);
                });
            }
            page.text(
                "models.how",
                "Home itself gets and removes models, keeps the keys of hosted ones and asks for \
                 your passkey. To change web access, choose Manage models, then Web access.",
            );
            page.row("models.row", |page| {
                page.button("open.models", "Manage models", Look::Primary, true);
                page.button("again", "Look again", Look::Quiet, !self.models.busy);
            });
        });
    }

    // -- agents --

    fn agent_list(&self, page: &mut Paper) {
        self.kept(page, "agents", &self.agents, |page, agents| {
            match agents.state.as_str() {
                "missing" => {
                    page.text("agents.none", "This Home has no agents.");
                    return;
                }
                "passkey" => {
                    let text = "You signed in with a wallet. Sign in with your passkey to see \
                                your agents.";
                    page.text("agents.passkey", text);
                    return;
                }
                "off" => {
                    page.text("agents.off", "Agents are off for this Home.");
                    page.text(
                        "agents.allow",
                        "When you allow them, agents can run on this Home and ask you to approve \
                         what they plan. Home asks for your passkey.",
                    );
                    page.button(
                        "open.agents",
                        "Allow agents on this Home",
                        Look::Primary,
                        true,
                    );
                    return;
                }
                "on" => {}
                _ => {
                    let text = "Home could not read the agents. Look again.";
                    page.status("agents.unread", text, Tone::Warning);
                    page.button("again", "Look again", Look::Plain, true);
                    return;
                }
            }
            if let Some((id, doing)) = &self.agent_busy {
                if id.is_empty() {
                    page.status("agents.busy", doing, Tone::Neutral);
                }
            }
            if let Some(again) = &self.agent_again {
                // Another name can stand in the form by now.
                let label = match &again.then {
                    Then::AgentMade(name, _) => format!("Try to create {name} again"),
                    _ => "Try again".into(),
                };
                page.button("agents.retry", &label, Look::Plain, true);
            }
            // An agent that is no longer in the list keeps what nobody knows of it.
            let gone = |id: &&String| !agents.agents.iter().any(|agent| agent.id == **id);
            let unknown = self.stopped.iter().filter(|(id, _)| gone(id));
            let unknown = unknown.flat_map(|(_, end)| &end.unknown);
            for (at, step) in unknown.take(20).enumerate() {
                let text = format!("Unknown step: {step}");
                page.status(format!("agents.unknown.{at}"), &text, Tone::Warning);
            }
            if agents.agents.is_empty() {
                page.text(
                    "agents.empty",
                    "You have no agents on this Home. Agents created on another Home stay there.",
                );
            }
            cards(page, "agents", &agents.agents, |page, id, agent| {
                self.agent_card(page, id, agent)
            });
            page.caption(
                "agents.start",
                "Start leads to Home's own page, where you write the task. Home asks for your \
                 passkey there.",
            );
            page.button("open.agents", "Manage agents", Look::Plain, true);
            match agents.apps.as_deref() {
                Some([]) => page.text("agents.no-app", "No agent app is installed yet."),
                apps => self.new_agent(page, apps),
            }
        });
    }

    fn agent_card(&self, page: &mut Paper, id: &str, agent: &Agent) {
        let name = match agent.name.trim() {
            "" => "Agent without a name".into(),
            name => line(name, LONGEST_NAME),
        };
        let end = self.stopped.get(&agent.id);
        let stopping = agent.stopping || end.is_some_and(|end| end.stopping);
        let doing = self.agent_busy.as_ref();
        let doing = doing.filter(|(key, _)| *key == agent.id);
        page.group(format!("{id}.card"), &name, Arrangement::Card, |page| {
            page.row(format!("{id}.head"), |page| {
                page.heading(format!("{id}.name"), 3, &name);
                let (state, tone) = match (doing, agent.on) {
                    (Some((_, doing)), _) => (*doing, Tone::Neutral),
                    _ if stopping => ("Stopping…", Tone::Warning),
                    _ if agent.running => ("Running", Tone::Good),
                    (_, Some(true)) => ("On", Tone::Accent),
                    (_, Some(false)) => ("Off until you turn it on", Tone::Neutral),
                    (_, None) => ("Home did not say whether it is on", Tone::Warning),
                };
                page.badge(format!("{id}.state"), state, tone);
            });
            // Two agents may have one name.
            page.caption(format!("{id}.id"), &agent.id);
            if !agent.plan.trim().is_empty() {
                page.text(format!("{id}.plan"), &agent.plan);
            }
            let unknown = end.into_iter().flat_map(|end| &end.unknown);
            for (at, step) in unknown.take(5).enumerate() {
                let text = format!("Unknown step: {step}");
                page.status(format!("{id}.unknown.{at}"), &text, Tone::Warning);
            }
            let free = self.agent_busy.is_none();
            page.row(format!("{id}.row"), |page| {
                let mut button = |what: &str, name: &str, look, can: bool| {
                    page.button(act("agents", what, &agent.id), name, look, can);
                };
                if agent.on == Some(true) {
                    let can = free && !stopping && !agent.running;
                    button("start", "Start", Look::Primary, can);
                }
                // Stop stays while the agent is off, so one that still runs can
                // be ended.
                button("stop", "Stop", Look::Plain, free);
                match agent.on {
                    Some(true) => button("off", "Turn off", Look::Plain, free),
                    Some(false) => button("on", "Turn on", Look::Plain, free),
                    None => {}
                }
                button("open", "Task and documents", Look::Quiet, true);
            });
        });
    }

    fn new_agent(&self, page: &mut Paper, known: Option<&[String]>) {
        page.section("new", "New agent", |page| {
            let form = Form {
                label: "New agent".into(),
                send_label: "Create agent".into(),
                enabled: self.agent_busy.is_none(),
            };
            page.with("new-agent", Body::Form(form), |page| {
                let field = Field {
                    label: "Name".into(),
                    kind: FieldKind::Line,
                    value: self.new_agent.name.clone(),
                    hint: String::new(),
                    max_bytes: 64,
                    enabled: true,
                    required: true,
                    problem: String::new(),
                    tells: Tells::OnSend,
                };
                page.put("agent.name", Body::Field(field));
                // Home did not say which apps there are, so the person names one.
                let Some(apps) = known else {
                    let field = Field {
                        label: "App for this agent".into(),
                        kind: FieldKind::Line,
                        value: self.new_agent.app.clone(),
                        hint: "Such as agent-host.".into(),
                        max_bytes: 128,
                        enabled: true,
                        required: true,
                        problem: String::new(),
                        tells: Tells::OnSend,
                    };
                    page.put("agent.app", Body::Field(field));
                    return;
                };
                let options: Vec<_> = (apps.iter().take(MAX_OPTIONS))
                    .map(|app| option(app, &plain_name(app), ""))
                    .collect();
                let first = apps.first().map(String::as_str);
                let chosen = Some(self.new_agent.app.as_str()).filter(|app| !app.is_empty());
                let chosen = chosen.or(first);
                page.choice(
                    "agent.app",
                    "Agent app",
                    ChoiceLook::Menu,
                    options,
                    chosen,
                    true,
                );
            });
        });
    }

    // -- technical details --

    fn details(&self, page: &mut Paper) {
        if self.parts.open.is_some() {
            page.button("parts.back", "All parts", Look::Quiet, true);
            self.kept(page, "part", &self.parts.detail, |page, part| {
                self.part(page, part)
            });
            return;
        }
        page.text(
            "parts.about",
            "The apps and services of this Home: who made them, what they may do and how they \
             were checked.",
        );
        let field = Field {
            label: "Search".into(),
            kind: FieldKind::Search,
            value: self.parts.find.clone(),
            hint: String::new(),
            max_bytes: 200,
            enabled: true,
            required: false,
            problem: String::new(),
            tells: Tells::WhileTyping,
        };
        page.put("parts.find", Body::Field(field));
        if !self.parts.pages.is_empty() {
            let many = match self.parts.total {
                1 => "1 app or service".to_string(),
                many => format!("{} apps and services", count(many.into())),
            };
            page.caption("parts.count", &many);
        }
        let here = !self.parts.pages.is_empty();
        let list = List {
            version: self.parts.version,
            total: self.parts.total,
            opens: true,
            empty: match (here, &self.said) {
                (true, _) => "There is nothing with this name.",
                (false, Some(said)) if !said.good => "Home gave no list. Look again.",
                (false, _) => "One moment…",
            },
            ..List::default()
        };
        page.list("parts", "Apps and services", list);
        page.button("again", "Look again", Look::Quiet, true);
    }

    fn part(&self, page: &mut Paper, part: &PartDetail) {
        page.heading("part.name", 2, &plain_name(&part.name));
        page.badge(
            "part.kind",
            if part.service { "Service" } else { "Component" },
            Tone::Neutral,
        );
        page.section("part.is", "Identity", |page| {
            let state = state_words(&part.state);
            let facts = [
                ("Identifier", part.id.as_str()),
                ("Author", &part.maker),
                ("State", &state),
                ("Type", &part.kind),
                ("Role", &part.role),
                ("Version", &part.version),
            ];
            let facts = facts.iter().filter(|(_, value)| !value.is_empty());
            for (at, (name, value)) in facts.enumerate() {
                page.fact(format!("part.is.{at}"), name, value);
            }
        });
        let allows = !part.allows.is_empty() || !part.needs.is_empty() || !part.keeps.is_empty();
        if allows {
            page.section("part.may", "Permissions", |page| {
                if !part.needs.is_empty() {
                    page.fact("part.needs", "Required", &joined(&part.needs));
                }
                allowed(page, "part.allows", &part.allows);
                if !part.keeps.is_empty() {
                    page.fact("part.keeps", "Storage", &joined(&part.keeps));
                }
            });
        }
        let known = [&part.checked_by, &part.content, &part.signature];
        if part.checked.is_some() || known.iter().any(|value| !value.is_empty()) {
            page.section("part.trust", "Verification", |page| {
                match part.checked {
                    Some(true) => page.badge("part.checked", "Verified", Tone::Good),
                    _ => page.badge("part.checked", "Unverified", Tone::Warning),
                }
                let facts = [
                    ("Content ID", &part.content),
                    ("Signature", &part.signature),
                    ("Verified by", &part.checked_by),
                ];
                let facts = facts.iter().filter(|(_, value)| !value.is_empty());
                for (at, (name, value)) in facts.enumerate() {
                    page.fact(format!("part.trust.{at}"), name, value);
                }
            });
        }
        if !part.operations.is_empty() {
            page.section("part.ask", "Approval", |page| self.approval(page, part));
        }
    }

    fn approval(&self, page: &mut Paper, part: &PartDetail) {
        let options: Vec<_> = (part.operations.iter().take(MAX_OPTIONS))
            .map(|operation| option(operation, &plain_name(operation), ""))
            .collect();
        let chosen = self.parts.operation.as_deref();
        let menu = ChoiceLook::Menu;
        page.choice(
            "operation",
            "Operation",
            menu,
            options,
            chosen,
            !self.parts.plan.busy,
        );
        if self.parts.asked {
            page.status("part.asked", "Sent to Inbox for approval.", Tone::Good);
            return;
        }
        if chosen.is_none() {
            page.caption(
                "part.choose",
                "Choose an operation to see what it would need.",
            );
            return;
        }
        self.kept(page, "plan", &self.parts.plan, |page, plan| {
            allowed(page, "plan.allows", &plan.allows);
            if !plan.log.is_empty() {
                page.fact("plan.log", "Written to the log", &joined(&plan.log));
            }
            page.button(
                "approval",
                "Request approval",
                Look::Primary,
                !self.parts.plan.busy,
            );
        });
    }

    // -- questions --

    fn question(&self, page: &mut Paper) {
        match &self.question {
            Some(Question::Share(id)) => {
                let Some(mine) = self.mine_named(id) else {
                    return;
                };
                let title = format!("Share {}?", mine_name(mine));
                let terms = mine.terms.as_ref().map_or("", |terms| &terms.text);
                page.dialog("question", &title, "Accept and share", false, |page| {
                    page.text("question.text", terms);
                    page.text("question.ask", "Do you accept these terms and share it?");
                });
            }
            Some(Question::StopMine(id)) => {
                let Some(mine) = self.mine_named(id) else {
                    return;
                };
                let title = format!("Stop sharing {}?", mine_name(mine));
                page.dialog("question", &title, "Stop sharing", true, |page| {
                    page.text(
                        "question.text",
                        "Your contacts can no longer start to use it.",
                    );
                });
            }
            Some(Question::Remove(offer)) => {
                let Some(person) = self.person() else { return };
                let theirs = person
                    .offers
                    .iter()
                    .find(|theirs| theirs.offer_id == *offer);
                let Some(theirs) = theirs else { return };
                let title = format!(
                    "Remove the {} of {}?",
                    thing(&theirs.kind).0,
                    name_of(person)
                );
                page.dialog("question", &title, "Remove", true, |page| {
                    page.text("question.text", "You can ask again later.");
                });
            }
            Some(Question::StopModel(id)) => {
                let shared = self
                    .models
                    .is
                    .as_ref()
                    .and_then(|models| models.shared.as_ref());
                let found = shared.and_then(|all| all.iter().find(|model| model.id == *id));
                let Some(model) = found else { return };
                let title = format!("Stop sharing {}?", line(&model.name, LONGEST_NAME));
                page.dialog("question", &title, "Stop sharing", true, |page| {
                    page.text(
                        "question.text",
                        "People who use this model will lose access.",
                    );
                });
            }
            None => {}
        }
    }

    // -- rows --

    /// All rows of a list that the app has as a whole.
    pub fn local_rows(&self, list: &str) -> Option<Vec<Row>> {
        Some(match list {
            "sections" => {
                let found = self.found().into_iter();
                found.map(|section| self.section_row(section)).collect()
            }
            "accounts" => {
                let people = self.home.is.iter().flat_map(|home| &home.you.people);
                people.enumerate().map(account_row).collect()
            }
            _ => return None,
        })
    }

    fn section_row(&self, section: Section) -> Row {
        let mut row = row(section.key(), section.name(), "", "");
        row.icon = Some(section.icon().into());
        let home = self.home.is.as_ref();
        let update = home.is_some_and(|home| home.update.available || home.update.running);
        let kit = home.map(kit_words).filter(|kit| !kit.badge.is_empty());
        let badge = match section {
            Section::Updates if update => Some(("New", Tone::Accent)),
            Section::Backup => kit.map(|kit| ("To do", kit.tone)),
            _ => None,
        };
        row.badges = badge
            .map(|(name, tone)| Badge {
                label: name.into(),
                tone,
            })
            .into_iter()
            .collect();
        row
    }
}

/// The rows of a list from `first` on. Of a list that comes in pages, those of
/// the page of `first`.
pub fn rows(app: &System, list: &str, first: u32, many: u32) -> Vec<Row> {
    let (page, at) = (first / PAGE, first % PAGE);
    let slice = |rows: Vec<Row>, from: u32| -> Vec<Row> {
        let rest = rows.into_iter().skip(from as usize);
        rest.take(many as usize).collect()
    };
    match list {
        "people" => {
            let people = app.contacts.pages.get(&page).into_iter().flatten();
            slice(people.map(person_row).collect(), at)
        }
        "parts" => {
            let parts = app.parts.pages.get(&page).into_iter().flatten();
            slice(parts.map(part_row).collect(), at)
        }
        _ => slice(app.local_rows(list).unwrap_or_default(), first),
    }
}

fn person_row(person: &Person) -> Row {
    // One of their offers finds this contact again, also when the list moved.
    let key = person.offers.first().map_or("", |theirs| &theirs.offer_id);
    let asked = person
        .offers
        .iter()
        .filter(|theirs| theirs.state != "available");
    let second = match asked.count() {
        0 => String::new(),
        1 => "You asked for 1 thing".into(),
        many => format!("You asked for {many} things"),
    };
    let mut row = row(key, &name_of(person), &second, "");
    row.icon = Some("person".into());
    row
}

fn part_row(part: &Part) -> Row {
    let kind = if part.service { "Service" } else { "Component" };
    row(
        &part.id,
        &plain_name(&part.name),
        kind,
        &state_words(&part.state),
    )
}

/// Somebody who can sign in here. Which passkeys they have stands on Home's own
/// page.
fn account_row((at, account): (usize, &Account)) -> Row {
    let name = match (account.name.trim(), account.me) {
        ("", true) => "Current account".into(),
        ("", false) => "Account".into(),
        (name, _) => line(name, LONGEST_NAME),
    };
    let role = if account.admin { "Admin" } else { "Guest" };
    let keys = match account.passkeys {
        1 => "1 passkey".into(),
        many => format!("{many} passkeys"),
    };
    let mut row = row(&format!("a{at}"), &name, &format!("{role} · {keys}"), "");
    row.icon = Some("person".into());
    if account.me {
        row.badges = vec![Badge {
            label: "You".into(),
            tone: Tone::Accent,
        }];
    }
    if account.used > 0 {
        let mut last = quiet("Last used ");
        last[0].text.push(' ');
        let mut day = Span::plain(String::new());
        day.style = Style::QUIET;
        day.when = Some(Moment {
            at_ms: account.used.saturating_mul(1_000),
            look: MomentLook::Day,
        });
        last.push(day);
        row.cells[2] = last;
    }
    row
}

fn allowed(page: &mut Paper, id: &str, allows: &[Allows]) {
    for (at, one) in allows.iter().take(100).enumerate() {
        let what = match one.actions.is_empty() {
            true => one.name.clone(),
            false => format!("{} — {}", one.name, joined(&one.actions)),
        };
        page.fact(format!("{id}.{at}"), "Allows", &what);
    }
    if allows.len() > 100 {
        let more = format!("And {} more.", allows.len() - 100);
        page.caption(format!("{id}.more"), &more);
    }
}
