//! The scene: what Home's page draws for the state of now.
use crate::desk::{Desk, Open, Side};
use crate::news::{badge, unread_of, Notice, TOAST_MS};
use crate::places::{app, desktop_things, is_bin, startable, thing_entry, ASSISTANT};
use crate::windows::{app_icon, ROOM};
use elastos_home_desk::{
    Bar, Cell, CellKind, Dock, DockItem, Facts, HomeTile, Icon, IconName, IconSpot, Mini, Part,
    PhoneHome, Rail, RailKind, Rect, Scene, Shape, Space, SpaceKind, ThingKind, Toast,
};

/// Room above the windows of the overview for the row of spaces.
const SPACES_H: i32 = 132;

pub(crate) fn button(id: &str, label: &str) -> Cell {
    Cell {
        id: id.into(),
        label: label.into(),
        enabled: true,
        ..Cell::default()
    }
}

pub(crate) fn text(label: &str, detail: &str) -> Cell {
    Cell {
        kind: CellKind::Text,
        label: label.into(),
        detail: detail.into(),
        ..Cell::default()
    }
}

pub(crate) fn rows(label: &str, cells: Vec<Cell>) -> Part {
    crate::panels::part(label, Shape::Rows, cells)
}

/// A name, a search or another text that is not Home's own. The marks around it
/// tell the page to say it as it is, also when it is spelled like a word of
/// Home (docs/WORDS.md). The page takes them away.
pub(crate) fn theirs(text: &str) -> String {
    let clean: String = text
        .chars()
        .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
        .collect();
    if clean.is_empty() {
        return clean;
    }
    format!("\u{2068}{clean}\u{2069}")
}

pub(crate) fn named(icon: IconName) -> Option<Icon> {
    Some(Icon::Named(icon))
}

/// What a label may have. The page and Home refuse a longer one.
pub(crate) fn short(text: &str, most: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.len() <= most {
        return line;
    }
    let mut end = most - '…'.len_utf8();
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    let cut = &line[..end];
    // A name that was cut keeps the mark at its end.
    let open = cut.matches('\u{2068}').count() > cut.matches('\u{2069}').count();
    format!("{cut}…{}", if open { "\u{2069}" } else { "" })
}

impl Desk {
    pub fn scene(&self) -> Scene {
        let Some(facts) = &self.facts else {
            return Scene {
                turn: self.turn,
                desk: self.area().desk_rules(),
                wishes: self.wishes.clone(),
                ..Scene::default()
            };
        };
        let phone = self.phone();
        let any = self.any_window();
        let covered = self.home_covered();
        Scene {
            // The view writes both: it knows the page that this desktop is for.
            page: String::new(),
            lost: false,
            turn: self.turn,
            desk: self.area().desk_rules(),
            space: self.space(),
            bar: self.bar(facts),
            icons: if phone { Vec::new() } else { self.icons(facts) },
            windows: self.windows.scene(self.whole(), &self.tiles()),
            rails: self.rails(),
            dock: self.dock(facts, covered),
            back: phone && (self.something_to_leave() || self.open != Open::Nothing || any),
            home: phone.then(|| self.phone_home(facts, covered)),
            panels: self.panels(facts),
            icons_note: if facts.reading && !phone {
                say!("home-desk.reading_the_files_on_your_desktop").into()
            } else {
                String::new()
            },
            toast: self
                .news
                .toast
                .as_ref()
                .map(|notice| toast("toast", notice)),
            reminder: self
                .reminder
                .as_ref()
                .map(|notice| toast("reminder", notice)),
            moving: self.moving(),
            keys: self.keys(),
            focus: self.focus.clone(),
            focus_turn: self.focus_turn,
            say: self.say.clone(),
            wishes: self.wishes.clone(),
        }
    }

    fn space(&self) -> Space {
        let ring = self.windows.ring();
        let id = self.windows.space().to_string();
        let at = ring.iter().position(|space| *space == id).unwrap_or(0);
        let beside = |by: usize| {
            let other = ring.get((at + by) % ring.len()).filter(|_| ring.len() > 1);
            other.map_or(String::new(), |space| self.space_name(space))
        };
        Space {
            before: beside(ring.len() - 1),
            next: beside(1),
            kind: self.windows.kind(&id),
            at: at as u32,
            of: ring.len() as u32,
            id,
        }
    }

    // -- the bar -------------------------------------------------------------

