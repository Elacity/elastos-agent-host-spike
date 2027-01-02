//! The menus of icons, of the Dock and of the app in front.
use crate::desk::{About, Context, Desk, From};
use crate::places::{app, is_bin, startable, thing_entry, ASSISTANT, PHONE_DOCK};
use crate::scene::theirs;
use crate::windows::DESKTOP;
use elastos_home_desk::{
    AppMenu, AppMenuItem, Cell, CellKind, LookChange, Placed, Px, SettingsPage, ThingUse, Windows,
};

/// Commands that Home does itself. No app hears of them.
pub const NEW_WINDOW: &str = "__new-window";
pub const CLOSE_WINDOW: &str = "__close-window";
/// The "Window" menu of Home. Everything that a mouse does to a window by
/// dragging stands there in words.
pub const WINDOW: &str = "__window-";
const MOVE_TO: &str = "__window-to:";

struct Items(Vec<Cell>);

/// Where an app stands on a phone.
#[derive(Clone, Copy, Default)]
struct PhoneSpot {
    /// None in the Dock.
    page: Option<usize>,
    at: usize,
    of: usize,
    pages: usize,
    /// Tiles of the page before.
    before: usize,
}

impl Items {
    fn add(&mut self, id: &str, label: impl Into<String>) {
        self.0.push(Cell {
            id: format!("context.{id}"),
            label: label.into(),
            enabled: true,
            ..Cell::default()
        });
    }

    fn line(&mut self) {
        let line = |cell: &Cell| cell.kind == CellKind::Line;
        if self.0.last().is_some_and(|last| !line(last)) {
            self.0.push(Cell {
                kind: CellKind::Line,
                ..Cell::default()
            });
        }
    }

    fn done(mut self) -> Vec<Cell> {
        while self
            .0
            .last()
            .is_some_and(|last| last.kind == CellKind::Line)
        {
            self.0.pop();
        }
        self.0
    }
}

impl Desk {
    /// The right button, a held finger or the menu key.
    pub(crate) fn ask_menu(&mut self, id: Option<String>, x: Px, y: Px) {
        let (head, rest) = match id.as_deref() {
            Some(id) => id.split_once('.').unwrap_or((id, "")),
            None => ("", ""),
        };
        let name = rest.strip_prefix("app.").unwrap_or(rest);
        let app_from = |from| About::App(name.into(), from);
        let about = match head {
            "" => About::Desktop,
            "icon" if self.entry_here(rest) => {
                if self.selected.len() > 1 && self.selected.iter().any(|entry| entry == rest) {
                    About::Selection
                } else {
                    self.selected = vec![rest.into()];
                    match rest.strip_prefix("object:") {
                        Some(id) => About::Thing(id.into()),
                        None => About::App(rest.into(), From::Desktop),
                    }
                }
            }
            "dock" if rest == "bin" => {
                let things = self.facts.iter().flat_map(|facts| &facts.things);
                match things.clone().find(|thing| is_bin(thing)) {
                    Some(bin) => About::Thing(bin.id.clone()),
                    None => return,
                }
            }
            "dock" if rest.starts_with("app.") && self.app_here(name) => app_from(From::Dock),
            "app" if self.app_here(name) => app_from(From::Apps),
            "tile" if self.app_here(name) => app_from(From::PhoneHome),
            _ => return,
        };
        // The list of apps stays open below a menu of one of them.
        if head != "app" {
            self.shut();
        }
        self.context = Some(Context {
            about,
            x,
            y,
            from: id.filter(|id| !id.is_empty()),
        });
        self.keyboard(Some("panel".into()));
    }

