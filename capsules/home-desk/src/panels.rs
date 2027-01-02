//! What opens over the desktop: menus, the list of apps, search, settings of
//! the desktop, news, and the small cards.
use crate::desk::{Desk, Open, APPS};
use crate::letters::in_order;
use crate::news::badge;
use crate::places::{app, desktop_things, startable, thing_entry, ASSISTANT};
use crate::scene::{button, named, rows, short, text, theirs};
use crate::windows::{app_icon, ROOM};
use elastos_home_desk::{
    Accent, AppFact, Cell, CellKind, Facts, Field, Icon, IconName, Linked, Panel, PanelKind, Part,
    Point, Shape, Theme, ThingKind, Update,
};

pub(crate) fn part(label: &str, shape: Shape, cells: Vec<Cell>) -> Part {
    Part {
        label: label.into(),
        shape,
        cells,
    }
}

fn line() -> Cell {
    Cell {
        kind: CellKind::Line,
        ..Cell::default()
    }
}

fn switch(id: &str, label: &str, on: bool) -> Cell {
    Cell {
        kind: CellKind::Switch,
        on,
        ..button(id, label)
    }
}

pub(crate) fn panel(kind: PanelKind, id: &str, label: &str, near: Option<&str>) -> Panel {
    Panel {
        id: id.into(),
        kind,
        label: label.into(),
        near: near.map(String::from),
        at: None,
        modal: false,
        field: None,
        parts: Vec::new(),
        chosen: None,
    }
}

impl Desk {
    pub(crate) fn panels(&self, facts: &Facts) -> Vec<Panel> {
        let mut panels = Vec::new();
        if self.first.asks {
            panels.push(self.first_card());
        }
        match &self.open {
            Open::Nothing => {}
            Open::HomeMenu => panels.push(self.home_menu(facts)),
            Open::AppMenu(at) => {
                let (label, cells) = self.menu_cells(*at);
                let near = format!("bar.menu.{at}");
                panels.push(Panel {
                    parts: vec![rows("", cells)],
                    ..panel(PanelKind::Menu, "app-menu", &label, Some(&near))
                });
            }
            Open::Apps => panels.push(self.apps_panel()),
            Open::Search => panels.push(self.search_panel()),
            Open::Switcher { order, at } => {
                let cell = |(place, id): (usize, &String)| {
                    let window = self.windows.get(id);
                    Cell {
                        icon: window.map(|window| app_icon(&window.app)),
                        detail: if window.is_some_and(|window| window.away) {
                            say!("home-desk.put_away").into()
                        } else {
                            String::new()
                        },
                        on: place == *at,
                        ..button(
                            &format!("window.{id}"),
                            &window.map_or(String::new(), |w| theirs(&self.windows.title(w))),
                        )
                    }
                };
                let cells = order.iter().enumerate().map(cell).collect();
                panels.push(Panel {
                    parts: vec![part("", Shape::Line, cells)],
                    chosen: order.get(*at).map(|id| format!("window.{id}")),
                    ..panel(
                        PanelKind::Switcher,
                        "switcher",
                        say!("home-desk.windows"),
                        None,
                    )
                });
            }
            Open::Overview => {
                let none = self.windows.in_space(&self.looked).is_empty();
                let windows = self.windows.all().iter();
                let away: Vec<_> = windows
                    .rev()
                    .filter(|window| window.away)
                    .map(|window| Cell {
                        icon: Some(app_icon(&window.app)),
                        ..button(
                            &format!("window.{}", window.id),
                            &theirs(&self.windows.title(window)),
                        )
                    })
                    .collect();
                let mut parts = vec![part(
                    say!("home-desk.spaces"),
                    Shape::Spaces,
                    self.space_cells(),
                )];
                if none && self.looked == ROOM {
                    let name = self.space_name(ROOM);
                    let tip = say!("home-desk.click_the_space_above_or_press_enter_to_open");
                    parts.push(rows("", vec![text(&name, tip)]));
                } else if none {
                    let words = format!(
                        say!("home-desk.no_windows_on_looked"),
                        looked = self.space_name(&self.looked)
                    );
                    let tip = if self.phone() {
                        say!("home-desk.tap_for_a_new_desktop_or_tap_a_space_above_to")
                    } else {
                        say!("home-desk.drag_a_window_onto_the_spaces_bar_to_make_a")
                    };
                    parts.push(rows("", vec![text(&words, tip)]));
                }
                if !away.is_empty() {
                    parts.push(part(say!("home-desk.put_away"), Shape::Line, away));
                }
                panels.push(Panel {
                    parts,
                    chosen: self.picked_window(),
                    ..panel(
                        PanelKind::Overview,
                        "overview",
                        say!("home-desk.overview"),
                        None,
                    )
                });
            }
            Open::History => panels.push(self.history_panel()),
            Open::Status => panels.push(self.status_panel(facts)),
            Open::About => panels.push(self.about_card(facts)),
            Open::Shortcuts => panels.push(shortcuts_card()),
            Open::Peek => panels.extend(self.peek_card(facts)),
        }
        if let Some(context) = &self.context {
            let items = self.context_items(context);
            if !items.is_empty() {
                // Beside the point, or beside its element when a key asked for it.
                let at = (context.x != 0 || context.y != 0).then_some(Point {
                    x: context.x,
                    y: context.y,
                });
                panels.push(Panel {
                    at,
                    parts: vec![rows("", items)],
                    ..panel(
                        PanelKind::Menu,
                        "context",
                        say!("home-desk.actions"),
                        context.from.as_deref(),
                    )
                });
            }
        }
        panels
    }

