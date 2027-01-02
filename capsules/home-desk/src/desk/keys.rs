//! The keys of the desktop, Overview, its settings and what follows a turn.

use super::*;

impl Desk {
    // -- keys ----------------------------------------------------------------

    pub(crate) fn keys(&self) -> Vec<Key> {
        if self.held.is_some() {
            return vec![
                Key::Escape,
                Key::Enter,
                Key::Up,
                Key::Down,
                Key::Left,
                Key::Right,
                Key::SmallUp,
                Key::SmallDown,
                Key::SmallLeft,
                Key::SmallRight,
            ];
        }
        let mut keys = vec![Key::Search, Key::Overview, Key::Shortcuts];
        keys.extend([Key::Switch, Key::SwitchBack]);
        if self.windows.out().count() > 1 {
            keys.push(Key::Cycle);
        }
        if self.windows.ring().len() > 1 {
            keys.extend([Key::SpaceBefore, Key::SpaceNext]);
        }
        if self.windows.focused.is_some() && self.open == Open::Nothing {
            keys.extend([Key::Close, Key::Minimize]);
            if !self.phone() {
                keys.extend([Key::SnapLeft, Key::SnapRight, Key::Grow, Key::Shrink]);
            }
        }
        match &self.open {
            Open::Switcher { .. } => keys.extend([
                Key::SwitchDone,
                Key::Left,
                Key::Right,
                Key::Up,
                Key::Down,
                Key::Enter,
                Key::Escape,
            ]),
            Open::Search | Open::Apps => {
                keys.extend([Key::Up, Key::Down, Key::Enter, Key::Escape]);
                if self.open == Open::Apps && !self.apps_as_list && self.typed.is_empty() {
                    keys.extend([Key::Left, Key::Right]);
                }
            }
            Open::AppMenu(_) => keys.extend([Key::Left, Key::Right, Key::Escape]),
            Open::Nothing => {
                if self.something_to_leave() {
                    keys.push(Key::Escape);
                }
                let desktop = !self.phone()
                    && (self.windows.focused.is_none() || self.at_icons)
                    && self.context.is_none()
                    && self.editing.is_none();
                if desktop && !self.icons_hidden() {
                    keys.extend([Key::Up, Key::Down, Key::Left, Key::Right, Key::All]);
                    if !self.selected.is_empty() {
                        keys.extend([Key::Enter, Key::Peek]);
                    }
                }
            }
            Open::Peek => keys.extend([Key::Peek, Key::Enter, Key::Escape]),
            Open::Overview => keys.extend([
                Key::Up,
                Key::Down,
                Key::Left,
                Key::Right,
                Key::Enter,
                Key::Peek,
                Key::Escape,
            ]),
            _ => keys.push(Key::Escape),
        }
        keys.sort_unstable();
        keys.dedup();
        keys
    }

    pub(super) fn icons_hidden(&self) -> bool {
        let facts = self.facts.as_ref();
        !self.places.kept.desktop_icons_visible
            || facts.is_none_or(|facts| self.places.shown_entries(facts).is_empty())
    }

    pub(crate) fn something_to_leave(&self) -> bool {
        self.context.is_some()
            || self.editing.is_some()
            || self.inbox.shown
            || self.wallet.shown
            || self.phone_editing
            || self.dock_up
            || !self.selected.is_empty()
            || self.first.asks
            || !Windows::is_desktop(self.windows.space())
    }