    pub(crate) fn context_items(&self, context: &Context) -> Vec<Cell> {
        let mut items = Items(Vec::new());
        match &context.about {
            About::Selection => {
                items.add(
                    "open",
                    format!(
                        say!("home-desk.open_selected_items"),
                        selected = self.selected.len()
                    ),
                );
                items.line();
                items.add("clear", say!("home-desk.deselect_all"));
            }
            About::Desktop if self.phone() => {
                items.add("edit-home", say!("home-desk.edit_home_screen"));
                items.add("wallpaper", say!("home-desk.change_wallpaper"));
            }
            About::Desktop => {
                let shown = self.places.kept.desktop_icons_visible;
                if shown {
                    items.add("icons", say!("home-desk.hide_desktop_icons"));
                    items.add("arrange", say!("home-desk.auto_arrange_icons"));
                } else {
                    items.add("icons", say!("home-desk.show_desktop_icons"));
                }
                items.line();
                items.add("wallpaper", say!("home-desk.change_wallpaper"));
            }
            About::Thing(id) => self.thing_items(id, &mut items),
            About::App(id, from) => self.app_items(id, *from, &mut items),
        }
        items.done()
    }

    fn thing_items(&self, id: &str, items: &mut Items) {
        let Some(thing) = self.thing(id) else { return };
        let can = |r#use| thing.can.contains(&r#use);
        let bin = is_bin(thing);
        let folder = bin || thing.kind == elastos_home_desk::ThingKind::Folder;
        if can(ThingUse::Open) {
            let label = match (bin, folder) {
                (true, _) => say!("home-desk.open_trash").to_string(),
                (_, true) => format!(say!("home-desk.open_name"), name = theirs(&thing.name)),
                _ => say!("home-desk.open").to_string(),
            };
            items.add("thing-open", label);
            if folder {
                items.add("thing-window", say!("home-desk.open_in_new_window"));
            }
        }
        if bin {
            let full = thing.kind == elastos_home_desk::ThingKind::FullBin;
            if full && can(ThingUse::EmptyBin) {
                items.add("thing-empty", say!("home-desk.empty_trash"));
            }
        } else if can(ThingUse::Reveal) {
            items.add("thing-reveal", say!("home-desk.show_in_library"));
        }
        if !bin {
            items.add("move", say!("home-desk.move"));
        }
        items.line();
        if can(ThingUse::Download) {
            items.add("thing-download", say!("home-desk.download"));
        }
        if can(ThingUse::Properties) {
            items.add("thing-properties", say!("home-desk.properties"));
        }
    }

    fn app_items(&self, id: &str, from: From, items: &mut Items) {
        let windows = self.windows.of(id);
        let phone = self.phone();
        if (from == From::Dock || phone) && !windows.is_empty() {
            for window in &windows {
                let title = theirs(&self.windows.title(window));
                items.add(&format!("window.{}", window.id), title);
            }
            items.line();
        }
        // An open file has its windows to choose from and nothing to start anew.
        if !startable(id) {
            self.group_items(id, items);
            return;
        }
        let title = theirs(&self.app_title(id));
        let more = self.new_windows(id) && (!windows.is_empty() || (from == From::Dock && !phone));
        if more {
            items.add("new-window", say!("home-desk.new_window"));
        } else {
            let label = if id == "browser" && !windows.is_empty() {
                format!(say!("home-desk.show_title"), title = title)
            } else {
                format!(say!("home-desk.open_title"), title = title)
            };
            items.add("open", label);
        }
        // The way to Home's own page that does not lead through the app.
        if id == "system" {
            items.add("passkeys", say!("home-desk.passkeys_and_recovery"));
        }
        if phone {
            if self.facts.as_ref().is_some_and(|facts| {
                let dock = self.places.phone_dock(facts);
                dock.iter().any(|other| other == id)
            }) {
                items.add("phone-dock-off", say!("home-desk.remove_from_dock"));
            } else if self.phone_dock_has_room() {
                items.add("phone-dock-on", say!("home-desk.add_to_dock"));
            }
            self.group_items(id, items);
            items.line();
            let (_, now) = self.phone_place(id);
            if self.phone_step(now, -1).is_some() {
                items.add("phone-before", say!("home-desk.move_earlier"));
            }
            if self.phone_step(now, 1).is_some() {
                items.add("phone-after", say!("home-desk.move_later"));
            }
            // With an app open the Dock can come up over it.
            if !self.home_covered() {
                items.add("edit-home", say!("home-desk.edit_home_screen"));
            }
            return;
        }
        if from == From::Desktop {
            items.add("rename", say!("home-desk.rename"));
            items.add("move", say!("home-desk.move"));
        }
        if from == From::Desktop || from == From::Apps {
            if self.places.on_desktop(id) {
                items.add("icon-off", say!("home-desk.remove_from_desktop"));
            } else {
                items.add("icon-on", say!("home-desk.add_to_desktop"));
            }
        }
        if self.places.pinned(id) {
            if from == From::Dock {
                items.add("move-pin", say!("home-desk.move"));
            }
            items.add("unpin", say!("home-desk.remove_from_dock"));
        } else {
            items.add("pin", say!("home-desk.keep_in_dock"));
        }
        self.group_items(id, items);
    }

