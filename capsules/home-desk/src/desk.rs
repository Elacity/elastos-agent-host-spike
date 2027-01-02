//! The desktop: what it knows, and what each turn changes.
use crate::find::Search;
use crate::first::First;
use crate::moving::Held;
use crate::news::{Around, News, Notice};
use crate::places::{app, desktop_things, is_bin, thing_entry, Places, ASSISTANT};
use crate::rules::Area;
use crate::scene::theirs;
use crate::windows::{Windows, ROOM, WALLET_LINKS};
use elastos_home_desk::{
    AppMenu, Asked, Closing, ContentNow, Did, Facts, Keep, Key, Layout, LookChange, Note, Placed,
    Px, RailAsk, Screen, Session, SettingsPage, Size, Sound, Spot, Start, Swipe, ThingFact,
    ThingUse, Told, Turn, Want, Windows as Wants, Wish, With,
};
use std::collections::BTreeMap;

const CHAT: &str = "chat-room";
const MOST_RECENT: usize = 10;

pub const SEARCH: &str = "search.text";
pub const APPS: &str = "apps.text";
/// An app that runs only while Home lists it.
const GATED: &str = "custody";

/// What is open over the desktop. One thing at a time.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Open {
    #[default]
    Nothing,
    HomeMenu,
    /// A menu of the app in front, by its place.
    AppMenu(usize),
    Apps,
    Search,
    Switcher {
        order: Vec<String>,
        at: usize,
    },
    Overview,
    History,
    Status,
    About,
    Shortcuts,
    Peek,
}

/// Where a menu was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum From {
    Desktop,
    Dock,
    Apps,
    PhoneHome,
}

#[derive(Clone, Debug, PartialEq)]
pub enum About {
    Desktop,
    Selection,
    App(String, From),
    /// A file by its id.
    Thing(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Context {
    pub about: About,
    pub x: Px,
    pub y: Px,
    /// The element that gets the keyboard back.
    pub from: Option<String>,
}

/// An app beside the windows. Its content lives on while it is put away.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Side {
    pub mounted: bool,
    pub shown: bool,
    pub start: Start,
    pub note: Option<Note>,
    /// Its app was there. When it is gone now, it has ended.
    pub ran: bool,
}

#[derive(Default)]
pub struct Desk {
    pub(crate) turn: u64,
    pub(crate) screen: Screen,
    pub(crate) facts: Option<Facts>,
    pub(crate) places: Places,
    pub(crate) windows: Windows,
    pub(crate) recent: Vec<String>,
    /// What Home kept has arrived. Nothing is written down before that.
    pub(crate) begun: bool,
    pub(crate) open: Open,
    pub(crate) context: Option<Context>,
    pub(crate) typed: String,
    /// The place of the chosen app among those that Enter can press.
    pub(crate) chosen: usize,
    pub(crate) search: Search,
    pub(crate) apps_as_list: bool,
    /// The last one is the main one.
    pub(crate) selected: Vec<String>,
    pub(crate) editing: Option<String>,
    pub(crate) accent_open: bool,
    pub(crate) menus: BTreeMap<String, Vec<AppMenu>>,
    pub(crate) wallet: Side,
    pub(crate) inbox: Side,
    pub(crate) room: Side,
    pub(crate) balances_hidden: bool,
    pub(crate) news: News,
    pub(crate) first: First,
    pub(crate) reminder: Option<Notice>,
    pub(crate) held: Option<Held>,
    /// What was asked of a window that is closing. It opens anew afterwards.
    after_close: Vec<(String, Asked)>,
    /// The space that Overview shows, and the window chosen there.
    pub(crate) looked: String,
    pub(crate) picked: Option<String>,
    /// Where the keyboard was before something was opened over it.
    came_from: Option<String>,
    /// The icons of the desktop have the keyboard, whatever window is in front.
    at_icons: bool,
    /// Wallet came in since the pointer rests at the edge. It goes with it.
    by_edge: bool,
    pub(crate) phone_page: usize,
    pub(crate) phone_editing: bool,
    pub(crate) dock_up: bool,
    pub(crate) focus: Option<String>,
    pub(crate) focus_turn: u64,
    pub(crate) say: String,
    pub(crate) wishes: Vec<Wish>,
    last_wish: u64,
    because: u64,
    kept_session: Session,
    kept_recent: Vec<String>,
}

mod keys;

impl Desk {
    pub fn new() -> Self {
        Self {
            windows: Windows::new(),
            ..Self::default()
        }
    }

    pub(crate) fn area(&self) -> Area {
        Area {
            w: self.screen.w.max(1),
            h: self.screen.h.max(1),
        }
    }

    pub(crate) fn phone(&self) -> bool {
        self.screen.size == Size::Phone
    }

    pub(crate) fn app_here(&self, id: &str) -> bool {
        self.facts
            .as_ref()
            .is_some_and(|facts| app(facts, id).is_some())
    }

    /// An app or a file that can lie on the desktop. The page can still name one
    /// that is gone, and nothing is done with it.
    pub(crate) fn entry_here(&self, entry: &str) -> bool {
        let thing = |facts: &Facts| {
            let mut things = desktop_things(facts);
            things.any(|thing| thing_entry(&thing.id) == entry)
        };
        self.app_here(entry) || self.facts.as_ref().is_some_and(thing)
    }

    pub(crate) fn app_title(&self, id: &str) -> String {
        let facts = self.facts.as_ref();
        facts
            .and_then(|facts| app(facts, id))
            .map(|app| app.title.clone())
            .unwrap_or_else(|| match id {
                // They open files and are none of the list.
                "archive-manager" => say!("home-desk.archive").into(),
                "file-viewer" => say!("home-desk.viewer").into(),
                _ => id.to_string(),
            })
    }