    pub(super) fn key(&mut self, key: Key) {
        // A key that the scene did not name has another meaning by now.
        if !self.keys().contains(&key) || self.move_held(key) {
            return;
        }
        let area = self.area();
        let front = self.windows.focused.clone();
        match key {
            Key::Search => self.show_search(),
            Key::Overview => self.press_bar("overview", false),
            Key::Shortcuts => {
                let toggle = self.open == Open::Shortcuts;
                self.shut();
                if !toggle {
                    self.show(Open::Shortcuts);
                }
            }
            Key::Close => {
                if let Some(id) = front {
                    self.press_close(&id);
                }
            }
            Key::Minimize => {
                if let Some(id) = front {
                    self.windows.put_away(&id, area);
                    self.follow_focus();
                }
            }
            Key::Cycle => {
                self.windows.cycle();
                self.follow_focus();
            }
            Key::Switch | Key::SwitchBack => self.step_switcher(key == Key::Switch),
            Key::SwitchDone => self.use_switcher(),
            Key::SnapLeft | Key::SnapRight => {
                if let Some(id) = front {
                    let to = if key == Key::SnapLeft {
                        Placed::Left
                    } else {
                        Placed::Right
                    };
                    self.windows.put(&id, to, area);
                }
            }
            Key::Grow => {
                if let Some(id) = front {
                    self.windows.maximize(&id, area);
                }
            }
            Key::Shrink => {
                let Some(id) = front else { return };
                let free = self.windows.get(&id).map(|w| w.placed) == Some(Placed::Free);
                if free {
                    self.windows.put_away(&id, area);
                    self.follow_focus();
                } else if !self.windows.put(&id, Placed::Free, area) {
                    self.windows.put_away(&id, area);
                }
            }
            Key::SpaceBefore | Key::SpaceNext => {
                self.shut();
                self.step_space(key == Key::SpaceNext);
            }
            Key::Peek if self.open == Open::Overview => self.enter_overview(),
            Key::Peek => {
                if self.open == Open::Peek {
                    self.shut_and_return();
                } else if !self.selected.is_empty() {
                    self.show(Open::Peek);
                }
            }
            Key::Escape => self.leave_one(),
            Key::Enter => match self.open {
                Open::Switcher { .. } => self.use_switcher(),
                Open::Peek | Open::Nothing => {
                    self.shut();
                    self.open_main();
                }
                Open::Overview => self.enter_overview(),
                Open::Search => self.enter_in_search(),
                _ => self.press_chosen(),
            },
            Key::Up | Key::Down | Key::Left | Key::Right => self.arrow(key),
            Key::SmallUp | Key::SmallDown | Key::SmallLeft | Key::SmallRight => {}
            Key::All => {
                if let Some(facts) = &self.facts {
                    self.selected = self.places.shown_entries(facts);
                }
            }
        }
    }

    pub(super) fn arrow(&mut self, key: Key) {
        let forward = matches!(key, Key::Down | Key::Right);
        match &self.open {
            Open::Switcher { .. } => self.step_switcher(forward),
            Open::AppMenu(at) => {
                let id = self.windows.focused.clone().unwrap_or_default();
                let count = self.app_menus(&id).len().max(1);
                let step = if forward { 1 } else { count - 1 };
                self.open = Open::AppMenu((at + step) % count);
                self.keyboard(Some("panel".into()));
            }
            Open::Overview => self.step_overview(key),
            Open::Search | Open::Apps => {
                let choices = self.choices();
                let count = choices.len();
                if count == 0 {
                    return;
                }
                if self.open == Open::Search {
                    // Nothing is chosen while only Chat and the Assistant are left.
                    let now = self.chosen_row(&self.found());
                    let next = match (now, forward) {
                        (Some(at), true) => (at + 1) % count,
                        (None, true) => 0,
                        (at, false) => (at.unwrap_or(0) + count - 1) % count,
                    };
                    self.choose(next, &choices);
                    return;
                }
                let grid = self.open == Open::Apps && !self.apps_as_list;
                // Up and down go by one row of the grid that the page draws.
                let step = if grid && matches!(key, Key::Up | Key::Down) {
                    self.apps_columns()
                } else {
                    1
                };
                self.chosen = if forward {
                    if grid {
                        (self.chosen + step).min(count - 1)
                    } else {
                        (self.chosen + 1) % count
                    }
                } else if grid {
                    self.chosen.saturating_sub(step)
                } else {
                    (self.chosen + count - 1) % count
                };
            }
            _ => self.step_icon(key),
        }
    }