    fn home_menu(&self, facts: &Facts) -> Panel {
        let item = |id: &str, label: &str, icon| Cell {
            icon: named(icon),
            ..button(id, label)
        };
        let name = if facts.person.is_empty() {
            "you".to_string()
        } else {
            theirs(&short(&facts.person, 200))
        };
        let mut items = vec![
            Cell {
                kind: CellKind::Heading,
                icon: (!facts.person.is_empty()).then_some(Icon::Named(IconName::Person)),
                label: name,
                detail: say!("home-desk.signed_in_as").into(),
                ..Cell::default()
            },
            item(
                "home.about",
                say!("home-desk.about_elastos"),
                IconName::Info,
            ),
        ];
        if app(facts, "system").is_some() {
            items.push(item(
                "home.settings",
                say!("home-desk.system_settings"),
                IconName::Settings,
            ));
        }
        if app(facts, "marketplace").is_some() {
            items.push(item(
                "home.market",
                say!("home-desk.marketplace"),
                IconName::Market,
            ));
        }
        items.extend([
            line(),
            item(
                "home.desktop",
                say!("home-desk.show_desktop"),
                IconName::Desktop,
            ),
            Cell {
                keys: "⌘ /".into(),
                ..item(
                    "home.shortcuts",
                    say!("home-desk.shortcuts"),
                    IconName::Keyboard,
                )
            },
            line(),
            item("home.keys", say!("home-desk.home_keys"), IconName::Key),
            item("home.lock", say!("home-desk.lock_screen"), IconName::Lock),
            item("home.leave", say!("home-desk.sign_out"), IconName::Leave),
        ]);
        Panel {
            parts: vec![rows("", items)],
            ..panel(PanelKind::Menu, "home-menu", "ElastOS", Some("bar.home"))
        }
    }

    // -- apps ----------------------------------------------------------------

    /// The apps of the list: what runs, what was used last, the others, and
    /// things of the Library. Without words to look for, what stands in the
    /// Dock is left out, since it stands right below.
    pub(crate) fn listed_apps(&self) -> Vec<&AppFact> {
        let Some(facts) = &self.facts else {
            return Vec::new();
        };
        let anything = self.typed.trim().is_empty();
        let fits = |app: &&AppFact| {
            if !startable(&app.id) {
                return false;
            }
            if anything {
                return app.id != ASSISTANT && !self.places.pinned(&app.id);
            }
            self.fits_app(app)
        };
        let mut apps: Vec<_> = facts.apps.iter().filter(fits).collect();
        let recent = |id: &str| {
            let at = self.recent.iter().position(|other| other == id);
            at.unwrap_or(usize::MAX)
        };
        let running = |id: &str| {
            let windows = self.windows.all().iter().rev();
            let at = windows.clone().position(|window| window.app == id);
            at.unwrap_or(usize::MAX)
        };
        apps.sort_by_cached_key(|app| {
            let runs = running(&app.id);
            (runs, recent(&app.id), app.item, in_order(&app.title))
        });
        apps
    }

