//! The windows and the spaces they are in.
//!
//! A space is a desktop, a window that fills the screen, or the room of the
//! Assistant. The room is always the first one, desktops can be added.
use crate::places::app;
use crate::rules::{snap_name, snap_named, Area};
use elastos_home_desk::{
    Chrome, Closing, Facts, Icon, KeptWindow, Note, Placed, Px, Rect, Session, SettingsPage,
    SpaceKind, Start, Window,
};

pub const DESKTOP: &str = "desktop";
pub const ROOM: &str = "agent";
/// The kept file has always called an added desktop so.
const ADDED: &str = "desk-";
/// A window that fills the screen, in the kept file: its id does not live on.
const FULL: &str = "fs:";
/// Windows that come back the next time.
const MOST_KEPT: usize = 24;
/// The page calls an app so that runs already when only the view starts again.
const LIVE: &str = "live-";

/// The window of WalletConnect. It belongs to the moment.
pub const WALLET_LINKS: [&str; 1] = ["wallet-walletconnect"];

#[derive(Clone, Debug)]
pub struct Win {
    pub id: String,
    pub app: String,
    pub title: String,
    pub start: Start,
    pub system_page: bool,
    pub place: Rect,
    pub free: Rect,
    pub placed: Placed,
    /// Where it goes back to when it no longer fills the screen.
    before_full: Placed,
    pub away: bool,
    /// It was put away the last time. Its app starts when the person brings it
    /// back, and the page hears of the window then.
    pub asleep: bool,
    /// The desktop it belongs to.
    pub desktop: String,
    pub closing: Closing,
    pub note: Option<Note>,
    /// Its app was there. When it is gone now, it has ended.
    pub ran: bool,
    /// A file choice for another app, or one more window that an app opened. It
    /// is not used for anything else and not kept.
    pub own: bool,
    pub counts: Option<u32>,
    serial: u32,
}

#[derive(Default)]
pub struct Windows {
    /// The last one is in front.
    list: Vec<Win>,
    pub focused: Option<String>,
    serial: u32,
    /// The space in front of the person.
    space: String,
    added: Vec<String>,
    order: Vec<String>,
    /// This Home has the Assistant.
    pub room: bool,
    pub this_home: String,
}

impl Win {
    /// Where it stands when the screen has room for it. A free window that a
    /// small screen made smaller is kept as the person had it.
    fn wanted(&self) -> Rect {
        if self.placed == Placed::Free {
            self.free
        } else {
            self.place
        }
    }

    fn bring(&mut self) {
        self.away = false;
        self.asleep = false;
    }
}

pub fn system_page(app: &str, start: &Start) -> bool {
    app == "system"
        && matches!(
            start,
            Start::Settings(
                SettingsPage::Page(_)
                    | SettingsPage::Home
                    | SettingsPage::Passkeys
                    | SettingsPage::Update
                    | SettingsPage::Security
            )
        )
}

impl Windows {
    pub fn new() -> Self {
        Self {
            space: DESKTOP.into(),
            ..Self::default()
        }
    }

    pub fn all(&self) -> &[Win] {
        &self.list
    }