    pub(crate) fn thing(&self, id: &str) -> Option<&ThingFact> {
        let things = &self.facts.as_ref()?.things;
        things.iter().find(|thing| thing.id == id)
    }

    pub(crate) fn want(&mut self, want: Want) -> u64 {
        // Only the newest words are looked for.
        if matches!(want, Want::Find(_)) {
            self.wishes
                .retain(|wish| !matches!(wish.want, Want::Find(_)));
        }
        // Only the newest state has to be written down.
        if matches!(want, Want::Keep(_)) {
            if let Some(at) = self
                .wishes
                .iter()
                .position(|wish| matches!(wish.want, Want::Keep(_)))
            {
                let before = self.wishes.remove(at);
                return self.push_wish(newer(before.want, want));
            }
        }
        self.push_wish(want)
    }

    fn push_wish(&mut self, want: Want) -> u64 {
        self.last_wish += 1;
        self.wishes.push(Wish {
            id: self.last_wish,
            because: self.because,
            want,
        });
        self.last_wish
    }

    // -- a turn --------------------------------------------------------------

    /// Everything that happened since the last turn, in its order.
    pub fn take(&mut self, turn: Turn) {
        self.turn = turn.turn;
        for told in turn.told {
            self.because = 0;
            match told {
                Told::Screen(screen) => self.on_screen(screen),
                Told::Facts(facts) => self.on_facts(*facts),
                Told::Kept(kept) => self.on_kept(kept.layout, kept.session, kept.recent),
                Told::Did(did) => {
                    self.because = self.turn;
                    // Any press keeps what the keys move where it is.
                    // That the keyboard went to the icons is none: it goes there with the icon.
                    let no_press = matches!(
                        did,
                        Did::Key(_) | Did::Over { .. } | Did::Passed { .. } | Did::Icons { .. }
                    );
                    if !no_press {
                        self.end_moving(true);
                    }
                    self.did(did);
                }
                Told::Asked(asked) => self.on_asked(asked),
                Told::Content { id, now } => self.on_content(&id, now),
                Told::Menus { id, menus } => {
                    self.menus.insert(id, menus);
                }
                Told::Found(found) => self.on_found(*found),
                Told::Done { wish, .. } => self.on_done(wish),
            }
        }
        self.because = 0;
        self.ask_first_again();
        self.tidy();
        self.write_down();
    }

    fn on_screen(&mut self, screen: Screen) {
        let phone = self.phone();
        self.screen = screen;
        if phone != self.phone() {
            // One clean change between the two ways to live, as on a turned phone.
            self.shut();
            self.end_moving(true);
            self.phone_editing = false;
            self.dock_up = false;
            self.at_icons = false;
            if self.phone() {
                let area = self.area();
                self.windows.leave_all_full(area);
            }
        }
        let (area, phone) = (self.area(), self.phone());
        self.windows.resize(area);
        if let Some(facts) = &self.facts {
            if self.begun {
                self.places.follow(facts, area, phone);
            }
        }
    }

    fn on_facts(&mut self, facts: Facts) {
        let (area, phone) = (self.area(), self.phone());
        self.windows.room = app(&facts, ASSISTANT).is_some();
        self.windows.this_home.clone_from(&facts.this_home);
        let front = self.windows.focused().map(|window| window.app.as_str());
        let around = Around {
            first: self.facts.is_none(),
            chat_in_front: front == Some("chat-room"),
            inbox: app(&facts, "inbox").is_some(),
        };
        if self.news.take(&facts, around) {
            // On a phone both would stand in one place, and this one is news.
            if phone {
                self.reminder = None;
            }
            self.want(Want::Sound(Sound::Notice));
        }
        if self.begun {
            self.places.follow(&facts, area, phone);
        }
        let gone = app(&facts, GATED).is_none();
        if let Some(before) = &self.facts {
            // Another language: a window named after its app is renamed with it.
            self.windows.follow_names(before, &facts);
        }
        self.facts = Some(facts);
        if gone {
            let of = self.windows.of(GATED).into_iter();
            for id in of.map(|window| window.id.clone()).collect::<Vec<_>>() {
                self.press_close(&id);
            }
        }
        self.follow_setup();
    }

    fn on_kept(&mut self, layout: Option<Layout>, session: Option<Session>, recent: Vec<String>) {
        if self.begun {
            return;
        }
        let (area, phone) = (self.area(), self.phone());
        let facts = self.facts.clone().unwrap_or_default();
        self.places.take(layout, &facts, area, phone);
        self.recent = recent;
        self.kept_recent = self.recent.clone();
        if let Some(session) = session {
            // An app may have asked for a window already. The kept ones go behind.
            if self.windows.all().is_empty() {
                self.windows.restore(&session, area, |id| {
                    let in_tab = facts.tabs.iter().any(|tab| tab == id);
                    let app = app(&facts, id).filter(|_| id != ASSISTANT && !in_tab)?;
                    Some((app.title.clone(), app.windows == Wants::One))
                });
            }
            self.kept_session = session;
        }
        self.begun = true;
        self.follow_setup();
    }