    fn apps_panel(&self) -> Panel {
        let apps = self.listed_apps();
        let cell = |(at, app): (usize, &&AppFact)| Cell {
            icon: Some(app_icon(&app.id)),
            detail: theirs(&short(&app.about, 1_000)),
            on: at == self.chosen,
            drags: true,
            ..button(&format!("app.{}", app.id), &theirs(&short(&app.title, 200)))
        };
        let cells: Vec<_> = apps.iter().enumerate().map(cell).collect();
        let shape = if self.apps_as_list {
            Shape::Rows
        } else {
            Shape::Grid
        };
        let (label, icon) = if self.apps_as_list {
            (say!("home-desk.show_as_a_grid"), IconName::Grid)
        } else {
            (say!("home-desk.show_as_a_list"), IconName::List)
        };
        let view = Cell {
            icon: named(icon),
            ..button("apps.view", label)
        };
        let mut parts = vec![part(say!("home-desk.apps"), Shape::Line, vec![view])];
        if cells.is_empty() {
            let words = if self.typed.trim().is_empty() {
                say!("home-desk.all_your_apps_stand_in_the_dock")
            } else {
                say!("home-desk.no_app_has_this_name")
            };
            parts.push(rows("", vec![text(words, "")]));
        } else {
            parts.push(part("", shape, cells));
        }
        Panel {
            field: Some(Field {
                id: APPS.into(),
                label: say!("home-desk.search_apps").into(),
                text: self.typed.clone(),
            }),
            parts,
            chosen: self.chosen_id(),
            ..panel(
                PanelKind::Apps,
                "apps",
                say!("home-desk.apps"),
                Some("dock.apps"),
            )
        }
    }

    // -- under the clock -----------------------------------------------------

    fn history_panel(&self) -> Panel {
        let mut today = Vec::new();
        let mut earlier = Vec::new();
        // No time is known of these: they stand first, under no day.
        let mut undated = Vec::new();
        for item in self.news.items() {
            let cell = Cell {
                detail: short(&item.text, 1_000),
                at_ms: (item.at_ms > 0).then_some(item.at_ms),
                ..button(&format!("news.{}", item.id), &short(&item.title, 200))
            };
            if item.at_ms == 0 {
                undated.push(cell);
            } else if item.at_ms >= self.screen.today_ms {
                today.push(cell);
            } else {
                earlier.push(cell);
            }
        }
        let mut parts = vec![part("", Shape::Calendar, Vec::new())];
        if self.news.items().is_empty() {
            parts.push(rows(
                say!("home-desk.notifications"),
                vec![text(say!("home-desk.no_recent_notifications"), "")],
            ));
        } else {
            let clear = button("news.clear", say!("home-desk.clear"));
            parts.push(part(
                say!("home-desk.notifications"),
                Shape::Line,
                vec![clear],
            ));
        }
        if !undated.is_empty() {
            parts.push(rows("", undated));
        }
        for (label, cells) in [
            (say!("home-desk.today"), today),
            (say!("home-desk.earlier"), earlier),
        ] {
            if !cells.is_empty() {
                parts.push(rows(label, cells));
            }
        }
        Panel {
            parts,
            ..panel(
                PanelKind::History,
                "history",
                say!("home-desk.notifications"),
                Some("bar.clock"),
            )
        }
    }

    // -- settings of the desktop ---------------------------------------------