    /// The page draws the grid of apps with as many columns.
    pub(crate) fn apps_columns(&self) -> usize {
        match self.screen.size {
            Size::Phone => 4,
            Size::Tablet => 6,
            Size::Desktop => 7,
        }
    }

    pub(super) fn step_switcher(&mut self, forward: bool) {
        if let Open::Switcher { order, at } = &mut self.open {
            let step = if forward { 1 } else { order.len() - 1 };
            *at = (*at + step) % order.len();
            return;
        }
        let windows = self.windows.all().iter().rev();
        let order: Vec<_> = windows.map(|window| window.id.clone()).collect();
        if order.is_empty() {
            return;
        }
        let at = if forward {
            usize::from(order.len() > 1)
        } else {
            order.len() - 1
        };
        self.shut();
        self.show(Open::Switcher { order, at });
    }

    pub(super) fn use_switcher(&mut self) {
        if let Open::Switcher { order, at } = self.open.clone() {
            self.shut();
            if let Some(id) = order.get(at) {
                self.show_window(id);
            }
        }
    }

    pub(super) fn step_space(&mut self, next: bool) {
        self.windows.step(next);
        if self.windows.space() == ROOM {
            self.enter_room(Start::Nothing);
        }
        self.say = self.space_name(self.windows.space());
        self.follow_focus();
    }

    /// Escape and the way back of a phone: one step, from the front.
    pub(super) fn leave_one(&mut self) {
        if self.context.is_some() || self.open != Open::Nothing {
            self.shut_and_return();
        } else if self.editing.is_some() {
            self.stop_editing(None);
        } else if self.end_first() {
            self.keyboard(Some("bar.home".into()));
        } else if self.phone_editing {
            self.phone_editing = false;
        } else if self.dock_up {
            self.dock_up = false;
            // As long as the keyboard is in the Dock, it stays on the screen.
            self.follow_focus();
        } else if self.inbox.shown || self.wallet.shown {
            if self.wallet.shown {
                self.want(Want::Rail {
                    id: "wallet".into(),
                    ask: RailAsk::CloseOverlays,
                });
            }
            let back = if self.wallet.shown {
                "bar.wallet"
            } else {
                "bar.inbox"
            };
            self.keyboard(Some(back.into()));
            self.inbox.shown = false;
            self.wallet.shown = false;
        } else if self.windows.space() == ROOM {
            self.leave_room();
        } else if !Windows::is_desktop(self.windows.space()) {
            let area = self.area();
            let id = self.windows.space().to_string();
            self.windows.put_away(&id, area);
            self.follow_focus();
        } else {
            self.selected.clear();
        }
    }

    pub(super) fn back(&mut self) {
        let window = self.windows.all().iter().any(|w| self.windows.visible(w));
        if self.something_to_leave() || self.open != Open::Nothing {
            self.leave_one();
        } else if window {
            // One step: the window in front, and then the one behind it.
            let area = self.area();
            if let Some(id) = self.windows.focused.clone() {
                self.windows.hide(&id, area);
                self.follow_focus();
            }
        }
    }

    pub(super) fn swipe(&mut self, swipe: Swipe) {
        match swipe {
            Swipe::Next | Swipe::Before => {
                let next = swipe == Swipe::Next;
                if !self.phone() || self.windows.space() == ROOM {
                    self.step_space(next);
                } else if next {
                    self.phone_page += 1;
                } else if self.phone_page > 0 {
                    self.phone_page -= 1;
                } else {
                    // Left of the first page is the Assistant.
                    self.enter_room(Start::Nothing);
                }
            }
            Swipe::Overview => {
                self.shut();
                self.show(Open::Overview);
            }
            Swipe::Dock => self.dock_up = true,
        }
    }