    pub(crate) fn on_asked(&mut self, asked: Asked) {
        self.step_aside_first();
        if asked.app == GATED && !self.app_here(GATED) {
            return;
        }
        if asked.app == ASSISTANT || asked.app == "home-agent" {
            self.enter_room(asked.start);
            return;
        }
        self.shut();
        if self.in_tab(&asked.app) {
            // Home shows whether the tab came. Nothing here goes for it.
            self.recently(asked.app.clone());
            self.want(Want::Tab {
                app: asked.app,
                start: asked.start,
            });
            return;
        }
        if asked.app != "inbox" {
            self.inbox.shown = false;
        }
        if self.hold_for_setup(&asked.app) {
            return;
        }
        let title = if asked.title.is_empty() {
            self.app_title(&asked.app)
        } else {
            asked.title.clone()
        };
        let has_start = asked.start != Start::Nothing;
        if !asked.own_window && self.reuses(&asked.app, has_start) {
            let front = self.windows.of(&asked.app);
            let page = crate::windows::system_page(&asked.app, &asked.start);
            let front = front.into_iter().find(|w| !w.own && w.system_page == page);
            // A window that is closing takes nothing any more. It ends first.
            if let Some(closing) = front.filter(|w| w.closing == Closing::Waiting) {
                let id = closing.id.clone();
                self.after_close.retain(|(other, _)| *other != id);
                self.after_close.push((id, asked));
                return;
            }
            if let Some((id, asleep)) = front.map(|window| (window.id.clone(), window.asleep)) {
                if let Some(window) = self.windows.get_mut(&id).filter(|_| asleep && has_start) {
                    // No app runs in it that could turn to this.
                    window.start = asked.start.clone();
                }
                self.show_window(&id);
                // Chat hears of a plain opening too: it may still wait to bring
                // the window of an earlier one forward.
                if (has_start || asked.app == CHAT) && !asleep {
                    self.want(Want::Turn {
                        id,
                        start: asked.start,
                    });
                }
                return;
            }
        }
        self.new_window(&asked.app, &title, asked.start, asked.own_window);
    }

    /// Whether this app has a browser tab of its own and no window.
    fn in_tab(&self, id: &str) -> bool {
        let facts = self.facts.as_ref();
        facts.is_some_and(|facts| facts.tabs.iter().any(|tab| tab == id))
    }

    /// Whether an open window of this app shows it.
    fn reuses(&self, id: &str, has_start: bool) -> bool {
        // Home has one live page of the Browser for a person.
        if id == "browser" || WALLET_LINKS.contains(&id) {
            return true;
        }
        let facts = self.facts.as_ref();
        match facts
            .and_then(|facts| app(facts, id))
            .map(|app| app.windows)
        {
            Some(Wants::One) => true,
            Some(Wants::Reused) => !has_start || id == CHAT,
            _ => false,
        }
    }

    fn on_content(&mut self, id: &str, now: ContentNow) {
        if let ContentNow::Beside(shown) = now {
            let app = if id == "room" { ASSISTANT } else { id };
            if self.app_here(app) && self.windows.of(app).is_empty() {
                if let Some(side) = self.side_mut(id) {
                    side.mounted = true;
                    side.shown = shown;
                    if shown && id == "room" {
                        self.windows.go(ROOM);
                    }
                    if shown {
                        self.step_aside_first();
                    }
                }
            }
            return;
        }
        if let (ContentNow::Hides(on), "wallet") = (&now, id) {
            self.balances_hidden = *on;
        }
        if let Some(side) = self.side_mut(id) {
            match now {
                ContentNow::Opening => side.ran = false,
                ContentNow::Open { .. } => (side.note, side.ran) = (None, true),
                ContentNow::Refused { words, again } => {
                    side.note = Some(note(&words, again, id, side.ran));
                }
                ContentNow::Gone => *side = Side::default(),
                _ => {}
            }
            if id == "room" && !self.room.mounted && self.windows.space() == ROOM {
                self.windows.go(crate::windows::DESKTOP);
            }
            return;
        }
        let area = self.area();
        // By the time an app answers Close the person may be writing elsewhere.
        let elsewhere = self.open != Open::Nothing
            || self.context.is_some()
            || self.editing.is_some()
            || self.inbox.shown
            || self.wallet.shown;
        match now {
            ContentNow::Opening => {
                if let Some(window) = self.windows.get_mut(id) {
                    window.ran = false;
                }
            }
            ContentNow::Open { .. } | ContentNow::HomePage => {
                if let Some(window) = self.windows.get_mut(id) {
                    window.note = None;
                    window.ran = true;
                    window.closing = Default::default();
                    if let ContentNow::Open { title } = now {
                        if !title.is_empty() {
                            window.title = title;
                        }
                    } else if window.app == "system" {
                        window.system_page = true;
                    }
                }
            }
            ContentNow::Refused { words, again } => {
                if let Some(window) = self.windows.get_mut(id) {
                    window.note = Some(note(&words, again, id, window.ran));
                }
            }
            ContentNow::Gone => {
                self.menus.remove(id);
                if let Some(window) = self.windows.get(id) {
                    self.say = format!(
                        say!("home-desk.title_closed"),
                        title = theirs(&self.windows.title(window))
                    );
                }
                let front = self.windows.focused.as_deref() == Some(id);
                if self.windows.remove(id) {
                    if self.came_from.as_deref() == Some(id) {
                        self.came_from = self.windows.focused.clone();
                    }
                    if front && !elsewhere {
                        self.follow_focus();
                    }
                }
                if let Some(asked) = self.asked_of_closing(id) {
                    self.on_asked(asked);
                }
            }
            ContentNow::Stays | ContentNow::Unsaved => {
                let unsaved = now == ContentNow::Unsaved;
                if let Some(window) = self.windows.get_mut(id) {
                    window.closing = if unsaved {
                        Closing::Unsaved
                    } else {
                        Closing::Again
                    };
                }
                // Its words are in the window, and that may be put away, behind
                // another one or on another desktop.
                if unsaved && elsewhere {
                    // Bring the warning forward under the panel, without moving the keyboard.
                    self.windows.focus(id);
                } else if unsaved {
                    self.show_window(id);
                }
                if let Some(asked) = self.asked_of_closing(id) {
                    self.on_asked(asked);
                }
            }
            ContentNow::Fits { w, h } => {
                self.windows.fits(id, w, h, area);
            }
            ContentNow::Hides(_) | ContentNow::Beside(_) => {}
            ContentNow::Counts(count) => {
                if let Some(window) = self.windows.get_mut(id) {
                    window.counts = Some(count);
                }
            }
            ContentNow::Focused => {
                self.at_icons = false;
                if self.windows.focused.as_deref() != Some(id) && self.windows.focus(id) {
                    self.remember(id);
                }
            }
        }
    }