    fn bar(&self, facts: &Facts) -> Bar {
        let front = self.windows.focused();
        let room = self.windows.space() == ROOM;
        let title = match front {
            Some(window) => theirs(&self.windows.title(window)),
            None if room => theirs(&self.app_title(ASSISTANT)),
            None => say!("home-desk.home").into(),
        };
        let menus = front.map_or_else(Vec::new, |window| {
            let menus = self.app_menus(&window.id).into_iter().enumerate();
            let title = |(at, menu): (usize, elastos_home_desk::AppMenu)| Cell {
                on: self.open == Open::AppMenu(at),
                ..button(&format!("bar.menu.{at}"), &short(&menu.title, 60))
            };
            menus.map(title).collect()
        });
        let item = |id: &str, label: &str, icon, on: bool| Cell {
            icon: named(icon),
            on,
            ..button(id, label)
        };
        let mut items = Vec::new();
        if app(facts, "wallet").is_some() {
            let waits = facts.wallet_waits;
            items.push(Cell {
                badge: badge(waits as usize),
                detail: waiting(waits),
                ..item(
                    "bar.wallet",
                    say!("home-desk.wallet"),
                    IconName::Wallet,
                    self.wallet.shown,
                )
            });
        }
        if app(facts, "inbox").is_some() {
            let waits = if facts.attention > 0 {
                facts.attention
            } else {
                facts.unread
            };
            items.push(Cell {
                badge: badge(waits as usize),
                detail: waiting(waits),
                ..item(
                    "bar.inbox",
                    say!("home-desk.inbox"),
                    IconName::Inbox,
                    self.inbox.shown,
                )
            });
        }
        let search = self.open == Open::Search;
        items.push(Cell {
            keys: "⌘ Space".into(),
            ..item(
                "bar.search",
                say!("home-desk.search"),
                IconName::Search,
                search,
            )
        });
        let overview = self.open == Open::Overview;
        items.push(Cell {
            keys: "F3".into(),
            ..item(
                "bar.overview",
                say!("home-desk.overview"),
                IconName::Overview,
                overview,
            )
        });
        if !self.phone() {
            items.push(item(
                "bar.fullscreen",
                say!("home-desk.full_screen_2"),
                IconName::FullScreen,
                false,
            ));
        }
        let status = self.open == Open::Status;
        items.push(item(
            "bar.status",
            say!("home-desk.status"),
            IconName::Status,
            status,
        ));
        items.push(Cell {
            kind: CellKind::Clock,
            on: self.open == Open::History,
            ..button("bar.clock", say!("home-desk.notification_history"))
        });
        Bar {
            shown: true,
            title,
            menus,
            home: Cell {
                on: self.open == Open::HomeMenu,
                ..item("bar.home", "ElastOS", IconName::Home, false)
            },
            items,
        }
    }

    // -- the desktop ---------------------------------------------------------

    fn icons(&self, facts: &Facts) -> Vec<IconSpot> {
        if !self.places.kept.desktop_icons_visible {
            return Vec::new();
        }
        let drawn = self.places.drawn(facts, self.area());
        let spot = |entry: String, label: String, icon: Icon| {
            let at = drawn.iter().find(|(other, _)| *other == entry);
            let at = at.map(|(_, spot)| *spot).unwrap_or_default();
            IconSpot {
                label: short(&label, 200),
                icon,
                x: at.x,
                y: at.y,
                selected: self.selected.contains(&entry),
                editing: self.editing.as_ref() == Some(&entry),
                id: format!("icon.{entry}"),
            }
        };
        let apps = facts
            .apps
            .iter()
            .filter(|app| self.places.on_desktop(&app.id));
        let apps = apps.map(|app| spot(app.id.clone(), self.places.label(app), app_icon(&app.id)));
        let things = desktop_things(facts).map(|thing| {
            let icon = if thing.kind == ThingKind::Folder {
                IconName::Folder
            } else {
                IconName::File
            };
            spot(
                thing_entry(&thing.id),
                thing.name.clone(),
                Icon::Named(icon),
            )
        });
        apps.chain(things).collect()
    }