    fn status_panel(&self, facts: &Facts) -> Panel {
        let look = &facts.look;
        let mut parts = Vec::new();
        let open = |id: &str, label: &str, detail: &str| Cell {
            detail: detail.into(),
            ..button(id, label)
        };
        let waiting = |count: u32, none: &str| match badge(count as usize) {
            waits if waits.is_empty() => none.to_string(),
            waits => format!(say!("home-desk.waits_pending"), waits = waits),
        };
        if self.phone() {
            let mut quick = vec![open("status.search", say!("home-desk.search"), "")];
            if app(facts, "inbox").is_some() {
                let waits = if facts.attention > 0 {
                    facts.attention
                } else {
                    facts.unread
                };
                quick.push(open(
                    "status.inbox",
                    say!("home-desk.inbox"),
                    &waiting(waits, say!("home-desk.open")),
                ));
            }
            if app(facts, "wallet").is_some() {
                let waits = waiting(facts.wallet_waits, say!("home-desk.open"));
                quick.push(open("status.wallet", say!("home-desk.wallet"), &waits));
            }
            parts.push(rows(say!("home-desk.quick_open"), quick));
        }
        let theme = |id: &str, label: &str, theme: Theme| Cell {
            kind: CellKind::Choice,
            on: look.theme == theme,
            ..button(id, label)
        };
        parts.push(part(
            say!("home-desk.appearance"),
            Shape::Segments,
            vec![
                theme("status.auto", say!("home-desk.auto"), Theme::Auto),
                theme("status.light", say!("home-desk.light"), Theme::Light),
                theme("status.dark", say!("home-desk.dark"), Theme::Dark),
            ],
        ));
        let accent = |(accent, id)| Cell {
            kind: CellKind::Choice,
            on: look.accent == accent,
            detail: if accent == Accent::Custom {
                look.accent_custom.clone()
            } else {
                String::new()
            },
            ..button(&format!("status.accent.{id}"), accent_name(accent))
        };
        let accents = Accent::ALL.into_iter().map(accent).collect();
        parts.push(part(say!("home-desk.accent"), Shape::Dots, accents));
        let mut attention = vec![switch("status.focus", say!("home-desk.focus"), look.focus)];
        if app(facts, "inbox").is_some() {
            let waits = waiting(facts.approvals, say!("home-desk.none"));
            attention.push(open(
                "status.approvals",
                say!("home-desk.approvals"),
                &waits,
            ));
        }
        parts.push(rows(say!("home-desk.attention"), attention));
        let linked = match facts.linked {
            Linked::Yes => Some(say!("home-desk.in_reach")),
            Linked::No => Some(say!("home-desk.out_of_reach")),
            Linked::Off => Some(say!("home-desk.not_in_use")),
            Linked::Unknown => None,
        };
        if let Some(linked) = linked {
            let homes = text(say!("home-desk.other_homes"), linked);
            parts.push(rows(say!("home-desk.nearby"), vec![homes]));
        }
        let mut display = vec![switch(
            "status.sounds",
            say!("home-desk.sounds"),
            look.sounds,
        )];
        if !self.phone() {
            display.extend([
                switch(
                    "status.dock",
                    say!("home-desk.hide_the_dock"),
                    look.dock_auto_hide,
                ),
                switch(
                    "status.icons",
                    say!("home-desk.desktop_icons"),
                    self.places.kept.desktop_icons_visible,
                ),
                open("status.overview", say!("home-desk.overview"), ""),
            ]);
        }
        parts.push(rows(say!("home-desk.display"), display));
        let name = if facts.person.is_empty() {
            say!("home-desk.no_name_yet").to_string()
        } else {
            theirs(&short(&facts.person, 200))
        };
        let mut session = vec![text(say!("home-desk.signed_in_as"), &name)];
        if app(facts, "system").is_some() {
            session.push(open(
                "status.home",
                say!("home-desk.this_home"),
                say!("home-desk.about"),
            ));
            session.push(open(
                "status.system",
                say!("home-desk.system"),
                say!("home-desk.open"),
            ));
        }
        parts.push(rows(say!("home-desk.session"), session));
        Panel {
            field: (self.accent_open || look.accent == Accent::Custom).then(|| Field {
                id: "status.accent-hex".into(),
                label: say!("home-desk.own_accent_colour_such_as_4f7fff").into(),
                text: look.accent_custom.clone(),
            }),
            parts,
            ..panel(
                PanelKind::Status,
                "status",
                say!("home-desk.status"),
                Some("bar.status"),
            )
        }
    }

    // -- cards ---------------------------------------------------------------

    fn about_card(&self, facts: &Facts) -> Panel {
        let mut facts_of = vec![Cell {
            kind: CellKind::Heading,
            label: "ElastOS".into(),
            icon: named(IconName::Home),
            ..Cell::default()
        }];
        if !facts.version.is_empty() {
            let version = theirs(&short(&facts.version, 80));
            facts_of.push(text(
                &format!(say!("home-desk.version_version"), version = version),
                "",
            ));
        }
        if !facts.person.is_empty() {
            let name = theirs(&short(&facts.person, 200));
            facts_of.push(text(
                &format!(say!("home-desk.signed_in_as_name"), name = name),
                "",
            ));
        }
        match facts.update {
            Update::Available => facts_of.push(text(say!("home-desk.an_update_is_ready"), "")),
            Update::Current => facts_of.push(text(say!("home-desk.up_to_date"), "")),
            Update::Unknown if !facts.update_says.is_empty() => {
                facts_of.push(text(&facts.update_says, ""));
            }
            Update::Unknown => {}
        }
        let mut parts = vec![rows("", facts_of)];
        if app(facts, "system").is_some() {
            parts.push(part(
                "",
                Shape::Line,
                vec![
                    button("home.more", say!("home-desk.more_info")),
                    button("home.update", say!("home-desk.software_update")),
                ],
            ));
        }
        Panel {
            modal: true,
            parts,
            ..panel(
                PanelKind::Card,
                "about",
                say!("home-desk.about_elastos"),
                Some("bar.home"),
            )
        }
    }