    fn asked_of_closing(&mut self, id: &str) -> Option<Asked> {
        let at = self.after_close.iter().position(|(other, _)| other == id)?;
        Some(self.after_close.remove(at).1)
    }

    fn on_done(&mut self, wish: u64) {
        self.wishes.retain(|other| other.id != wish);
        if self.first.saving == Some(wish) {
            self.first.saving = None;
        }
    }

    // -- what a person did ---------------------------------------------------

    fn did(&mut self, did: Did) {
        match did {
            Did::Press { id, with } => self.press(&id, with),
            Did::Double { id } => self.double(&id),
            Did::Menu { id, x, y } => self.ask_menu(id, x, y),
            Did::Type { id, text } => self.type_in(&id, text),
            Did::Send { id, text } => self.send(&id, text),
            Did::Key(key) => self.key(key),
            Did::Place { id, to } => {
                let area = self.area();
                self.windows.place(&id, to, area);
            }
            Did::Drop { id, on, x, y } => self.dropped(&id, on.as_deref(), x, y),
            Did::Sweep { ids } => {
                let entries = ids.iter().filter_map(|id| icon_entry(id));
                self.selected = entries.filter(|entry| self.entry_here(entry)).collect();
            }
            Did::Over { id } => self.over(&id),
            Did::Into { id } => {
                self.shut();
                self.dock_up = false;
                self.at_icons = false;
                if self.windows.focus(&id) {
                    self.remember(&id);
                }
            }
            Did::Edge { inside } => self.at_edge(inside),
            Did::Icons { here } => self.at_icons = here,
            Did::Away => {
                self.shut();
                self.dock_up = false;
                self.inbox.shown = false;
                self.wallet.shown = false;
                self.selected.clear();
                self.stop_editing(None);
            }
            Did::Back => self.back(),
            Did::Swipe(swipe) => self.swipe(swipe),
            Did::Passed { id } if id == crate::first::REMINDER => self.reminder = None,
            Did::Passed { id } => self.news.passed(&id),
        }
    }

    fn press(&mut self, id: &str, with: With) {
        let With {
            more,
            touch,
            key: by_key,
            behind,
            ..
        } = with;
        let (head, rest) = id.split_once('.').unwrap_or((id, ""));
        // A press that is not in the open menu closes it, as its own use does.
        let context = self.context.take();
        if head != "icon" {
            self.stop_editing(None);
        }
        self.by_edge = false;
        match head {
            "bar" => self.press_bar(rest, behind),
            "menu" => self.press_app_menu(rest),
            "home" => self.press_home(rest),
            "dock" if rest == "handle" && by_key && !self.dock_up => {
                self.dock_up = true;
                self.keyboard(Some("dock.assistant".into()));
            }
            "dock" => self.press_dock(rest, behind),
            "icon" => self.press_icon(rest, more, touch, by_key),
            // A slow second press on the name of a chosen icon.
            "name" => self.start_editing(rest),
            "app" | "tile" => {
                if head == "tile" && self.phone_editing {
                    return;
                }
                self.shut();
                self.open_app(rest, false);
            }
            "apps" if rest == "view" => self.apps_as_list = !self.apps_as_list,
            "close" => self.press_close(rest),
            "away" => {
                let area = self.area();
                self.windows.put_away(rest, area);
                self.follow_focus();
            }
            "grow" => {
                let area = self.area();
                if self.phone() {
                    return;
                }
                if self.windows.full(rest, area) {
                    self.keyboard(Some(rest.into()));
                }
            }
            "window" => {
                self.shut();
                self.show_window(rest);
            }
            "again" => self.again(rest),
            "rail" => self.press_rail(rest),
            "room" if rest == "close" => self.leave_room(),
            "context" => {
                if let Some(context) = context {
                    self.menu_act(&context, rest);
                }
            }
            "status" => self.press_status(rest),
            "found" => self.use_found(rest),
            "space" => self.press_space(rest),
            "space-add" => {
                let space = self.windows.add_desktop(self.screen.now_ms);
                self.say = format!(
                    say!("home-desk.space_added"),
                    space = self.space_name(&space)
                );
            }
            "space-close" => self.close_desktop(rest),
            "news" => self.press_news(rest),
            "wish" => self.press_wish(rest),
            "toast" => {
                let toast = self.news.toast.take();
                match toast.filter(|_| rest == "open").map(|toast| toast.start) {
                    Some(0) => self.show_inbox(),
                    Some(chat) => self.open_chat(chat),
                    None => {}
                }
            }
            "reminder" => {
                self.reminder = None;
                if rest == "open" {
                    self.finish_setup();
                }
            }
            "peek" if rest == "open" => {
                self.shut();
                self.open_main();
            }
            "page" => self.phone_page = rest.parse().unwrap_or(0),
            "panel" => self.shut_and_return(),
            _ => {}
        }
    }

    fn close_desktop(&mut self, space: &str) {
        if self.windows.remove_desktop(space) {
            self.say = say!("home-desk.desktop_closed").into();
        }
    }