    // -- beside the windows --------------------------------------------------

    pub(crate) fn side_mut(&mut self, id: &str) -> Option<&mut Side> {
        match id {
            "wallet" => Some(&mut self.wallet),
            "inbox" => Some(&mut self.inbox),
            "room" => Some(&mut self.room),
            _ => None,
        }
    }

    pub(crate) fn show_wallet(&mut self) {
        if !self.app_here("wallet") {
            return;
        }
        // An open window has the one content that Wallet has.
        if let Some(id) = self.windows.of("wallet").first().map(|w| w.id.clone()) {
            self.show_window(&id);
            return;
        }
        self.inbox.shown = false;
        if self.wallet.mounted && !self.wallet.shown {
            // It was away for a while. What it shows may be old.
            let (id, ask) = ("wallet".into(), RailAsk::Refresh);
            self.want(Want::Rail { id, ask });
        }
        self.wallet.mounted = true;
        self.wallet.shown = true;
        self.keyboard(Some("wallet".into()));
    }

    /// Wallet comes in while the pointer rests at the edge of the screen, and
    /// goes with it. One that somebody opened stays.
    pub(super) fn at_edge(&mut self, inside: bool) {
        let window = !self.windows.of("wallet").is_empty();
        if inside && !self.wallet.shown && !window && self.app_here("wallet") {
            let (focus, turn) = (self.focus.clone(), self.focus_turn);
            self.show_wallet();
            // Nobody asked for the keyboard to go there.
            (self.focus, self.focus_turn) = (focus, turn);
            self.by_edge = true;
        } else if !inside && std::mem::take(&mut self.by_edge) {
            self.wallet.shown = false;
        }
    }

    // -- Overview --------------------------------------------------------------

    /// A press on another space looks into it. A press on the one that is
    /// looked at goes there.
    pub(super) fn press_space(&mut self, space: &str) {
        let known = self.windows.ring().iter().any(|other| other == space);
        if !known {
            return;
        }
        if self.open == Open::Overview && self.looked != space && space != ROOM {
            self.looked = space.into();
            self.picked = None;
            return;
        }
        self.enter_space(space);
    }

    pub(super) fn enter_space(&mut self, space: &str) {
        self.shut();
        if space == ROOM {
            self.enter_room(Start::Nothing);
            return;
        }
        self.windows.go(space);
        self.follow_focus();
    }

    /// The window that Enter goes to: the chosen one, or the front one there.
    pub(crate) fn picked_window(&self) -> Option<String> {
        let there = self.windows.in_space(&self.looked);
        let here = |id: &&String| there.iter().any(|window| window.id == **id);
        let picked = self.picked.as_ref().filter(here).cloned();
        picked.or_else(|| there.last().map(|window| window.id.clone()))
    }

    pub(super) fn enter_overview(&mut self) {
        match self.picked_window() {
            Some(id) => {
                self.shut();
                self.show_window(&id);
            }
            None => {
                let space = self.looked.clone();
                self.enter_space(&space);
            }
        }
    }

    /// The tile that lies next in this direction.
    pub(super) fn step_overview(&mut self, key: Key) {
        let tiles = self.tiles();
        let picked = self.picked_window();
        let Some((_, from)) = tiles.iter().find(|(id, _)| Some(id) == picked.as_ref()) else {
            return;
        };
        let middle = |tile: &elastos_home_desk::Rect| (tile.x + tile.w / 2, tile.y + tile.h / 2);
        let (x, y) = middle(from);
        let near = tiles.iter().filter_map(|(id, tile)| {
            let (dx, dy) = (middle(tile).0 - x, middle(tile).1 - y);
            let (along, across) = match key {
                Key::Left => (-dx, dy),
                Key::Right => (dx, dy),
                Key::Up => (-dy, dx),
                _ => (dy, dx),
            };
            // Something in the same row or column comes first.
            (along > 1).then_some((2 * along + 5 * across.abs(), id))
        });
        if let Some((_, id)) = near.min_by_key(|(far, _)| *far) {
            self.picked = Some(id.clone());
        }
    }