    fn group_items(&self, id: &str, items: &mut Items) {
        if !self.windows.of(id).is_empty() {
            items.line();
            items.add("all", say!("home-desk.show_all_windows"));
            items.add("none", say!("home-desk.hide_all_windows"));
            items.add("close-all", say!("home-desk.close_all_windows"));
        }
    }

    fn phone_dock_has_room(&self) -> bool {
        let facts = self.facts.as_ref();
        facts.is_some_and(|facts| self.places.phone_dock(facts).len() < PHONE_DOCK)
    }

    /// Whether a menu may offer one more window of this app.
    pub(crate) fn new_windows(&self, id: &str) -> bool {
        if id == "browser" || id == ASSISTANT {
            return false;
        }
        let facts = self.facts.as_ref();
        let app = facts.and_then(|facts| app(facts, id));
        app.is_some_and(|app| matches!(app.windows, Windows::Reused | Windows::Many))
    }

    pub(crate) fn menu_act(&mut self, context: &Context, act: &str) {
        let area = self.area();
        match act {
            "clear" => self.selected.clear(),
            "edit-home" => self.phone_editing = true,
            "wallpaper" => {
                self.open_settings(SettingsPage::Personalization);
            }
            "icons" => {
                let shown = self.places.kept.desktop_icons_visible;
                self.places.show_icons(!shown);
                self.selected.clear();
            }
            "arrange" => {
                if let Some(facts) = &self.facts {
                    self.places.arrange(facts, area);
                }
            }
            _ => match &context.about {
                About::Selection if act == "open" => {
                    self.shut();
                    self.open_selected();
                }
                About::Thing(id) => {
                    let r#use = match act {
                        "thing-open" | "thing-window" => ThingUse::Open,
                        "thing-empty" => ThingUse::EmptyBin,
                        "thing-reveal" => ThingUse::Reveal,
                        "thing-download" => ThingUse::Download,
                        "thing-properties" => ThingUse::Properties,
                        "move" => return self.hold_icon(&thing_entry(id)),
                        _ => return,
                    };
                    self.use_thing(id, r#use, act == "thing-window");
                }
                About::App(id, _) => self.app_act(id, act),
                _ => {}
            },
        }
    }

    fn app_act(&mut self, id: &str, act: &str) {
        let area = self.area();
        let facts = self.facts.clone().unwrap_or_default();
        match act {
            "open" | "new-window" => {
                self.shut();
                self.open_app(id, act == "new-window");
            }
            "passkeys" => {
                self.shut();
                self.open_settings(SettingsPage::Passkeys);
            }
            "rename" => self.start_editing(id),
            "move" => self.hold_icon(id),
            "move-pin" => self.hold_pin(id),
            "phone-before" => self.step_tile(id, -1),
            "phone-after" => self.step_tile(id, 1),
            "icon-off" => {
                self.places.hide_icon(id);
                self.selected.retain(|entry| entry != id);
            }
            "icon-on" => self.places.show_icon(id, None, &facts, area),
            "pin" => self.places.pin(id, usize::MAX, &facts),
            "unpin" => self.places.unpin(id),
            "phone-dock-on" => {
                let per_page = self.per_page();
                self.places
                    .move_to_phone_dock(id, PHONE_DOCK, per_page, &facts);
            }
            "phone-dock-off" => {
                let per_page = self.per_page();
                let last = self.places.phone_pages(&facts, per_page).len() - 1;
                self.places
                    .move_tile(id, last, usize::MAX, per_page, &facts);
            }
            "all" => {
                if self.windows.bring_all(id) {
                    self.follow_focus();
                }
            }
            "none" => {
                let ids: Vec<_> = self.windows.of(id).iter().map(|w| w.id.clone()).collect();
                for id in ids {
                    self.windows.hide(&id, area);
                }
                self.follow_focus();
            }
            "close-all" => {
                let ids: Vec<_> = self.windows.of(id).iter().map(|w| w.id.clone()).collect();
                for id in ids {
                    self.press_close(&id);
                }
            }
            _ => {
                if let Some(window) = act.strip_prefix("window.") {
                    self.shut();
                    self.show_window(window);
                }
            }
        }
    }