    fn dock(&self, facts: &Facts, covered: bool) -> Dock {
        let phone = self.phone();
        let mut items = Vec::new();
        let plain = |id: &str, label: &str, icon: Icon, active: bool| DockItem {
            id: id.into(),
            label: label.into(),
            says: label.into(),
            icon,
            open: 0,
            active,
            badge: String::new(),
            gap: false,
            drags: false,
        };
        if let Some(assistant) = app(facts, ASSISTANT) {
            items.push(plain(
                "dock.assistant",
                &theirs(&assistant.title),
                Icon::Named(IconName::Assistant),
                self.windows.space() == ROOM,
            ));
        }
        if !phone {
            let open = self.open == Open::Apps;
            items.push(plain(
                "dock.apps",
                say!("home-desk.apps"),
                Icon::Named(IconName::Apps),
                open,
            ));
        }
        let mut row: Vec<(String, bool)> = if phone {
            let dock = self.places.phone_dock(facts).into_iter();
            dock.map(|id| (id, false)).collect()
        } else {
            let pins = self.places.pins(facts).into_iter();
            pins.map(|app| (app.id.clone(), false)).collect()
        };
        if !phone {
            // Apps that run and have no pin stand after a line, the last used first.
            let mut first = !row.is_empty();
            for window in self.windows.all().iter().rev() {
                let known = row.iter().any(|(id, _)| *id == window.app);
                // An app that only opens files may be none of the list.
                let here = app(facts, &window.app).is_some() || !startable(&window.app);
                if !known && here {
                    row.push((window.app.clone(), std::mem::take(&mut first)));
                }
            }
        }
        let front = self.windows.focused().map(|window| window.app.as_str());
        for (id, gap) in row {
            let of = self.windows.of(&id);
            let open = of.len();
            let counts = of
                .iter()
                .filter_map(|window| window.counts.map(|n| n as usize));
            let title = theirs(&self.app_title(&id));
            let active = front == Some(id.as_str());
            let windows = match open {
                0 => String::new(),
                1 => say!("home-desk.1_window").into(),
                many => format!(say!("home-desk.many_windows"), many = many),
            };
            let unread = if id == "chat-room" {
                // Chat reports unread conversations for the whole app, including zero.
                counts.max().unwrap_or_else(|| unread_of(facts, &id))
            } else {
                unread_of(facts, &id) + counts.sum::<usize>()
            };
            let news = if unread > 0 {
                format!(say!("home-desk.unread_new"), unread = unread)
            } else {
                String::new()
            };
            items.push(DockItem {
                says: format!(
                    "{title}.{windows}{news}{}",
                    if active {
                        say!("home-desk.in_front")
                    } else {
                        ""
                    }
                ),
                open: open as u32,
                badge: badge(unread),
                gap,
                drags: true,
                ..plain(&format!("dock.app.{id}"), &title, app_icon(&id), active)
            });
        }
        if let Some(bin) = facts.things.iter().find(|thing| is_bin(thing)) {
            if !phone {
                let full = bin.kind == ThingKind::FullBin;
                let icon = if full {
                    IconName::FullBin
                } else {
                    IconName::Bin
                };
                items.push(DockItem {
                    says: if full {
                        say!("home-desk.trash_contains_items")
                    } else {
                        say!("home-desk.trash_empty")
                    }
                    .into(),
                    gap: true,
                    ..plain(
                        "dock.bin",
                        say!("home-desk.trash"),
                        Icon::Named(icon),
                        false,
                    )
                });
            }
        }
        let hidden = if phone {
            covered
        } else {
            self.full_screen() || (facts.look.dock_auto_hide && self.open != Open::Apps)
        };
        Dock {
            shown: true,
            tucked: hidden && !self.dock_up,
            items,
        }
    }

    fn any_window(&self) -> bool {
        self.windows.all().iter().any(|w| self.windows.visible(w))
    }

    /// Whether an app or the Assistant lies over the start screen of a phone.
    pub(crate) fn home_covered(&self) -> bool {
        self.any_window() || self.windows.space() == ROOM
    }

    fn phone_home(&self, facts: &Facts, covered: bool) -> PhoneHome {
        let (columns, rows) = self.phone_grid();
        let pages = self.places.phone_pages(facts, columns * rows);
        let page = self.phone_page.min(pages.len() - 1);
        let tile = |id: String| HomeTile {
            label: short(&self.app_title(&id), 200),
            icon: app_icon(&id),
            id: format!("tile.{id}"),
        };
        PhoneHome {
            shown: !covered,
            pages: pages
                .into_iter()
                .map(|page| page.into_iter().map(tile).collect())
                .collect(),
            page: page as u32,
            columns: columns as u32,
            rows: rows as u32,
            editing: self.phone_editing,
        }
    }

    /// The places of the windows of this space while all are shown.
    pub(crate) fn tiles(&self) -> Vec<(String, Rect)> {
        if self.open != Open::Overview {
            return Vec::new();
        }
        let shown = self.windows.in_space(&self.looked);
        let whole = self.whole();
        let places = shown.iter().map(|window| whole.unwrap_or(window.place));
        let places: Vec<_> = places.collect();
        let tiles = self.area().tiles(&places, SPACES_H);
        let ids = shown.iter().map(|window| window.id.clone());
        ids.zip(tiles).collect()
    }

    fn whole(&self) -> Option<Rect> {
        let area = self.area();
        let whole = Rect::new(0, 0, area.w.max(1), area.h.max(1));
        self.phone().then_some(whole)
    }

    // -- beside the windows --------------------------------------------------