    /// Onto another desktop it moves there. Onto its own one, or onto an app
    /// that fills the screen, it gets a space of its own.
    pub(super) fn drop_on_space(&mut self, id: &str, space: &str, area: Area) {
        let own = self.windows.get(id).map(|window| window.desktop.clone());
        if Windows::is_desktop(space) && own.as_deref() != Some(space) {
            if self.windows.put_on(id, space, area) {
                self.looked = space.into();
            }
        } else if space != ROOM {
            self.fill_from_overview(id, None, area);
        }
    }

    /// Overview goes on, and shows the desktop that the window came from.
    pub(super) fn fill_from_overview(&mut self, id: &str, at: Option<usize>, area: Area) {
        let Some(window) = self.windows.get(id) else {
            return;
        };
        let from = window.desktop.clone();
        if window.placed != Placed::FullScreen {
            self.windows.full(id, area);
        }
        if let Some(at) = at {
            self.windows.move_space(id, at);
        }
        self.windows.go(&from);
        self.looked = from;
    }

    pub(crate) fn show_inbox(&mut self) {
        if !self.app_here("inbox") {
            self.want(Want::Sound(Sound::Problem));
            return;
        }
        if let Some(id) = self.windows.of("inbox").first().map(|w| w.id.clone()) {
            self.show_window(&id);
            return;
        }
        self.wallet.shown = false;
        if self.inbox.mounted && !self.inbox.shown {
            // It was away for a while. What it shows may be old.
            let (id, ask) = ("inbox".into(), RailAsk::Refresh);
            self.want(Want::Rail { id, ask });
        }
        self.inbox.mounted = true;
        self.inbox.shown = true;
        self.keyboard(Some("inbox".into()));
    }

    pub(super) fn press_rail(&mut self, which: &str) {
        let Some((rail, what)) = which.split_once('.') else {
            return;
        };
        let ask = match what {
            "close" => {
                if let Some(side) = self.side_mut(rail) {
                    side.shown = false;
                }
                self.keyboard(Some(format!("bar.{rail}")));
                return;
            }
            "window" => {
                if let Some(side) = self.side_mut(rail) {
                    *side = Side::default();
                }
                self.open_app(rail, false);
                return;
            }
            "refresh" => RailAsk::Refresh,
            "activity" => RailAsk::Activity,
            "settings" => RailAsk::Settings,
            "privacy" => {
                self.balances_hidden = !self.balances_hidden;
                RailAsk::HideBalances
            }
            _ => return,
        };
        self.want(Want::Rail {
            id: rail.into(),
            ask,
        });
    }

    pub(crate) fn enter_room(&mut self, start: Start) {
        self.end_first();
        if !self.app_here(ASSISTANT) {
            return;
        }
        self.shut();
        self.inbox.shown = false;
        self.wallet.shown = false;
        if !self.room.mounted {
            self.room.mounted = true;
            self.room.start = start;
        } else if start != Start::Nothing {
            self.want(Want::Turn {
                id: "room".into(),
                start,
            });
        }
        self.windows.go(ROOM);
        self.keyboard(Some("room".into()));
    }

    pub(super) fn leave_room(&mut self) {
        if self.windows.space() == ROOM {
            self.windows.go(crate::windows::DESKTOP);
            self.follow_focus();
        }
    }

    // -- settings of the desktop ---------------------------------------------