    fn press_bar(&mut self, which: &str, behind: bool) {
        let open = match which {
            "home" => Open::HomeMenu,
            "search" => {
                self.show_search();
                self.came_from = Some("bar.search".into());
                return;
            }
            "overview" => Open::Overview,
            "status" => Open::Status,
            "clock" => Open::History,
            "wallet" => {
                self.shut();
                if self.wallet.shown && !behind {
                    self.wallet.shown = false;
                } else {
                    self.show_wallet();
                }
                return;
            }
            "inbox" => {
                self.shut();
                if self.inbox.shown && !behind {
                    self.inbox.shown = false;
                } else {
                    self.show_inbox();
                }
                return;
            }
            other => match other.strip_prefix("menu.").and_then(|at| at.parse().ok()) {
                Some(at) => Open::AppMenu(at),
                None => return,
            },
        };
        let toggle = self.open == open;
        self.shut();
        if !toggle {
            self.show(open);
            self.came_from = Some(format!("bar.{which}"));
        }
    }

    fn open_chat(&mut self, ticket: u64) {
        self.on_asked(Asked {
            app: "chat-room".into(),
            title: String::new(),
            start: Start::Ticket(ticket),
            own_window: false,
        });
    }

    pub(crate) fn show(&mut self, open: Open) {
        self.came_from = self.keyboard_now();
        self.looked = self.windows.space().into();
        self.picked = None;
        let to = match &open {
            Open::Search => Some(SEARCH.into()),
            Open::Apps if !self.screen.coarse => Some(APPS.into()),
            Open::Nothing => None,
            _ => Some("panel".into()),
        };
        self.keyboard(to);
        self.typed.clear();
        self.chosen = 0;
        self.accent_open = false;
        self.open = open;
        if self.open == Open::Search {
            self.begin_search();
        }
    }

    fn show_search(&mut self) {
        let toggle = self.open == Open::Search;
        self.shut();
        if !toggle {
            self.show(Open::Search);
        }
    }

    /// Closes what is open over the desktop. The welcome card, the rails and
    /// the room stay.
    pub(crate) fn shut(&mut self) {
        self.context = None;
        self.open = Open::Nothing;
        self.typed.clear();
        self.chosen = 0;
    }

    /// The same, and the keyboard goes back to where it came from.
    fn shut_and_return(&mut self) {
        let back = match (&self.context, &self.open) {
            (Some(context), _) => context.from.clone(),
            (None, Open::HomeMenu | Open::About | Open::Shortcuts) => Some("bar.home".into()),
            (None, Open::AppMenu(at)) => Some(format!("bar.menu.{at}")),
            (None, Open::Apps) => Some("dock.apps".into()),
            (None, Open::Search) => self.came_from.take().or(Some("bar.search".into())),
            (None, Open::Overview) => self.came_from.take().or(Some("bar.overview".into())),
            (None, Open::History) => Some("bar.clock".into()),
            (None, Open::Status) => Some("bar.status".into()),
            (None, Open::Peek) => self.selected.last().map(|entry| format!("icon.{entry}")),
            (None, Open::Nothing | Open::Switcher { .. }) => None,
        };
        if self.context.take().is_none() {
            self.shut();
        }
        self.keyboard(back.or_else(|| self.windows.focused.clone()));
    }

    fn press_home(&mut self, what: &str) {
        self.shut();
        match what {
            "about" => self.show(Open::About),
            "settings" => self.open_app("system", false),
            "market" => self.open_app("marketplace", false),
            "desktop" => {
                let area = self.area();
                self.windows.put_all_away(area);
            }
            "shortcuts" => self.show(Open::Shortcuts),
            "keys" => {
                self.want(Want::HomeKeys);
            }
            "lock" => {
                self.want(Want::Lock);
            }
            "leave" => {
                self.want(Want::SignOut);
            }
            "update" => {
                self.open_settings(SettingsPage::Update);
            }
            "more" => {
                self.open_settings(SettingsPage::About);
            }
            "done" => self.phone_editing = false,
            // A tile that was held and then moved, without letting go.
            "edit" if self.phone() => self.phone_editing = true,
            _ => {}
        }
    }

    pub(crate) fn open_settings(&mut self, page: SettingsPage) -> bool {
        if !self.app_here("system") {
            return false;
        }
        self.on_asked(Asked {
            app: "system".into(),
            title: String::new(),
            start: Start::Settings(page),
            own_window: false,
        });
        true
    }

    // -- the Dock ------------------------------------------------------------

    fn press_dock(&mut self, which: &str, behind: bool) {
        let (what, app) = which.split_once('.').unwrap_or((which, ""));
        match what {
            "apps" => {
                let toggle = self.open == Open::Apps;
                self.shut();
                if !toggle {
                    self.show(Open::Apps);
                }
            }
            "assistant" => {
                self.shut();
                if self.windows.space() == ROOM && !behind {
                    self.leave_room();
                } else {
                    self.enter_room(Start::Nothing);
                }
            }
            "bin" => {
                self.shut();
                self.use_bin(ThingUse::Open);
            }
            "handle" => self.dock_up = !self.dock_up,
            "app" => {
                self.shut();
                self.dock_up = false;
                self.dock_app(app, behind);
            }
            "count" if self.app_here(app) => {
                self.shut();
                let about = About::App(app.into(), From::Dock);
                self.context = Some(Context {
                    about,
                    x: 0,
                    y: 0,
                    from: Some(format!("dock.app.{app}")),
                });
                self.keyboard(Some("panel".into()));
            }
            _ => {}
        }
    }