    pub fn get(&self, id: &str) -> Option<&Win> {
        self.list.iter().find(|window| window.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Win> {
        self.list.iter_mut().find(|window| window.id == id)
    }

    /// Home's own apps have another name in another language.
    pub fn follow_names(&mut self, before: &Facts, now: &Facts) {
        for window in &mut self.list {
            let title = |facts: &Facts| app(facts, &window.app).map(|app| app.title.clone());
            if let Some(name) = title(now).filter(|_| title(before).as_ref() == Some(&window.title))
            {
                window.title = name;
            }
        }
    }

    /// The windows of an app, the front one first.
    pub fn of(&self, app: &str) -> Vec<&Win> {
        let of_app = |window: &&Win| window.app == app;
        self.list.iter().rev().filter(of_app).collect()
    }

    pub fn focused(&self) -> Option<&Win> {
        self.focused.as_deref().and_then(|id| self.get(id))
    }

    pub fn home_name(&self) -> &str {
        if self.this_home.is_empty() {
            say!("home-desk.this_home")
        } else {
            &self.this_home
        }
    }

    /// The name in lists: with a number when the app has more than one. System
    /// and Home's own page for it can be open together: the page has the update,
    /// the keys and the accounts, and says so by its name.
    pub fn title(&self, window: &Win) -> String {
        if window.system_page {
            return self.home_name().into();
        }
        let mut same: Vec<_> = self
            .list
            .iter()
            .filter(|other| other.app == window.app && other.title == window.title)
            .filter(|other| !other.system_page)
            .map(|other| other.serial)
            .collect();
        if same.len() < 2 {
            return window.title.clone();
        }
        same.sort_unstable();
        let at = same.iter().position(|serial| *serial == window.serial);
        format!("{} {}", window.title, at.unwrap_or(0) + 1)
    }

    // -- spaces --------------------------------------------------------------

    pub fn space(&self) -> &str {
        &self.space
    }

    pub fn is_desktop(space: &str) -> bool {
        space == DESKTOP || space.starts_with(ADDED)
    }

    pub fn kind(&self, space: &str) -> SpaceKind {
        if space == ROOM {
            SpaceKind::Room
        } else if Self::is_desktop(space) {
            SpaceKind::Desktop
        } else {
            SpaceKind::Window
        }
    }

    /// Every space, from the left.
    pub fn ring(&self) -> Vec<String> {
        let full = self.list.iter().filter(|w| w.placed == Placed::FullScreen);
        let mut known: Vec<String> = [DESKTOP.to_string()]
            .into_iter()
            .chain(self.added.iter().cloned())
            .chain(full.map(|window| window.id.clone()))
            .collect();
        let mut ring = Vec::with_capacity(known.len() + 1);
        if self.room {
            ring.push(ROOM.to_string());
        }
        for space in &self.order {
            if let Some(at) = known.iter().position(|other| other == space) {
                ring.push(known.remove(at));
            }
        }
        ring.append(&mut known);
        ring
    }

    pub fn space_name(&self, space: &str) -> String {
        match self.kind(space) {
            SpaceKind::Room => say!("home-desk.assistant").into(),
            SpaceKind::Window => self
                .get(space)
                .map_or(say!("home-desk.app").into(), |window| self.title(window)),
            SpaceKind::Desktop if space == DESKTOP => say!("home-desk.desktop").into(),
            SpaceKind::Desktop => {
                let at = self.added.iter().position(|other| other == space);
                format!(say!("home-desk.desktop_at"), at = at.unwrap_or(0) + 2)
            }
        }
    }

    pub fn visible(&self, window: &Win) -> bool {
        if window.away {
            return false;
        }
        if window.placed == Placed::FullScreen {
            return self.space == window.id;
        }
        self.space == window.desktop
    }

    /// Goes to a space that is there. True when it is another one than before.
    pub fn go(&mut self, space: &str) -> bool {
        let known = self.ring().iter().any(|other| other == space);
        let to = if known { space } else { DESKTOP };
        if self.space == to {
            return false;
        }
        self.space = to.into();
        self.focus_front();
        true
    }

    pub fn step(&mut self, next: bool) -> bool {
        let ring = self.ring();
        let at = ring.iter().position(|space| *space == self.space);
        let at = at.unwrap_or(0) as isize + if next { 1 } else { -1 };
        let to = ring[at.rem_euclid(ring.len() as isize) as usize].clone();
        self.go(&to)
    }

    pub fn add_desktop(&mut self, now_ms: u64) -> String {
        // The name says when, as it always did. Two in one moment differ too.
        let mut at = now_ms;
        while self.added.contains(&format!("{ADDED}{at:x}")) {
            at += 1;
        }
        let name = format!("{ADDED}{at:x}");
        self.added.push(name.clone());
        name
    }

    /// Its windows go to the first desktop.
    pub fn remove_desktop(&mut self, space: &str) -> bool {
        let Some(at) = self.added.iter().position(|other| other == space) else {
            return false;
        };
        self.added.remove(at);
        self.order.retain(|other| other != space);
        for window in &mut self.list {
            if window.desktop == space {
                window.desktop = DESKTOP.into();
            }
        }
        if self.space == space {
            self.go(DESKTOP);
        }
        true
    }

    pub fn move_space(&mut self, space: &str, to: usize) -> bool {
        let mut ring = self.ring();
        ring.retain(|other| other != ROOM);
        let Some(at) = ring.iter().position(|other| other == space) else {
            return false;
        };
        let moved = ring.remove(at);
        ring.insert(to.min(ring.len()), moved);
        self.order = ring;
        true
    }

    /// Puts a window on a desktop and goes there.
    pub fn put_on(&mut self, id: &str, space: &str, area: Area) -> bool {
        if !Self::is_desktop(space) || !self.ring().iter().any(|other| other == space) {
            return false;
        }
        if self.get(id).is_none() {
            return false;
        }
        self.leave_full(id, area);
        if let Some(window) = self.get_mut(id) {
            window.desktop = space.into();
        }
        self.go(space);
        self.focus(id);
        true
    }

    /// A new window needs a desktop. A room or a full screen has no place.
    pub fn go_to_a_desktop(&mut self) {
        if !Self::is_desktop(&self.space) {
            self.go(DESKTOP);
        }
    }

    // -- windows -------------------------------------------------------------

    /// Puts a new window in front.
    pub fn open(&mut self, app: &str, title: &str, start: Start, own: bool, area: Area) -> String {
        self.go_to_a_desktop();
        let place = self.first_place(app, area);
        let id = self.push(app, title, start, place);
        if let Some(window) = self.get_mut(&id) {
            window.own = own;
        }
        self.focus(&id);
        id
    }

    fn push(&mut self, app: &str, title: &str, start: Start, place: Rect) -> String {
        self.serial += 1;
        let id = format!("w{}", self.serial);
        let desktop = if Self::is_desktop(&self.space) {
            self.space.clone()
        } else {
            DESKTOP.into()
        };
        self.list.push(Win {
            id: id.clone(),
            app: app.into(),
            title: title.into(),
            system_page: system_page(app, &start),
            start,
            place,
            free: place,
            placed: Placed::Free,
            before_full: Placed::Free,
            away: false,
            asleep: false,
            desktop,
            closing: Closing::No,
            note: None,
            ran: false,
            own: false,
            counts: None,
            serial: self.serial,
        });
        id
    }

    fn first_place(&self, app: &str, area: Area) -> Rect {
        let step = (self.list.len() % 8) as Px;
        if WALLET_LINKS.contains(&app) {
            return self.beside_wallet(area);
        }
        match app {
            "system" => area.centred(980, 620, 0),
            "gba-emulator" => area.centred(900, 620, step),
            "browser" => area.centred(1280, 804, step),
            _ => area.centred(1040, 720, step),
        }
    }

    /// Where it covers least of Wallet, which shows what to do next.
    fn beside_wallet(&self, area: Area) -> Rect {
        const W: Px = 480;
        const H: Px = 560;
        const EDGE: Px = 24;
        let right = (area.w - W - EDGE).max(EDGE);
        let wallet = self.of("wallet").into_iter().find(|w| self.visible(w));
        let Some(wallet) = wallet else {
            return area.fit(Rect::new(right, 72, W, H), false);
        };
        let covers = |x: Px| ((x + W).min(wallet.place.right()) - x.max(wallet.place.x)).max(0);
        let x = if covers(EDGE) <= covers(right) {
            EDGE
        } else {
            right
        };
        area.fit(Rect::new(x, wallet.place.y + 28, W, H), false)
    }

    /// Brings a window to the person: out of its place, to its space, in front.
    pub fn focus(&mut self, id: &str) -> bool {
        let Some(at) = self.list.iter().position(|window| window.id == id) else {
            return false;
        };
        let mut window = self.list.remove(at);
        window.bring();
        let space = if window.placed == Placed::FullScreen {
            window.id.clone()
        } else {
            window.desktop.clone()
        };
        self.list.push(window);
        self.space = space;
        self.focused = Some(id.into());
        true
    }

    pub fn focus_front(&mut self) {
        let front = self.list.iter().rev().find(|window| self.visible(window));
        self.focused = front.map(|window| window.id.clone());
    }

    /// Windows that the person has not put away, on every desktop.
    pub fn out(&self) -> impl Iterator<Item = &Win> {
        self.list.iter().filter(|window| !window.away)
    }

    /// The one of them that has been behind for longest.
    pub fn cycle(&mut self) -> bool {
        if self.out().count() < 2 {
            return false;
        }
        let last = self.out().next().map(|window| window.id.clone());
        last.is_some_and(|last| self.focus(&last))
    }

    /// The windows that a space shows, the front one last.
    pub fn in_space(&self, space: &str) -> Vec<&Win> {
        let windows = self.list.iter().filter(|window| !window.away);
        windows
            .filter(|window| match window.placed {
                Placed::FullScreen => window.id == space,
                _ => window.desktop == space,
            })
            .collect()
    }

    /// Every window on a desktop: a phone has no room for a full screen.
    pub fn leave_all_full(&mut self, area: Area) {
        let full = self.list.iter().filter(|w| w.placed == Placed::FullScreen);
        let ids: Vec<_> = full.map(|window| window.id.clone()).collect();
        for id in ids {
            self.leave_full(&id, area);
        }
        self.go_to_a_desktop();
        self.focus_front();
    }

    pub fn put_away(&mut self, id: &str, area: Area) -> bool {
        // A full screen has no Dock behind it to come back from.
        if self.leave_full(id, area) {
            return true;
        }
        let Some(window) = self.get_mut(id) else {
            return false;
        };
        window.away = true;
        if self.focused.as_deref() == Some(id) {
            self.focus_front();
        }
        true
    }

    /// Out of sight, wherever it is. The space of a window that fills the screen
    /// has nothing to show without it, not even a Dock, so it goes first.
    pub fn hide(&mut self, id: &str, area: Area) {
        let focused = self.focused.clone();
        self.leave_full(id, area);
        if let Some(window) = self.get_mut(id) {
            window.away = true;
        }
        self.focused = focused.filter(|focused| focused != id);
        if self.focused.is_none() {
            self.focus_front();
        }
    }

    pub fn put_all_away(&mut self, area: Area) {
        let ids: Vec<_> = self.list.iter().map(|window| window.id.clone()).collect();
        for id in ids {
            self.hide(&id, area);
        }
        self.go_to_a_desktop();
        self.focused = None;
    }

    pub fn bring_all(&mut self, app: &str) -> bool {
        let front = self.of(app).first().map(|window| window.id.clone());
        for window in self.list.iter_mut().filter(|window| window.app == app) {
            window.bring();
        }
        front.is_some_and(|id| self.focus(&id))
    }

    /// The content of the window has ended.
    pub fn remove(&mut self, id: &str) -> bool {
        let Some(at) = self.list.iter().position(|window| window.id == id) else {
            return false;
        };
        let next = (self.space == id).then(|| self.beside(id));
        let window = self.list.remove(at);
        self.order.retain(|space| space != id);
        if let Some(next) = next {
            self.space = next;
        }
        if self.focused.as_deref() == Some(id) || self.focused.is_none() {
            self.focus_front();
            if WALLET_LINKS.contains(&window.app.as_str()) {
                let wallet = self.of("wallet").into_iter().find(|w| self.visible(w));
                if let Some(id) = wallet.map(|window| window.id.clone()) {
                    self.focus(&id);
                }
            }
        }
        true
    }

    /// The space to land on when this one ends: a neighbour with windows, or
    /// any neighbour.
    fn beside(&self, closed: &str) -> String {
        let ring = self.ring();
        let at = ring.iter().position(|space| space == closed).unwrap_or(0);
        let usable = |space: &&String| *space != ROOM && *space != closed;
        let near = [
            ring.get(at + 1),
            at.checked_sub(1).and_then(|at| ring.get(at)),
        ];
        let near: Vec<_> = near.into_iter().flatten().filter(usable).collect();
        let full = |space: &&&String| match self.kind(space) {
            SpaceKind::Desktop => self.list.iter().any(|window| {
                !window.away && window.placed != Placed::FullScreen && window.desktop == ***space
            }),
            SpaceKind::Window => true,
            SpaceKind::Room => false,
        };
        let others = ring.iter().filter(usable).filter(|space| full(&space));
        near.iter()
            .find(full)
            .copied()
            .or_else(|| others.into_iter().next())
            .or_else(|| near.first().copied())
            .cloned()
            .unwrap_or_else(|| DESKTOP.into())
    }

    // -- places --------------------------------------------------------------

    pub fn place(&mut self, id: &str, to: Rect, area: Area) -> bool {
        let Some(window) = self.get_mut(id) else {
            return false;
        };
        if window.placed == Placed::FullScreen {
            return false;
        }
        window.placed = Placed::Free;
        window.place = area.fit(to, true);
        window.free = window.place;
        self.focus(id)
    }

    pub fn put(&mut self, id: &str, placed: Placed, area: Area) -> bool {
        let Some(window) = self.get_mut(id) else {
            return false;
        };
        if window.placed == Placed::FullScreen {
            return false;
        }
        window.placed = placed;
        window.place = area.placed(placed, area.fit(window.free, true));
        self.focus(id)
    }

    /// Exactly where it was before somebody began to move it with the keys.
    pub fn put_back(&mut self, id: &str, placed: Placed, free: Rect, area: Area) {
        if let Some(window) = self.get_mut(id) {
            window.free = free;
            window.placed = placed;
            window.place = area.placed(placed, area.fit(free, true));
        }
    }

    /// A press on a title bar twice: as large as the desktop, and back.
    pub fn maximize(&mut self, id: &str, area: Area) -> bool {
        let to = match self.get(id).map(|window| window.placed) {
            Some(Placed::Maximized) => Placed::Free,
            Some(_) => Placed::Maximized,
            None => return false,
        };
        self.put(id, to, area)
    }

    /// The window gets a space of its own, or gives it back.
    pub fn full(&mut self, id: &str, area: Area) -> bool {
        if self.leave_full(id, area) {
            return true;
        }
        let Some(window) = self.get_mut(id) else {
            return false;
        };
        window.before_full = window.placed;
        window.placed = Placed::FullScreen;
        window.place = area.placed(Placed::FullScreen, window.free);
        self.focus(id)
    }

    fn leave_full(&mut self, id: &str, area: Area) -> bool {
        let Some(window) = self.get_mut(id) else {
            return false;
        };
        if window.placed != Placed::FullScreen {
            return false;
        }
        window.placed = window.before_full;
        window.place = area.placed(window.placed, area.fit(window.free, true));
        self.order.retain(|space| space != id);
        if self.space == id {
            self.focus(id);
        }
        true
    }

    /// The app told how large its content is.
    pub fn fits(&mut self, id: &str, w: Px, h: Px, area: Area) -> bool {
        const TITLE: Px = 40;
        let Some(window) = self.get_mut(id) else {
            return false;
        };
        let small = WALLET_LINKS.contains(&window.app.as_str());
        if window.placed != Placed::Free || !small {
            return false;
        }
        let wanted = Rect {
            w: w.clamp(360, 640),
            h: (h + TITLE).max(240),
            ..window.place
        };
        window.place = area.fit(wanted, false);
        window.free = window.place;
        true
    }

    /// The screen has another size. A window fits into it, and has its own size
    /// and place again when there is room for it.
    pub fn resize(&mut self, area: Area) {
        for window in &mut self.list {
            window.place = area.placed(window.placed, area.fit(window.free, true));
        }
    }

    // -- the scene -----------------------------------------------------------

    /// `whole`: on a phone every window has the whole screen. Where it stands on
    /// a larger one is kept for the next time.
    pub fn scene(&self, whole: Option<Rect>, tiles: &[(String, Rect)]) -> Vec<Window> {
        let window = |window: &Win| Window {
            id: window.id.clone(),
            app: window.app.clone(),
            title: self.title(window),
            start: window.start.clone(),
            place: whole.unwrap_or(window.place),
            placed: window.placed,
            free: window.free,
            // In Overview a person looks into another space, too.
            shown: self.visible(window) || tiles.iter().any(|(id, _)| *id == window.id),
            focused: self.focused.as_deref() == Some(&window.id),
            chrome: chrome(&window.app),
            moves: whole.is_none() && window.placed != Placed::FullScreen,
            closing: window.closing,
            note: window.note.clone(),
            tile: tiles
                .iter()
                .find(|(id, _)| *id == window.id)
                .map(|(_, tile)| *tile),
        };
        let runs = self.list.iter().filter(|window| !window.asleep);
        runs.map(window).collect()
    }

    // -- the next time -------------------------------------------------------

    fn kept_space(&self, space: &str, kept: &[KeptWindow]) -> String {
        match self.kind(space) {
            SpaceKind::Desktop => space.into(),
            // The room is opened by the person, never by a kept desktop.
            SpaceKind::Room => DESKTOP.into(),
            // An app can fill the screen more than once: they are counted in the
            // order `restore` opens them. The first one has the name that the
            // file has always had.
            SpaceKind::Window => {
                let Some(at) = kept
                    .iter()
                    .position(|window| window.id == space && window.fullscreen_stage)
                else {
                    return DESKTOP.into();
                };
                let app = &kept[at].target;
                let before = kept[..at]
                    .iter()
                    .filter(|window| window.fullscreen_stage && window.target == *app)
                    .count();
                match before {
                    0 => format!("{FULL}{app}:"),
                    more => format!("{FULL}{app}:{more}"),
                }
            }
        }
    }

    pub fn session(&self) -> Session {
        let windows = self.list.iter().rev();
        let kept = windows
            .filter(|window| !window.own && !WALLET_LINKS.contains(&window.app.as_str()))
            .take(MOST_KEPT)
            .map(|window| (window, window.wanted()))
            .map(|(window, at)| KeptWindow {
                // The page knows what a sleeping app starts with by this name.
                id: match &window.start {
                    Start::Kept(name) if window.asleep => name.clone(),
                    _ => window.id.clone(),
                },
                target: window.app.clone(),
                system_page: window.system_page,
                hidden: window.away,
                active: self.focused.as_deref() == Some(&window.id),
                maximized: window.placed == Placed::Maximized,
                snap: snap_name(window.placed).into(),
                fullscreen_stage: window.placed == Placed::FullScreen,
                desktop_space_id: window.desktop.clone(),
                x: at.x,
                y: at.y,
                width: at.w,
                height: at.h,
                restore_x: window.free.x,
                restore_y: window.free.y,
                restore_width: window.free.w,
                restore_height: window.free.h,
            });
        // The front one last, as the file has always had it.
        let mut windows: Vec<_> = kept.collect();
        windows.reverse();
        let ring = self.ring();
        let spaces = ring.iter().filter(|space| *space != ROOM);
        let active_stage = self.kept_space(&self.space, &windows);
        let space_order = spaces
            .map(|space| self.kept_space(space, &windows))
            .collect();
        Session {
            windows,
            desktops: self.added.clone(),
            active_stage,
            space_order,
        }
    }

    /// Opens the windows of the last time. `title` knows the apps that are
    /// still here and whether one window is all that the app wants.
    pub fn restore(
        &mut self,
        session: &Session,
        area: Area,
        title: impl Fn(&str) -> Option<(String, bool)>,
    ) {
        self.added = session
            .desktops
            .iter()
            .filter(|name| name.starts_with(ADDED))
            .cloned()
            .collect();
        let mut active = None;
        for kept in &session.windows {
            if WALLET_LINKS.contains(&kept.target.as_str()) {
                continue;
            }
            let Some((name, one)) = title(&kept.target) else {
                continue;
            };
            let page = kept.target == "system" && kept.system_page;
            if one && self.of(&kept.target).iter().any(|w| w.system_page == page) {
                continue;
            }
            let place = Rect::new(kept.x, kept.y, kept.width, kept.height);
            let free = Rect::new(
                kept.restore_x,
                kept.restore_y,
                kept.restore_width,
                kept.restore_height,
            );
            let free = if free.w > 0 && free.h > 0 {
                free
            } else {
                place
            };
            let start = Start::Kept(kept.id.clone());
            let id = self.push(&kept.target, &name, start, place);
            let desktop = self
                .added
                .iter()
                .find(|name| **name == kept.desktop_space_id)
                .map_or(DESKTOP, |name| name.as_str())
                .to_string();
            let window = self.get_mut(&id).expect("the window just opened");
            window.desktop = desktop;
            window.system_page = page;
            window.away = kept.hidden;
            // What was put away does not start again by itself. An app that
            // runs, since only the view was started again, goes on.
            window.asleep = kept.hidden && !kept.id.starts_with(LIVE);
            window.free = free;
            // A window that is put away has no space of its own.
            window.placed = if kept.fullscreen_stage && !kept.hidden {
                Placed::FullScreen
            } else if kept.maximized {
                Placed::Maximized
            } else {
                snap_named(&kept.snap).unwrap_or_default()
            };
            if window.placed == Placed::Free {
                window.free = place;
            }
            window.place = area.placed(window.placed, area.fit(window.free, true));
            if kept.active && !kept.hidden {
                active = Some(id);
            }
        }
        self.order = Vec::new();
        for space in &session.space_order {
            let space = self.live_space(space);
            if !self.order.contains(&space) {
                self.order.push(space);
            }
        }
        self.space = self.live_space(&session.active_stage);
        match active {
            Some(id) if self.get(&id).is_some_and(|window| self.visible(window)) => {
                self.focus(&id);
            }
            _ => self.focus_front(),
        }
    }

    fn live_space(&self, kept: &str) -> String {
        if let Some(app) = kept.strip_prefix(FULL) {
            let (app, which) = app.split_once(':').unwrap_or((app, ""));
            let full = self.list.iter();
            let full = full.filter(|w| w.app == app && w.placed == Placed::FullScreen);
            // An older file has the page of the Browser there, and one window.
            let mut full: Vec<_> = full.collect();
            full.sort_by_key(|window| window.serial);
            return full
                .get(which.parse().unwrap_or(0))
                .map_or(DESKTOP.into(), |window| window.id.clone());
        }
        if self.added.iter().any(|space| space == kept) {
            kept.into()
        } else {
            DESKTOP.into()
        }
    }
}

fn chrome(app: &str) -> Chrome {
    match app {
        "marketplace" | "system" | "library" | "people" | "inbox" | "chat" | "chat-room" => {
            Chrome::Sidebar
        }
        "wallet" | "archive-manager" | "gba-emulator" => Chrome::Joined,
        app if WALLET_LINKS.contains(&app) => Chrome::Joined,
        _ => Chrome::Standard,
    }
}

pub fn app_icon(app: &str) -> Icon {
    Icon::App(app.into())
}