    /// Shown at once. Home writes it down and tells it to everything else.
    pub(crate) fn look(&mut self, change: LookChange) {
        if let Some(facts) = &mut self.facts {
            let look = &mut facts.look;
            match &change {
                LookChange::Theme(theme) => look.theme = *theme,
                LookChange::Accent(accent) => look.accent = *accent,
                LookChange::AccentCustom(colour) => look.accent_custom = colour.clone(),
                LookChange::DockAutoHide(on) => look.dock_auto_hide = *on,
                LookChange::Sounds(on) => look.sounds = *on,
                LookChange::Focus(on) => look.focus = *on,
            }
        }
        self.want(Want::Look(change));
    }

    // -- news ----------------------------------------------------------------

    pub(super) fn press_news(&mut self, which: &str) {
        if which == "clear" {
            self.news.clear();
            return;
        }
        let kind = self.news.goes_to(which, self.facts.as_ref());
        self.shut();
        match kind {
            Some(crate::news::Goes::Setup) => self.finish_setup(),
            Some(crate::news::Goes::Chat(chat)) => self.open_chat(chat),
            Some(crate::news::Goes::Wallet) => self.show_wallet(),
            Some(crate::news::Goes::Inbox) => self.show_inbox(),
            None => {}
        }
    }

    // -- after a turn --------------------------------------------------------

    /// What is no longer there is not named any more.
    pub(super) fn tidy(&mut self) {
        let windows = &self.windows;
        self.menus.retain(|id, _| windows.get(id).is_some());
        if let Open::Switcher { order, at } = &mut self.open {
            order.retain(|id| windows.get(id).is_some());
            *at = (*at).min(order.len().saturating_sub(1));
            if order.is_empty() {
                self.open = Open::Nothing;
            }
        }
        if let Some(facts) = &self.facts {
            let entries = self.places.shown_entries(facts);
            self.selected.retain(|entry| entries.contains(entry));
            if self
                .editing
                .as_ref()
                .is_some_and(|id| !entries.contains(id))
            {
                self.editing = None;
            }
        }
        // Nobody arranges what they cannot see.
        self.phone_editing &= !self.home_covered();
        if self.open == Open::Peek && self.selected.is_empty() {
            self.open = Open::Nothing;
        }
        let count = self.choices().len();
        self.chosen = self.chosen.min(count.saturating_sub(1));
        // On a phone the front window is all there is to see.
        if self.windows.focused.is_none() {
            self.windows.focus_front();
        }
    }

    pub(super) fn write_down(&mut self) {
        if !self.begun || self.facts.is_none() {
            return;
        }
        let mut keep = Keep::default();
        if std::mem::take(&mut self.places.changed) {
            keep.layout = Some(self.places.kept.clone());
        }
        let session = self.windows.session();
        if session != self.kept_session {
            self.kept_session = session.clone();
            keep.session = Some(session);
        }
        if self.recent != self.kept_recent {
            self.kept_recent = self.recent.clone();
            keep.recent = Some(self.recent.clone());
        }
        if keep != Keep::default() {
            self.want(Want::Keep(Box::new(keep)));
        }
    }

    pub(crate) fn per_page(&self) -> usize {
        let (columns, rows) = self.phone_grid();
        columns * rows
    }

    pub(crate) fn phone_grid(&self) -> (usize, usize) {
        let columns = if self.screen.w > self.screen.h { 6 } else { 4 };
        // The Dock and the dots stand below the grid.
        let rows = if self.screen.tiles_h > 0 {
            self.screen.tiles_h
        } else {
            self.screen.h - 150
        };
        // A tile is its icon with two lines of name, 96 high, with 4 below it.
        // Above the first and below the last are 16 more.
        let rows = (rows - 12) / 100;
        (columns, rows.clamp(1, 8) as usize)
    }

    pub(crate) fn entry_label(&self, entry: &str) -> String {
        let Some(facts) = &self.facts else {
            return String::new();
        };
        if let Some(app) = app(facts, entry) {
            return self.places.label(app);
        }
        let mut things = desktop_things(facts);
        let thing = things.find(|thing| thing_entry(&thing.id) == entry);
        thing.map_or(String::new(), |thing| thing.name.clone())
    }
}