    fn peek_card(&self, facts: &Facts) -> Option<Panel> {
        let entry = self.selected.last()?;
        let label = theirs(&short(&self.entry_label(entry), 200));
        let (icon, detail) = if Self::is_thing(entry) {
            let mut things = desktop_things(facts);
            let thing = things.find(|thing| thing_entry(&thing.id) == *entry)?;
            match thing.kind {
                ThingKind::Folder => (
                    Icon::Named(IconName::Folder),
                    say!("home-desk.folder").to_string(),
                ),
                _ if !thing.about.is_empty() => (Icon::Named(IconName::File), theirs(&thing.about)),
                _ => (
                    Icon::Named(IconName::File),
                    say!("home-desk.file").to_string(),
                ),
            }
        } else {
            let app = app(facts, entry)?;
            (app_icon(entry), theirs(&short(&app.about, 1_000)))
        };
        let look = Cell {
            kind: CellKind::Heading,
            label: label.clone(),
            detail,
            icon: Some(icon),
            ..Cell::default()
        };
        let open = Cell {
            main: true,
            ..button("peek.open", say!("home-desk.open"))
        };
        Some(Panel {
            modal: true,
            parts: vec![rows("", vec![look]), part("", Shape::Line, vec![open])],
            ..panel(PanelKind::Peek, "peek", &label, None)
        })
    }
}

fn accent_name(accent: Accent) -> &'static str {
    match accent {
        Accent::Blue => say!("home-desk.blue"),
        Accent::Purple => say!("home-desk.purple"),
        Accent::Pink => say!("home-desk.pink"),
        Accent::Red => say!("home-desk.red"),
        Accent::Orange => say!("home-desk.orange"),
        Accent::Yellow => say!("home-desk.yellow"),
        Accent::Green => say!("home-desk.green"),
        Accent::Graphite => say!("home-desk.graphite"),
        Accent::Custom => say!("home-desk.custom"),
    }
}

fn shortcuts_card() -> Panel {
    let keys = [
        // The browser keeps ⌘ W for itself, so it is not named.
        (
            say!("home-desk.from_part_to_part_of_home"),
            say!("home-desk.f6_and_back_shift_f6"),
        ),
        (
            say!("home-desk.search"),
            say!("home-desk.ctrl_space_or_space"),
        ),
        (
            say!("home-desk.peek_on_a_desktop_icon"),
            say!("home-desk.space"),
        ),
        (say!("home-desk.overview"), "F3"),
        (
            say!("home-desk.switch_space"),
            say!("home-desk.ctrl_or_ctrl"),
        ),
        (say!("home-desk.switch_windows"), say!("home-desk.alt_tab")),
        (say!("home-desk.cycle_windows"), say!("home-desk.ctrl")),
        (
            say!("home-desk.minimize_window"),
            say!("home-desk.ctrl_m_m"),
        ),
        (say!("home-desk.snap_window"), say!("home-desk.ctrl_alt")),
        (
            say!("home-desk.larger_smaller"),
            say!("home-desk.ctrl_alt_2"),
        ),
        (
            say!("home-desk.move_or_resize_a_window"),
            say!("home-desk.window_menu_then_the_arrow_keys_and_enter"),
        ),
        (
            say!("home-desk.navigate_desktop"),
            say!("home-desk.arrow_keys_then_enter"),
        ),
        (
            say!("home-desk.app_actions_and_move"),
            say!("home-desk.shift_f10_or_the_menu_key_on_an_icon"),
        ),
        (say!("home-desk.this_list"), say!("home-desk.ctrl_or")),
    ];
    let cell = |(label, keys): (&str, &str)| Cell {
        keys: keys.into(),
        ..text(label, "")
    };
    Panel {
        modal: true,
        parts: vec![rows("", keys.map(cell).to_vec())],
        ..panel(
            PanelKind::Card,
            "shortcuts",
            say!("home-desk.keyboard_shortcuts"),
            Some("bar.home"),
        )
    }
}