    // -- the app in front ----------------------------------------------------

    /// What the app declares, and what every window has.
    pub(crate) fn app_menus(&self, window: &str) -> Vec<AppMenu> {
        let Some(window) = self.windows.get(window) else {
            return Vec::new();
        };
        let item = |label: &str, command: &str| AppMenuItem {
            label: label.into(),
            command: command.into(),
            enabled: true,
        };
        let line = || AppMenuItem {
            label: String::new(),
            command: String::new(),
            enabled: false,
        };
        let new = item(say!("home-desk.new_window"), NEW_WINDOW);
        let own = self.menus.get(&window.id).cloned().unwrap_or_default();
        let facts = self.facts.as_ref();
        let policy = facts
            .and_then(|facts| app(facts, &window.app))
            .map_or(Windows::Many, |app| app.windows);
        let mut menus: Vec<AppMenu> = own
            .into_iter()
            .map(|mut menu| {
                // Home offers it itself where it makes sense.
                if policy != Windows::Many {
                    menu.items.retain(|item| item.command != NEW_WINDOW);
                }
                menu
            })
            .filter(|menu| menu.items.iter().any(|item| !item.command.is_empty()))
            .collect();
        if menus.is_empty() {
            let mut items = Vec::new();
            if self.new_windows(&window.app) {
                items.extend([new, line()]);
            }
            items.push(item(say!("home-desk.close_window"), CLOSE_WINDOW));
            menus.push(AppMenu {
                title: say!("home-desk.file").into(),
                items,
            });
        } else if policy == Windows::Reused {
            match menus.iter_mut().find(|menu| menu.title == "File") {
                Some(file) => {
                    file.items.splice(0..0, [new, line()]);
                }
                None => menus.insert(
                    0,
                    AppMenu {
                        title: say!("home-desk.file").into(),
                        items: vec![new],
                    },
                ),
            }
        }
        // A focused app frame receives the shortcuts itself.
        if !self.phone() && menus.len() <= elastos_home_desk::MAX_MENUS {
            menus.push(AppMenu {
                title: say!("home-desk.window").into(),
                items: self.window_items(window),
            });
        }
        menus
    }