    /// Opens it, brings it to the front, or puts it away when it was there for
    /// the person who pressed.
    fn dock_app(&mut self, id: &str, behind: bool) {
        // One that is closing is gone as far as the person is concerned.
        let stays = |window: &&crate::windows::Win| window.closing != Closing::Waiting;
        let front = self.windows.focused().filter(stays);
        let puts_away = !behind && !self.phone();
        if let Some(window) = front.filter(|window| window.app == id && puts_away) {
            let id = window.id.clone();
            let area = self.area();
            self.say = format!(
                say!("home-desk.window_minimized"),
                window = theirs(&self.windows.title(window))
            );
            self.windows.hide(&id, area);
            self.follow_focus();
            return;
        }
        let of: Vec<_> = self.windows.of(id).into_iter().filter(stays).collect();
        let visible = of.iter().find(|window| !window.away).or(of.first());
        match visible.map(|window| window.id.clone()) {
            // On a phone it may be in front already. Chat hears of that opening too.
            Some(window) => {
                self.show_window(&window);
                if id == CHAT {
                    self.want(Want::Turn {
                        id: window,
                        start: Start::Nothing,
                    });
                }
            }
            None => self.open_app(id, false),
        }
    }

    fn use_bin(&mut self, r#use: ThingUse) {
        let facts = self.facts.as_ref();
        let bin = facts.and_then(|facts| facts.things.iter().find(|thing| is_bin(thing)));
        if let Some(id) = bin.map(|thing| thing.id.clone()) {
            self.use_thing(&id, r#use, false);
        }
    }

    // -- windows -------------------------------------------------------------

    pub(crate) fn show_window(&mut self, id: &str) {
        if self.windows.focus(id) {
            self.keyboard(Some(id.into()));
            self.remember(id);
        }
    }

    fn remember(&mut self, window: &str) {
        let Some(id) = self.windows.get(window).map(|window| window.app.clone()) else {
            return;
        };
        self.recently(id);
    }

    fn recently(&mut self, id: String) {
        if !self.app_here(&id) {
            return;
        }
        self.recent.retain(|other| *other != id);
        self.recent.insert(0, id);
        self.recent.truncate(MOST_RECENT);
    }

    /// Where the keyboard goes now. The page moves it once.
    pub(crate) fn keyboard(&mut self, to: Option<String>) {
        self.at_icons = to.as_ref().is_some_and(|to| to.starts_with("icon."));
        self.focus = to;
        self.focus_turn = self.turn;
    }

    /// The place that has it, as far as the view knows.
    fn keyboard_now(&self) -> Option<String> {
        if self.at_icons {
            let main = self.selected.last();
            return main.map(|entry| format!("icon.{entry}"));
        }
        self.windows.focused.clone()
    }

    /// The keyboard follows the window in front.
    pub(crate) fn follow_focus(&mut self) {
        self.keyboard(self.windows.focused.clone().or(Some("bar.home".into())));
    }

    /// A person opens an app: from the Dock, a list, an icon.
    pub(crate) fn open_app(&mut self, id: &str, new_window: bool) {
        if id == ASSISTANT {
            self.enter_room(Start::Nothing);
            return;
        }
        if !self.app_here(id) {
            return;
        }
        if new_window && id != "browser" && !self.in_tab(id) {
            let title = self.app_title(id);
            self.inbox.shown = false;
            self.new_window(id, &title, Start::Nothing, false);
            return;
        }
        self.on_asked(Asked {
            app: id.into(),
            title: String::new(),
            start: Start::Nothing,
            own_window: false,
        });
    }

    fn new_window(&mut self, id: &str, title: &str, start: Start, own: bool) {
        // One content for Wallet and for Inbox: a window or the rail.
        match id {
            "wallet" => self.wallet = Side::default(),
            "inbox" => self.inbox = Side::default(),
            _ => {}
        }
        // A connection window is not opened behind the rail that asked for it.
        if WALLET_LINKS.contains(&id) {
            self.wallet.shown = false;
        }
        let area = self.area();
        let window = self.windows.open(id, title, start, own, area);
        self.keyboard(Some(window.clone()));
        self.remember(&window);
    }

    pub(crate) fn press_close(&mut self, id: &str) {
        let Some(window) = self.windows.get_mut(id) else {
            return;
        };
        if window.closing == elastos_home_desk::Closing::Waiting {
            return;
        }
        window.closing = elastos_home_desk::Closing::Waiting;
        // Two successive closes can have the same announcement.
        self.say.clear();
        self.want(Want::Close { id: id.into() });
    }

    fn again(&mut self, id: &str) {
        let noted = if let Some(side) = self.side_mut(id) {
            side.note.take().is_some()
        } else if let Some(window) = self.windows.get_mut(id) {
            window.note.take().is_some()
        } else {
            false
        };
        if noted {
            self.want(Want::Again { id: id.into() });
        }
    }

    fn press_app_menu(&mut self, which: &str) {
        let mut parts = which.splitn(3, '.');
        let mut number = || parts.next()?.parse::<usize>().ok();
        let (Some(menu), Some(item)) = (number(), number()) else {
            return;
        };
        let named = parts.next().unwrap_or("");
        self.shut();
        let Some(id) = self.windows.focused.clone() else {
            return;
        };
        let menus = self.app_menus(&id);
        // The app can have told of other menus since this one was drawn.
        let item = menus.get(menu).and_then(|menu| menu.items.get(item));
        let Some(item) = item.filter(|item| item.command == named && item.enabled) else {
            return;
        };
        match item.command.as_str() {
            "" => {}
            crate::menus::NEW_WINDOW => {
                let of = self.windows.get(&id).map(|window| window.app.clone());
                self.open_app(&of.unwrap_or_default(), true);
            }
            crate::menus::CLOSE_WINDOW => self.press_close(&id),
            command if command.starts_with(crate::menus::WINDOW) => {
                let command = command.to_string();
                self.window_act(&id, &command);
            }
            command => {
                let command = command.to_string();
                self.want(Want::Command { id, command });
            }
        }
    }

    // -- files ---------------------------------------------------------------

    /// Library does it: Home's page turns this into what Library starts with.
    pub(crate) fn use_thing(&mut self, id: &str, r#use: ThingUse, new_window: bool) {
        let Some(thing) = self.thing(id) else { return };
        if !thing.can.contains(&r#use) {
            return;
        }
        let start = Start::Thing {
            id: id.into(),
            r#use,
        };
        // Everything else that can be done with it is Library's.
        let app = if r#use == ThingUse::Open {
            thing.opens.clone()
        } else {
            "library".into()
        };
        if r#use == ThingUse::EmptyBin {
            self.want(Want::Sound(Sound::Bin));
        }
        self.on_asked(Asked {
            app,
            title: String::new(),
            start,
            own_window: new_window,
        });
    }