    fn rails(&self) -> Vec<Rail> {
        let rail = |id: &str, side: &Side, kind, buttons: Vec<Cell>| {
            let app = if id == "room" { ASSISTANT } else { id };
            side.mounted.then(|| Rail {
                id: id.into(),
                app: app.into(),
                title: theirs(&self.app_title(app)),
                kind,
                start: side.start.clone(),
                shown: side.shown,
                buttons,
                note: side.note.clone(),
            })
        };
        let act = |rail: &str, what: &str, label: &str, icon: Option<IconName>| Cell {
            icon: icon.map(Icon::Named),
            ..button(&format!("rail.{rail}.{what}"), label)
        };
        let waits = self.facts.as_ref().map_or(0, |facts| facts.wallet_waits);
        let wallet = vec![
            Cell {
                badge: badge(waits as usize),
                ..act(
                    "wallet",
                    "activity",
                    say!("home-desk.activity"),
                    Some(IconName::Activity),
                )
            },
            act(
                "wallet",
                "settings",
                say!("home-desk.settings"),
                Some(IconName::Settings),
            ),
            Cell {
                on: self.balances_hidden,
                ..act(
                    "wallet",
                    "privacy",
                    if self.balances_hidden {
                        say!("home-desk.show_balances")
                    } else {
                        say!("home-desk.hide_balances")
                    },
                    Some(IconName::Eye),
                )
            },
            act(
                "wallet",
                "window",
                say!("home-desk.open_as_a_window"),
                Some(IconName::Window),
            ),
            act(
                "wallet",
                "close",
                say!("home-desk.close_wallet"),
                Some(IconName::Close),
            ),
        ];
        let inbox = vec![
            act(
                "inbox",
                "refresh",
                say!("home-desk.refresh"),
                Some(IconName::Refresh),
            ),
            act(
                "inbox",
                "window",
                say!("home-desk.open_as_a_window"),
                Some(IconName::Window),
            ),
            act(
                "inbox",
                "close",
                say!("home-desk.close_inbox"),
                Some(IconName::Close),
            ),
        ];
        let room = Side {
            shown: self.windows.space() == ROOM,
            ..self.room.clone()
        };
        let close = Cell {
            icon: named(IconName::Close),
            ..button("room.close", say!("home-desk.back_to_home"))
        };
        [
            rail("wallet", &self.wallet, RailKind::Side, wallet),
            rail("inbox", &self.inbox, RailKind::Side, inbox),
            rail("room", &room, RailKind::Room, vec![close]),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// The items of an app's menu, for its panel.
    pub(crate) fn menu_cells(&self, at: usize) -> (String, Vec<Cell>) {
        let id = self.windows.focused.clone().unwrap_or_default();
        let menus = self.app_menus(&id);
        let Some(menu) = menus.into_iter().nth(at) else {
            return Default::default();
        };
        let cell = |(item_at, item): (usize, elastos_home_desk::AppMenuItem)| {
            if item.command.is_empty() {
                return Cell {
                    kind: CellKind::Line,
                    ..Cell::default()
                };
            }
            Cell {
                enabled: item.enabled,
                ..button(
                    &format!("menu.{at}.{item_at}.{}", item.command),
                    &short(&item.label, 100),
                )
            }
        };
        let cells = menu.items.into_iter().enumerate().map(cell).collect();
        (short(&menu.title, 100), cells)
    }

    /// The row of spaces over the tiles.
    pub(crate) fn space_cells(&self) -> Vec<Cell> {
        let mut cells = Vec::new();
        for space in self.windows.ring() {
            let kind = self.windows.kind(&space);
            let name = self.space_name(&space);
            let windows = self.windows.in_space(&space).into_iter();
            let mini = |window: &crate::windows::Win| Mini {
                app: window.app.clone(),
                place: window.place,
            };
            cells.push(Cell {
                windows: windows.map(mini).collect(),
                on: space == self.looked,
                drags: kind != SpaceKind::Room,
                icon: match kind {
                    SpaceKind::Room => named(IconName::Assistant),
                    SpaceKind::Desktop => named(IconName::Desktop),
                    SpaceKind::Window => self.windows.get(&space).map(|w| app_icon(&w.app)),
                },
                ..button(&format!("space.{space}"), &name)
            });
            if space.starts_with("desk-") {
                cells.push(Cell {
                    icon: named(IconName::Close),
                    ..button(
                        &format!("space-close.{space}"),
                        &format!(say!("home-desk.close_name"), name = name),
                    )
                });
            }
        }
        cells.push(Cell {
            icon: named(IconName::Add),
            ..button("space-add", say!("home-desk.new_desktop"))
        });
        cells
    }
}

fn waiting(count: u32) -> String {
    match count {
        0 => String::new(),
        1 => say!("home-desk.one_waits_for_you").into(),
        many => format!(say!("home-desk.many_wait_for_you"), many = many),
    }
}

fn toast(what: &str, notice: &Notice) -> Toast {
    Toast {
        id: notice.id.clone(),
        title: notice.title.clone(),
        text: notice.text.clone(),
        button: Cell {
            main: true,
            ..button(&format!("{what}.open"), notice.button)
        },
        close: format!("{what}.close"),
        for_ms: TOAST_MS,
    }
}