    fn window_items(&self, window: &crate::windows::Win) -> Vec<AppMenuItem> {
        let item = |label: &str, what: &str, enabled| AppMenuItem {
            label: label.into(),
            command: format!("{WINDOW}{what}"),
            enabled,
        };
        if window.placed == Placed::FullScreen {
            return vec![item(
                say!("home-desk.exit_full_screen"),
                "full-screen",
                true,
            )];
        }
        let line = || AppMenuItem {
            label: String::new(),
            command: String::new(),
            enabled: false,
        };
        let fill = if window.placed == Placed::Maximized {
            say!("home-desk.put_back")
        } else {
            say!("home-desk.fill_the_desktop")
        };
        let mut items = vec![
            item(say!("home-desk.minimize"), "minimize", true),
            item(say!("home-desk.full_screen"), "full-screen", true),
            line(),
            item(fill, "fill", true),
            item(
                say!("home-desk.left_half"),
                "left",
                window.placed != Placed::Left,
            ),
            item(
                say!("home-desk.right_half"),
                "right",
                window.placed != Placed::Right,
            ),
            item(say!("home-desk.move"), "move", true),
            item(say!("home-desk.resize"), "resize", true),
            line(),
        ];
        // As many as a menu holds. The others are in Overview.
        let desktops = self.windows.ring().into_iter();
        let desktops = desktops
            .filter(|space| crate::windows::Windows::is_desktop(space) && *space != window.desktop);
        for space in desktops.take(elastos_home_desk::MAX_MENU_ITEMS - items.len() - 1) {
            let label = format!(
                say!("home-desk.move_to_space"),
                space = self.space_name(&space)
            );
            items.push(AppMenuItem {
                label,
                command: format!("{MOVE_TO}{space}"),
                enabled: true,
            });
        }
        items.push(AppMenuItem {
            label: say!("home-desk.move_to_new_desktop").into(),
            command: format!("{MOVE_TO}new"),
            enabled: true,
        });
        items
    }

    pub(crate) fn window_act(&mut self, id: &str, command: &str) {
        let area = self.area();
        let Some(window) = self.windows.get(id) else {
            return;
        };
        let title = theirs(&self.windows.title(window));
        if let Some(space) = command.strip_prefix(MOVE_TO) {
            let space = if space == "new" {
                self.windows.add_desktop(self.screen.now_ms)
            } else {
                space.to_string()
            };
            if self.windows.put_on(id, &space, area) {
                self.say = format!(
                    say!("home-desk.title_is_on_space"),
                    title = title,
                    space = self.space_name(&space)
                );
                self.follow_focus();
            }
            return;
        }
        match command.strip_prefix(WINDOW).unwrap_or("") {
            "minimize" => {
                self.windows.put_away(id, area);
                self.say = format!(say!("home-desk.title_minimized"), title = title);
                self.follow_focus();
            }
            "full-screen" => {
                self.windows.full(id, area);
                self.follow_focus();
            }
            "fill" => {
                self.windows.maximize(id, area);
            }
            "left" => {
                self.windows.put(id, Placed::Left, area);
                self.say = format!(say!("home-desk.title_fills_the_left_half"), title = title);
            }
            "right" => {
                self.windows.put(id, Placed::Right, area);
                self.say = format!(say!("home-desk.title_fills_the_right_half"), title = title);
            }
            "move" => self.hold_window(id, false),
            "resize" => self.hold_window(id, true),
            _ => {}
        }
    }

    /// The name of a space in a sentence. That of a window is its own.
    pub(crate) fn space_name(&self, space: &str) -> String {
        let name = self.windows.space_name(space);
        if self.windows.get(space).is_some() {
            theirs(&name)
        } else if space == DESKTOP || crate::windows::Windows::is_desktop(space) {
            name
        } else {
            theirs(&self.app_title(ASSISTANT))
        }
    }

    // -- arranging a phone without a drag ------------------------------------

    /// The pages of the phone, and where this app is: in the Dock (no page) or
    /// on a page, its place there, and how many there are.
    fn phone_place(&self, id: &str) -> (Vec<Vec<String>>, PhoneSpot) {
        let Some(facts) = &self.facts else {
            return Default::default();
        };
        let pages = self.places.phone_pages(facts, self.per_page());
        let dock = self.places.phone_dock(facts);
        let at = |ids: &[String]| ids.iter().position(|other| other == id);
        let spot = match at(&dock) {
            Some(place) => PhoneSpot {
                page: None,
                at: place,
                of: dock.len(),
                pages: pages.len(),
                before: 0,
            },
            None => {
                let page = pages
                    .iter()
                    .position(|page| at(page).is_some())
                    .unwrap_or(0);
                let ids = pages.get(page).map_or(&[][..], Vec::as_slice);
                PhoneSpot {
                    page: Some(page),
                    at: at(ids).unwrap_or(0),
                    of: ids.len(),
                    pages: pages.len(),
                    before: page.checked_sub(1).map_or(0, |page| pages[page].len()),
                }
            }
        };
        (pages, spot)
    }