    // -- icons ---------------------------------------------------------------

    fn press_icon(&mut self, entry: &str, more: bool, touch: bool, by_key: bool) {
        let entry = entry.to_string();
        if self.editing.as_ref() == Some(&entry) || !self.entry_here(&entry) {
            return;
        }
        self.stop_editing(None);
        if more {
            match self.selected.iter().position(|other| *other == entry) {
                Some(at) => {
                    self.selected.remove(at);
                }
                None => self.selected.push(entry),
            }
            return;
        }
        self.selected = vec![entry.clone()];
        self.at_icons = true;
        if touch || by_key {
            self.open_entry(&entry);
        }
    }

    pub(crate) fn open_entry(&mut self, entry: &str) {
        match entry.strip_prefix("object:") {
            Some(id) => {
                let id = id.to_string();
                self.use_thing(&id, ThingUse::Open, false);
            }
            None => self.open_app(entry, false),
        }
    }

    pub(crate) fn open_selected(&mut self) {
        for entry in self.selected.clone() {
            self.open_entry(&entry);
        }
    }

    /// The one that was chosen last. Its menu opens all of them.
    fn open_main(&mut self) {
        if let Some(entry) = self.selected.last().cloned() {
            self.open_entry(&entry);
        }
    }

    fn double(&mut self, id: &str) {
        let (head, rest) = id.split_once('.').unwrap_or((id, ""));
        match head {
            "icon" if self.entry_here(rest) => {
                self.selected = vec![rest.into()];
                self.open_entry(rest);
            }
            "window" if !self.phone() => {
                let area = self.area();
                self.windows.maximize(rest, area);
            }
            _ => {}
        }
    }

    pub(crate) fn start_editing(&mut self, id: &str) {
        if !self.entry_here(id) {
            return;
        }
        self.editing = Some(id.into());
        self.selected = vec![id.into()];
        self.keyboard(Some(format!("name.{id}")));
    }

    fn stop_editing(&mut self, name: Option<&str>) {
        let Some(id) = self.editing.take() else {
            return;
        };
        if let (Some(name), Some(facts)) = (name, &self.facts) {
            if let Some(app) = app(facts, &id) {
                self.places.rename(app, name);
            }
        }
        self.keyboard(Some(format!("icon.{id}")));
    }

    /// The icon that lies next in this direction.
    fn step_icon(&mut self, key: Key) {
        let Some(facts) = &self.facts else { return };
        let spots: Vec<(String, Spot)> = self.places.drawn(facts, self.area());
        if spots.is_empty() || !self.places.kept.desktop_icons_visible {
            return;
        }
        let main = self.selected.last();
        let from = spots.iter().find(|(entry, _)| Some(entry) == main);
        let next = match from {
            None => spots.iter().min_by_key(|(_, spot)| (spot.y, spot.x)),
            Some((_, from)) => spots
                .iter()
                .filter_map(|other| {
                    let (dx, dy) = (other.1.x - from.x, other.1.y - from.y);
                    let (along, across) = match key {
                        Key::Left => (-dx, dy),
                        Key::Right => (dx, dy),
                        Key::Up => (-dy, dx),
                        _ => (dy, dx),
                    };
                    // Something in the same row or column comes first.
                    (along > 1).then(|| (2 * along + 5 * across.abs(), other))
                })
                .min_by_key(|(far, _)| *far)
                .map(|(_, other)| other),
        };
        if let Some((entry, _)) = next {
            self.keyboard(Some(format!("icon.{entry}")));
            self.selected = vec![entry.clone()];
        }
    }

    // -- drag and drop -------------------------------------------------------

    fn dropped(&mut self, id: &str, on: Option<&str>, x: Px, y: Px) {
        let area = self.area();
        let (head, rest) = id.split_once('.').unwrap_or((id, ""));
        let Some(facts) = self.facts.clone() else {
            return;
        };
        let place = |prefix: &str| -> Option<usize> { on?.strip_prefix(prefix)?.parse().ok() };
        match head {
            // A window: on an edge, or on a space while all are shown.
            "window" => {
                let Some(on) = on else { return };
                if let Some(space) = on.strip_prefix("space.") {
                    self.drop_on_space(rest, space, area);
                } else if on == "space-add" {
                    let space = self.windows.add_desktop(self.screen.now_ms);
                    self.windows.put_on(rest, &space, area);
                    self.looked = space;
                } else if let Some(at) = place("spaces.") {
                    // Between the spaces: it gets one of its own there.
                    self.fill_from_overview(rest, Some(at), area);
                } else if let Some(placed) = crate::rules::snap_named(on) {
                    self.windows.put(rest, placed, area);
                }
            }
            "space" => {
                let ring = self.windows.ring();
                let ring: Vec<_> = ring.iter().filter(|space| *space != ROOM).collect();
                let to = on.and_then(|on| on.strip_prefix("space."));
                if let Some(at) = to.and_then(|to| ring.iter().position(|space| *space == to)) {
                    self.windows.move_space(rest, at);
                }
            }
            "tile" if self.app_here(rest) => {
                let per_page = self.per_page();
                if let Some(at) = place("dock.") {
                    self.places.move_to_phone_dock(rest, at, per_page, &facts);
                } else if let Some((page, at)) = on
                    .and_then(|on| on.strip_prefix("page."))
                    .and_then(|on| on.split_once('.'))
                {
                    let (page, at) = (page.parse().unwrap_or(0), at.parse().unwrap_or(0));
                    self.places.move_tile(rest, page, at, per_page, &facts);
                    self.phone_page = page;
                }
            }
            "icon" | "app" | "dock" => {
                let entry = if head == "dock" {
                    match rest.strip_prefix("app.") {
                        Some(app) => app,
                        None => return,
                    }
                } else {
                    rest
                };
                if !self.entry_here(entry) {
                    return;
                }
                if self.phone() {
                    self.dropped(&format!("tile.{entry}"), on, x, y);
                    return;
                }
                if let Some(at) = place("dock.") {
                    self.places.pin(entry, at, &facts);
                } else if on.is_none() && head == "icon" {
                    let mut moved = vec![entry.to_string()];
                    if self.selected.iter().any(|other| other == entry) {
                        let others = self.selected.iter().filter(|other| *other != entry);
                        moved.extend(others.cloned());
                    }
                    self.places.drop_icons(&moved, Spot { x, y }, &facts, area);
                } else if on.is_none() {
                    self.shut();
                    self.places
                        .show_icon(entry, Some(Spot { x, y }), &facts, area);
                }
            }
            _ => {}
        }
    }

    // -- fields and lists ----------------------------------------------------

    fn type_in(&mut self, id: &str, text: String) {
        let ours = match self.open {
            Open::Search => id == SEARCH,
            Open::Apps => id == APPS,
            _ => false,
        };
        if ours {
            // Enter tells the same words once more, and changes no choice.
            let other = self.typed.trim() != text.trim();
            self.typed = text;
            if other {
                self.chosen = 0;
            }
            if other && self.open == Open::Search {
                self.search_changed();
            }
        }
    }

    fn send(&mut self, id: &str, text: String) {
        if id.starts_with("name.") {
            self.stop_editing(Some(&text));
        } else if id == "status.accent-hex" {
            let text = text.trim().to_lowercase();
            let hex = text.strip_prefix('#').unwrap_or(&text);
            if hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                self.look(LookChange::AccentCustom(format!("#{hex}")));
                self.look(LookChange::Accent(elastos_home_desk::Accent::Custom));
            } else {
                self.say = say!("home-desk.a_colour_is_six_digits_from_0_to_f").into();
            }
        } else {
            self.type_in(id, text);
            if self.open == Open::Search {
                self.enter_in_search();
            } else {
                self.press_chosen();
            }
        }
    }

    /// What Enter would press, in its order.
    pub(crate) fn choices(&self) -> Vec<String> {
        match &self.open {
            Open::Search => self.found().iter().map(Self::row_id).collect(),
            Open::Apps => {
                let apps = self.listed_apps().into_iter();
                apps.map(|app| format!("app.{}", app.id)).collect()
            }
            _ => Vec::new(),
        }
    }

    /// The cell that Enter would press.
    pub(crate) fn chosen_id(&self) -> Option<String> {
        if self.open == Open::Search {
            let rows = self.found();
            return self.chosen_row(&rows).map(|at| Self::row_id(&rows[at]));
        }
        self.choices().get(self.chosen).cloned()
    }

    fn choose(&mut self, at: usize, choices: &[String]) {
        self.chosen = at;
        if self.open == Open::Search {
            let key = choices.get(at).and_then(|id| id.strip_prefix("found."));
            self.search.picked = key.map(String::from);
        }
    }

    pub(crate) fn press_chosen(&mut self) {
        if let Some(id) = self.chosen_id() {
            let with = With {
                key: true,
                ..With::default()
            };
            self.press(&id, with);
        }
    }

    fn over(&mut self, id: &str) {
        if let Open::Switcher { order, at } = &mut self.open {
            if let Some(over) = order
                .iter()
                .position(|window| Some(window.as_str()) == id.strip_prefix("switch."))
            {
                *at = over;
            }
            return;
        }
        // With one menu open, the pointer opens the one beside it.
        if let (Open::AppMenu(_), Some(at)) = (&self.open, id.strip_prefix("bar.menu.")) {
            if let Ok(at) = at.parse() {
                self.open = Open::AppMenu(at);
            }
            return;
        }
        let choices = self.choices();
        if let Some(at) = choices.iter().position(|choice| choice == id) {
            self.choose(at, &choices);
        }
    }
}

/// Two states of the same thing: the later one, and what only the earlier had.
fn newer(before: Want, after: Want) -> Want {
    match (before, after) {
        (Want::Keep(before), Want::Keep(after)) => Want::Keep(Box::new(Keep {
            layout: after.layout.or(before.layout),
            session: after.session.or(before.session),
            recent: after.recent.or(before.recent),
        })),
        (_, after) => after,
    }
}

fn icon_entry(id: &str) -> Option<String> {
    id.strip_prefix("icon.").map(String::from)
}

/// Why a window shows no app: it did not open, or `ran` and has ended.
fn note(words: &str, again: bool, id: &str, ran: bool) -> Note {
    let (title, label) = if ran {
        (say!("home-desk.it_has_ended"), say!("home-desk.open_again"))
    } else {
        (
            say!("home-desk.it_did_not_open"),
            say!("home-desk.try_again"),
        )
    };
    Note {
        title: title.into(),
        text: theirs(words),
        again: again.then(|| elastos_home_desk::Cell {
            id: format!("again.{id}"),
            label: label.into(),
            enabled: true,
            main: true,
            ..Default::default()
        }),
    }
}