    /// One place earlier or later: in the Dock, or in the pages one after the
    /// other. Past the last page a new one begins, as when a tile is dragged
    /// to the edge.
    fn phone_step(&self, now: PhoneSpot, by: isize) -> Option<(Option<usize>, usize)> {
        let to = now.at as isize + by;
        if (0..now.of as isize).contains(&to) {
            return Some((now.page, to as usize));
        }
        let page = now.page?;
        if by < 0 {
            return (page > 0).then(|| (Some(page - 1), now.before.saturating_sub(1)));
        }
        (page + 1 < now.pages || now.of > 1).then_some((Some(page + 1), 0))
    }

    fn step_tile(&mut self, id: &str, by: isize) {
        let (_, now) = self.phone_place(id);
        let (Some((page, at)), Some(facts)) = (self.phone_step(now, by), self.facts.clone()) else {
            return;
        };
        let per_page = self.per_page();
        match page {
            None => {
                self.places.move_to_phone_dock(id, at, per_page, &facts);
            }
            Some(page) => {
                self.places.move_tile(id, page, at, per_page, &facts);
                self.phone_page = page;
            }
        }
        let (_, now) = self.phone_place(id);
        let title = theirs(&self.app_title(id));
        let (at, of) = (now.at + 1, now.of);
        self.say = match now.page {
            None => format!(
                say!("home-desk.title_is_number_at_of_of_in_the_dock"),
                title = title,
                at = at,
                of = of
            ),
            Some(page) => format!(
                say!("home-desk.title_is_number_at_of_of_on_page_page"),
                title = title,
                at = at,
                of = of,
                page = page + 1
            ),
        };
    }

    pub(crate) fn press_status(&mut self, what: &str) {
        use elastos_home_desk::{Accent, Theme};
        let Some(facts) = &self.facts else { return };
        let look = facts.look.clone();
        match what {
            "auto" => self.look(LookChange::Theme(Theme::Auto)),
            "light" => self.look(LookChange::Theme(Theme::Light)),
            "dark" => self.look(LookChange::Theme(Theme::Dark)),
            "focus" => self.look(LookChange::Focus(!look.focus)),
            "sounds" => self.look(LookChange::Sounds(!look.sounds)),
            "dock" => self.look(LookChange::DockAutoHide(!look.dock_auto_hide)),
            "icons" => {
                let shown = self.places.kept.desktop_icons_visible;
                self.places.show_icons(!shown);
            }
            "search" => {
                self.shut();
                self.show(crate::desk::Open::Search);
            }
            "overview" => {
                self.shut();
                self.show(crate::desk::Open::Overview);
            }
            "system" => {
                self.shut();
                self.open_app("system", false);
            }
            "home" => {
                self.shut();
                self.open_settings(SettingsPage::Home);
            }
            "inbox" => {
                self.shut();
                self.show_inbox();
            }
            // What waits for Wallet is answered there.
            "approvals" => {
                let wallet = facts.wallet_waits > 0;
                self.shut();
                if wallet {
                    self.show_wallet();
                } else {
                    self.show_inbox();
                }
            }
            "wallet" => {
                self.shut();
                self.show_wallet();
            }
            other => {
                let Some(name) = other.strip_prefix("accent.") else {
                    return;
                };
                let known = Accent::ALL.iter().find(|(_, known)| *known == name);
                if let Some((accent, _)) = known {
                    self.accent_open = *accent == Accent::Custom;
                    self.look(LookChange::Accent(*accent));
                }
            }
        }
    }

    /// Whether this icon is a file or folder, for its picture.
    pub(crate) fn is_thing(entry: &str) -> bool {
        entry.starts_with(&thing_entry(""))
    }

    pub(crate) fn full_screen(&self) -> bool {
        self.windows
            .get(self.windows.space())
            .is_some_and(|window| window.placed == Placed::FullScreen)
    }
}
