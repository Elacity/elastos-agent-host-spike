//! The limits of both directions. The page, the view and Home keep the same
//! ones, so what one of them sends is what the others take.
use crate::*;

/// One scene, encoded. A full desktop with 300 apps and 64 windows has 200 KiB.
pub const MAX_SCENE: usize = 512 * 1024;
/// One turn, encoded. The facts of a Home with 1,000 apps have 400 KiB.
pub const MAX_TURN: usize = 512 * 1024;
/// Windows and rails together. Each has the content of an app in the page.
pub const MAX_WINDOWS: usize = 64;
/// Icons, tiles and Dock items, each kind.
pub const MAX_ICONS: usize = 1_000;
pub const MAX_PANELS: usize = 8;
/// Cells of all panels together. A browser lays them out in one sixtieth of a
/// second.
pub const MAX_CELLS: usize = 2_000;
pub const MAX_WISHES: usize = 64;
/// What happened in one turn. A sweep over the desktop is one.
pub const MAX_TOLD: usize = 256;
pub const MAX_NEWS: usize = 200;
/// Files that Home names for one search. The rest is a number.
pub const MAX_FOUND: usize = 40;
pub const MAX_MENUS: usize = 6;
pub const MAX_MENU_ITEMS: usize = 20;
/// Pages of one person that the view and Home remember. Each has a scene.
pub const MAX_PAGES: usize = 8;
/// The name of an element: `icon.object:localhost://Users/…` is the longest.
pub const MAX_ID: usize = 2_304;
pub const MAX_LINE: usize = 300;
pub const MAX_TEXT: usize = 2_000;
/// A screen of 8K has 7,680 by 4,320. A window may stand partly outside.
pub const MAX_PX: Px = 32_768;

type Checked = Result<(), String>;

fn one_line(what: &str, text: &str, most: usize) -> Checked {
    if text.len() > most {
        return Err(format!("{what} has more than {most} bytes"));
    }
    if text.chars().any(char::is_control) {
        return Err(format!("{what} has a control character"));
    }
    Ok(())
}

fn id(text: &str) -> Checked {
    if text.is_empty() {
        return Err("an element has no name".into());
    }
    one_line("the name of an element", text, MAX_ID)
}

/// The name of a page: letters, digits and dashes.
pub fn page(name: &str) -> Checked {
    let known = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-';
    if name.is_empty() || name.len() > 64 || !name.bytes().all(known) {
        return Err("a page has a name of 1 to 64 letters, digits and dashes".into());
    }
    Ok(())
}

fn label(text: &str) -> Checked {
    one_line("a label", text, MAX_LINE)
}

/// Words that may have more than one line.
fn words(text: &str) -> Checked {
    if text.len() > MAX_TEXT {
        return Err(format!("a text has more than {MAX_TEXT} bytes"));
    }
    if text.chars().any(|ch| ch.is_control() && ch != '\n') {
        return Err("a text has a control character".into());
    }
    Ok(())
}

fn most<T>(what: &str, list: &[T], most: usize) -> Checked {
    if list.len() > most {
        return Err(format!("there are more than {most} {what}"));
    }
    Ok(())
}

fn px(value: Px) -> Checked {
    if value.checked_abs().is_none_or(|value| value > MAX_PX) {
        return Err(format!("{value} is no place on a screen"));
    }
    Ok(())
}

fn rect(rect: &Rect) -> Checked {
    px(rect.x)?;
    px(rect.y)?;
    px(rect.w)?;
    px(rect.h)?;
    if rect.w < 0 || rect.h < 0 {
        return Err("a size is less than nothing".into());
    }
    Ok(())
}

fn each<T>(list: &[T], check: impl Fn(&T) -> Checked) -> Checked {
    list.iter().try_for_each(check)
}

fn colour(text: &str) -> Checked {
    let hex = text.strip_prefix('#').unwrap_or("");
    if hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Ok(());
    }
    Err("a colour is # and six digits from 0 to f".into())
}

fn start(start: &Start) -> Checked {
    match start {
        Start::Nothing | Start::Ticket(_) | Start::Settings(_) => Ok(()),
        Start::Kept(name) | Start::Thing { id: name, .. } => id(name),
        Start::Words(text) => label(text),
    }
}

fn icon(icon: &Icon) -> Checked {
    match icon {
        Icon::App(app) => id(app),
        Icon::Named(_) => Ok(()),
    }
}

fn cell(cell: &Cell) -> Checked {
    one_line("the name of an element", &cell.id, MAX_ID)?;
    if cell.id.is_empty() && matches!(cell.kind, CellKind::Button | CellKind::Switch) {
        return Err("a button has no name".into());
    }
    label(&cell.label)?;
    words(&cell.detail)?;
    label(&cell.badge)?;
    label(&cell.keys)?;
    most("windows of a space", &cell.windows, MAX_WINDOWS)?;
    each(&cell.windows, |mini| {
        id(&mini.app)?;
        rect(&mini.place)
    })?;
    cell.icon.as_ref().map_or(Ok(()), icon)
}

fn note(note: &Option<Note>) -> Checked {
    let Some(note) = note else { return Ok(()) };
    label(&note.title)?;
    words(&note.text)?;
    note.again.as_ref().map_or(Ok(()), cell)
}

fn layout(layout: &Layout) -> Checked {
    let ids = |list: &[String]| {
        most("kept places", list, MAX_ICONS)?;
        each(list, |name| id(name))
    };
    ids(&layout.taskbar)?;
    ids(&layout.desktop_hidden)?;
    if layout.desktop.len() > MAX_ICONS || layout.desktop_labels.len() > MAX_ICONS {
        return Err(format!("there are more than {MAX_ICONS} kept places"));
    }
    for (name, spot) in &layout.desktop {
        id(name)?;
        px(spot.x)?;
        px(spot.y)?;
    }
    for (name, text) in &layout.desktop_labels {
        id(name)?;
        label(text)?;
    }
    layout.home_dock.as_deref().map_or(Ok(()), ids)?;
    if let Some(pages) = &layout.home_pages {
        most("kept pages", pages, MAX_ICONS)?;
        each(pages, |page| ids(page))?;
    }
    Ok(())
}

fn session(session: &Session) -> Checked {
    most("kept windows", &session.windows, MAX_WINDOWS)?;
    most("kept desktops", &session.desktops, MAX_WINDOWS)?;
    most("kept places", &session.space_order, 2 * MAX_WINDOWS)?;
    each(&session.desktops, |name| id(name))?;
    each(&session.space_order, |name| id(name))?;
    one_line("the name of a space", &session.active_stage, MAX_ID)?;
    each(&session.windows, |window| {
        id(&window.id)?;
        id(&window.target)?;
        label(&window.snap)?;
        label(&window.desktop_space_id)?;
        let place = |x, y, w, h| rect(&Rect { x, y, w, h });
        place(window.x, window.y, window.width, window.height)?;
        place(
            window.restore_x,
            window.restore_y,
            window.restore_width,
            window.restore_height,
        )
    })
}

impl Scene {
    pub fn check(&self) -> Checked {
        page(&self.page)?;
        most("windows", &self.windows, MAX_WINDOWS)?;
        most("rails", &self.rails, MAX_PANELS)?;
        most("icons", &self.icons, MAX_ICONS)?;
        most("items in the Dock", &self.dock.items, MAX_ICONS)?;
        most("panels", &self.panels, MAX_PANELS)?;
        most("wishes", &self.wishes, MAX_WISHES)?;
        most("keys", &self.keys, 64)?;
        most("places to drop on", &self.desk.snaps, 16)?;
        one_line("the name of a space", &self.space.id, MAX_ID)?;
        label(&self.space.before)?;
        label(&self.space.next)?;
        for snap in &self.desk.snaps {
            id(&snap.id)?;
            rect(&snap.edge)?;
            rect(&snap.to)?;
        }

        label(&self.bar.title)?;
        most("menus", &self.bar.menus, MAX_MENUS + 1)?;
        most("buttons of the bar", &self.bar.items, 16)?;
        each(&self.bar.menus, cell)?;
        each(&self.bar.items, cell)?;
        cell(&Cell {
            // An empty scene has no menu yet.
            kind: CellKind::Text,
            ..self.bar.home.clone()
        })?;

        let mut known = std::collections::HashSet::new();
        for window in &self.windows {
            id(&window.id)?;
            id(&window.app)?;
            label(&window.title)?;
            rect(&window.place)?;
            rect(&window.free)?;
            window.tile.as_ref().map_or(Ok(()), rect)?;
            start(&window.start)?;
            note(&window.note)?;
            if !known.insert(&window.id) {
                return Err(format!("two windows are called {}", window.id));
            }
        }
        for rail in &self.rails {
            id(&rail.id)?;
            id(&rail.app)?;
            label(&rail.title)?;
            start(&rail.start)?;
            note(&rail.note)?;
            most("buttons of a rail", &rail.buttons, 8)?;
            each(&rail.buttons, cell)?;
            if !known.insert(&rail.id) {
                return Err(format!("two rails are called {}", rail.id));
            }
        }
        for spot in &self.icons {
            id(&spot.id)?;
            label(&spot.label)?;
            icon(&spot.icon)?;
            px(spot.x)?;
            px(spot.y)?;
        }
        for item in &self.dock.items {
            id(&item.id)?;
            label(&item.label)?;
            words(&item.says)?;
            label(&item.badge)?;
            icon(&item.icon)?;
        }
        if let Some(home) = &self.home {
            if home.pages.iter().map(Vec::len).sum::<usize>() > MAX_ICONS {
                return Err(format!("there are more than {MAX_ICONS} tiles"));
            }
            most("pages", &home.pages, MAX_ICONS)?;
            for tile in home.pages.iter().flatten() {
                id(&tile.id)?;
                label(&tile.label)?;
                icon(&tile.icon)?;
            }
        }
        let mut cells = 0;
        for panel in &self.panels {
            id(&panel.id)?;
            label(&panel.label)?;
            panel.near.as_deref().map_or(Ok(()), id)?;
            panel.chosen.as_deref().map_or(Ok(()), id)?;
            if let Some(field) = &panel.field {
                id(&field.id)?;
                label(&field.label)?;
                label(&field.text)?;
            }
            most("parts of a panel", &panel.parts, 64)?;
            for part in &panel.parts {
                label(&part.label)?;
                each(&part.cells, cell)?;
                cells += part.cells.len();
            }
        }
        if cells > MAX_CELLS {
            return Err(format!("the panels have more than {MAX_CELLS} cells"));
        }
        for toast in self.toast.iter().chain(&self.reminder) {
            id(&toast.id)?;
            id(&toast.close)?;
            label(&toast.title)?;
            words(&toast.text)?;
            cell(&toast.button)?;
        }
        if let Some(moving) = &self.moving {
            id(&moving.id)?;
            label(&moving.text)?;
        }
        label(&self.icons_note)?;
        self.focus.as_deref().map_or(Ok(()), id)?;
        words(&self.say)?;
        let mut last = 0;
        for wish in &self.wishes {
            if wish.id <= last {
                return Err("a wish has the number of an earlier one".into());
            }
            last = wish.id;
            match &wish.want {
                Want::Close { id: name }
                | Want::Again { id: name }
                | Want::Rail { id: name, .. }
                | Want::SaveRecoveryKit { id: name } => id(name)?,
                Want::Turn {
                    id: name,
                    start: with,
                } => {
                    id(name)?;
                    start(with)?;
                }
                Want::Tab { app, start: with } => {
                    id(app)?;
                    start(with)?;
                }
                Want::Command { id: name, command } => {
                    id(name)?;
                    label(command)?;
                }
                Want::Keep(keep) => {
                    keep.layout.as_ref().map_or(Ok(()), layout)?;
                    keep.session.as_ref().map_or(Ok(()), session)?;
                    if let Some(recent) = &keep.recent {
                        most("kept apps", recent, 32)?;
                        each(recent, |name| id(name))?;
                    }
                }
                Want::Find(text) => label(text)?,
                Want::Look(LookChange::AccentCustom(text)) => colour(text)?,
                Want::Look(_) | Want::Sound(_) | Want::Lock | Want::HomeKeys | Want::SignOut => {}
            }
        }
        Ok(())
    }

    /// The bytes of a scene that is within the limits.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.check()?;
        let bytes = serde_json::to_vec(self).map_err(|err| err.to_string())?;
        if bytes.len() > MAX_SCENE {
            return Err(format!("a scene has more than {MAX_SCENE} bytes"));
        }
        Ok(bytes)
    }

    /// The scene in these bytes. Home takes nothing else from a view.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_SCENE {
            return Err(format!("a scene has more than {MAX_SCENE} bytes"));
        }
        let scene: Self = serde_json::from_slice(bytes).map_err(|err| err.to_string())?;
        scene.check()?;
        Ok(scene)
    }
}

impl Want {
    /// Leaving, locking and keys are for a person, never for a program.
    pub fn needs_the_person(&self) -> bool {
        matches!(
            self,
            Self::Lock
                | Self::HomeKeys
                | Self::SignOut
                | Self::SaveRecoveryKit { .. }
                | Self::Command { .. }
                | Self::Look(_)
        ) || matches!(
            self,
            Self::Turn {
                start: Start::Thing { .. },
                ..
            }
        )
    }
}

impl Turn {
    pub fn check(&self) -> Checked {
        page(&self.page)?;
        most("things in one turn", &self.told, MAX_TOLD)?;
        each(&self.told, |told| match told {
            Told::Screen(screen) => {
                px(screen.w)?;
                px(screen.h)?;
                px(screen.tiles_h)?;
                if screen.w < 1 || screen.h < 1 {
                    return Err("a screen has a size".into());
                }
                Ok(())
            }
            Told::Facts(facts) => facts.check(),
            Told::Kept(kept) => {
                kept.layout.as_ref().map_or(Ok(()), layout)?;
                kept.session.as_ref().map_or(Ok(()), session)?;
                most("kept apps", &kept.recent, 32)?;
                each(&kept.recent, |name| id(name))
            }
            Told::Did(did) => did.check(),
            Told::Asked(asked) => {
                id(&asked.app)?;
                label(&asked.title)?;
                start(&asked.start)
            }
            Told::Content { id: name, now } => {
                id(name)?;
                match now {
                    ContentNow::Open { title } => label(title),
                    ContentNow::Refused { words: text, .. } => words(text),
                    ContentNow::Fits { w, h } => rect(&Rect::new(0, 0, *w, *h)),
                    _ => Ok(()),
                }
            }
            Told::Menus { id: name, menus } => {
                id(name)?;
                most("menus", menus, MAX_MENUS)?;
                each(menus, |menu| {
                    label(&menu.title)?;
                    most("items of a menu", &menu.items, MAX_MENU_ITEMS)?;
                    each(&menu.items, |item| {
                        label(&item.label)?;
                        label(&item.command)
                    })
                })
            }
            Told::Found(found) => {
                label(&found.text)?;
                most("files found", &found.files, MAX_FOUND)?;
                each(&found.files, place)
            }
            Told::Done { .. } => Ok(()),
        })
    }

    /// The turn in the bytes of a message, for the view and for Home.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_TURN {
            return Err(format!("a turn has more than {MAX_TURN} bytes"));
        }
        let message: Message = serde_json::from_slice(bytes).map_err(|err| err.to_string())?;
        message.home_desk.check()?;
        Ok(message.home_desk)
    }
}

impl Did {
    fn check(&self) -> Checked {
        match self {
            Self::Press { id: name, .. }
            | Self::Double { id: name }
            | Self::Over { id: name }
            | Self::Into { id: name }
            | Self::Passed { id: name } => id(name),
            Self::Menu { id: name, x, y } => {
                name.as_deref().map_or(Ok(()), id)?;
                px(*x)?;
                px(*y)
            }
            Self::Type { id: name, text } | Self::Send { id: name, text } => {
                id(name)?;
                label(text)
            }
            Self::Place { id: name, to } => {
                id(name)?;
                rect(to)
            }
            Self::Drop { id: name, on, x, y } => {
                id(name)?;
                on.as_deref().map_or(Ok(()), id)?;
                px(*x)?;
                px(*y)
            }
            Self::Sweep { ids } => {
                most("icons", ids, MAX_ICONS)?;
                each(ids, |name| id(name))
            }
            Self::Key(_)
            | Self::Away
            | Self::Back
            | Self::Swipe(_)
            | Self::Edge { .. }
            | Self::Icons { .. } => Ok(()),
        }
    }
}

impl Facts {
    fn check(&self) -> Checked {
        label(&self.person)?;
        label(&self.this_home)?;
        label(&self.version)?;
        label(&self.update_says)?;
        most("apps with a tab of their own", &self.tabs, 32)?;
        each(&self.tabs, |app| id(app))?;
        most("apps", &self.apps, MAX_ICONS)?;
        each(&self.apps, |app| {
            id(&app.id)?;
            label(&app.title)?;
            words(&app.about)
        })?;
        most("things", &self.things, MAX_ICONS)?;
        each(&self.things, |thing| {
            id(&thing.id)?;
            label(&thing.name)?;
            label(&thing.about)?;
            id(&thing.opens)?;
            most("uses of a thing", &thing.can, 8)
        })?;
        most("news", &self.news, MAX_NEWS)?;
        each(&self.news, |news| {
            id(&news.id)?;
            label(&news.app)?;
            label(&news.title)?;
            words(&news.text)
        })?;
        most("places", &self.places, MAX_ICONS)?;
        each(&self.places, place)?;
        colour(&self.look.accent_custom)
    }
}

fn place(place: &PlaceFact) -> Checked {
    id(&place.id)?;
    id(&place.app)?;
    label(&place.title)?;
    label(&place.detail)?;
    label(&place.words)?;
    icon(&place.icon)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        Facts {
            look: Look {
                accent_custom: "#4f7fff".into(),
                ..Look::default()
            },
            ..Facts::default()
        }
    }

    fn turn(told: Told) -> Turn {
        Turn {
            page: "page-1".into(),
            turn: 1,
            told: vec![told],
        }
    }

    fn whole() -> Scene {
        Scene {
            page: "page-1".into(),
            ..Scene::default()
        }
    }

    fn window(name: &str) -> Window {
        Window {
            id: name.into(),
            app: "library".into(),
            title: "Library".into(),
            start: Start::Nothing,
            place: Rect::new(8, 8, 400, 300),
            placed: Placed::Free,
            free: Rect::new(8, 8, 400, 300),
            shown: true,
            focused: false,
            chrome: Chrome::Standard,
            moves: true,
            closing: Closing::No,
            note: None,
            tile: None,
        }
    }

    #[test]
    fn a_scene_comes_back_as_it_was() {
        let mut scene = Scene {
            page: "page-1".into(),
            turn: 7,
            windows: vec![window("w1"), window("w2")],
            keys: vec![Key::Search, Key::Escape],
            ..Scene::default()
        };
        scene.windows[1].start = Start::Thing {
            id: "localhost://Users/self/Desktop/a.md".into(),
            r#use: ThingUse::Open,
        };
        scene.wishes.push(Wish {
            id: 1,
            because: 7,
            want: Want::Close { id: "w1".into() },
        });
        let bytes = scene.encode().unwrap();
        assert_eq!(Scene::decode(&bytes).unwrap(), scene);
    }

    #[test]
    fn what_is_not_in_the_contract_is_refused() {
        for bytes in [
            &b"{}"[..],
            br#"{"turn":1}"#,
            b"not a scene",
            br#"{"home_desk":{"page":"a","turn":1,"told":[],"token":"x"}}"#,
            br#"{"home_desk":{"page":"a/b","turn":1,"told":[]}}"#,
        ] {
            assert!(Scene::decode(bytes).is_err());
            assert!(Turn::decode(bytes).is_err());
        }
        let mut scene = serde_json::to_value(whole()).unwrap();
        assert!(Scene::decode(&serde_json::to_vec(&scene).unwrap()).is_ok());
        scene["html"] = "<b>".into();
        assert!(Scene::decode(&serde_json::to_vec(&scene).unwrap()).is_err());
        let told = br#"{"home_desk":{"page":"a","turn":1,"told":[{"open":"x"}]}}"#;
        assert!(Turn::decode(told).is_err());
        assert!(Turn::decode(br#"{"home_desk":{"page":"a","turn":1,"told":[]}}"#).is_ok());
    }

    #[test]
    fn every_limit_of_a_scene_is_kept() {
        assert!(whole().check().is_ok());
        assert!(Scene::default().check().is_err(), "a scene is for a page");
        let long = "a".repeat(MAX_LINE + 1);
        let cell = |name: &str| Cell {
            id: name.into(),
            ..Cell::default()
        };
        let broken: Vec<(&str, Scene)> = vec![
            ("windows", {
                let windows = (0..=MAX_WINDOWS).map(|n| window(&format!("w{n}")));
                Scene {
                    windows: windows.collect(),
                    ..whole()
                }
            }),
            ("called", {
                Scene {
                    windows: vec![window("w"), window("w")],
                    ..whole()
                }
            }),
            ("no name", {
                Scene {
                    windows: vec![window("")],
                    ..whole()
                }
            }),
            ("place on a screen", {
                let mut window = window("w");
                window.place.x = Px::MIN;
                Scene {
                    windows: vec![window],
                    ..whole()
                }
            }),
            ("less than nothing", {
                let mut window = window("w");
                window.free.w = -1;
                Scene {
                    windows: vec![window],
                    ..whole()
                }
            }),
            ("control character", {
                let mut window = window("w");
                window.title = "a\nb".into();
                Scene {
                    windows: vec![window],
                    ..whole()
                }
            }),
            ("a label", {
                let mut scene = whole();
                scene.bar.title = long.clone();
                scene
            }),
            ("no name", {
                let mut scene = whole();
                scene.bar.items = vec![cell("")];
                scene
            }),
            ("cells", {
                let part = Part {
                    cells: vec![cell("a"); MAX_CELLS + 1],
                    ..Part::default()
                };
                let mut scene = whole();
                scene.panels.push(Panel {
                    id: "p".into(),
                    kind: PanelKind::Menu,
                    label: String::new(),
                    near: None,
                    at: None,
                    modal: false,
                    field: None,
                    parts: vec![part],
                    chosen: None,
                });
                scene
            }),
            ("earlier one", {
                let wish = |id| Wish {
                    id,
                    because: 0,
                    want: Want::Lock,
                };
                Scene {
                    wishes: vec![wish(2), wish(2)],
                    ..whole()
                }
            }),
            ("colour", {
                let want = Want::Look(LookChange::AccentCustom("red".into()));
                Scene {
                    wishes: vec![Wish {
                        id: 1,
                        because: 1,
                        want,
                    }],
                    ..whole()
                }
            }),
        ];
        for (why, scene) in broken {
            let error = scene.check().unwrap_err();
            assert!(error.contains(why), "{why}: {error}");
            assert!(scene.encode().is_err());
        }
    }

    /// Each part can be within its limit and the whole be too large.
    #[test]
    fn a_scene_and_a_turn_have_a_limit_as_a_whole() {
        let cell = Cell {
            id: "a".into(),
            detail: "b".repeat(MAX_TEXT),
            ..Cell::default()
        };
        let mut scene = whole();
        scene.panels = vec![Panel {
            id: "p".into(),
            kind: PanelKind::Card,
            label: String::new(),
            near: None,
            at: None,
            modal: false,
            field: None,
            parts: vec![Part {
                cells: vec![cell; 300],
                ..Part::default()
            }],
            chosen: None,
        }];
        scene.check().expect("every part is within its limit");
        assert!(scene.encode().unwrap_err().contains("bytes"));
        let bytes = serde_json::to_vec(&scene).unwrap();
        assert!(bytes.len() > MAX_SCENE);
        assert!(Scene::decode(&bytes).unwrap_err().contains("bytes"));

        let menu = AppMenu {
            title: "a".into(),
            items: Vec::new(),
        };
        let home_desk = turn(Told::Menus {
            id: "w".into(),
            menus: vec![menu],
        });
        let mut bytes = serde_json::to_vec(&Message { home_desk }).unwrap();
        Turn::decode(&bytes).unwrap();
        bytes.resize(MAX_TURN + 1, b' ');
        assert!(Turn::decode(&bytes).unwrap_err().contains("bytes"));
    }

    #[test]
    fn every_limit_of_a_turn_is_kept() {
        let ok = |told: Told| turn(told).check().is_ok();
        assert!(ok(Told::Facts(Box::new(facts()))));
        assert!(!ok(Told::Facts(Box::default())));
        let screen = |w, h| {
            Told::Screen(Screen {
                w,
                h,
                ..Screen::default()
            })
        };
        assert!(ok(screen(390, 700)));
        assert!(!ok(screen(0, 700)));
        assert!(!ok(screen(MAX_PX + 1, 700)));
        let typed = |text: String| {
            Told::Did(Did::Type {
                id: "search".into(),
                text,
            })
        };
        assert!(ok(typed("Notes".into())));
        assert!(!ok(typed("a".repeat(MAX_LINE + 1))));
        assert!(!ok(typed("a\u{0}".into())));
        assert!(!ok(Told::Did(Did::Into { id: String::new() })));
        assert!(!ok(Told::Menus {
            id: "w1".into(),
            menus: vec![
                AppMenu {
                    title: "File".into(),
                    items: vec![]
                };
                MAX_MENUS + 1
            ],
        }));
        let many = Turn {
            page: "page-1".into(),
            turn: 1,
            told: vec![Told::Did(Did::Away); MAX_TOLD + 1],
        };
        assert!(many.check().is_err());
    }

    #[test]
    fn the_file_of_an_earlier_home_is_read_as_it_is() {
        let file = r#"{"taskbar":["library"],"desktop":{"library":{"x":12,"y":116}},
            "desktopLabels":{"library":"My files"},"desktopHidden":["wallet"],
            "desktopIconsVisible":false,"setupReminderDismissed":true,
            "homeDock":["browser"],"homePages":[["people"]]}"#;
        let layout: Layout = serde_json::from_str(file).unwrap();
        assert_eq!(layout.desktop["library"], Spot { x: 12, y: 116 });
        assert!(!layout.desktop_icons_visible && layout.setup_reminder_dismissed);
        let again = serde_json::to_value(&layout).unwrap();
        let mut written: serde_json::Value = serde_json::from_str(file).unwrap();
        written["firstWishDue"] = false.into();
        assert_eq!(again, written);
        let fresh: Layout = serde_json::from_str("{}").unwrap();
        assert_eq!(fresh, Layout::default());
        assert!(serde_json::to_value(fresh)
            .unwrap()
            .get("homeDock")
            .is_none());
    }

    #[test]
    fn leaving_and_locking_are_for_a_person() {
        for want in [Want::SignOut, Want::Lock, Want::HomeKeys] {
            assert!(want.needs_the_person());
        }
        let bin = Want::Turn {
            id: "w1".into(),
            start: Start::Thing {
                id: "bin".into(),
                r#use: ThingUse::EmptyBin,
            },
        };
        assert!(bin.needs_the_person());
        for want in [
            Want::Close { id: "w1".into() },
            Want::Keep(Box::default()),
            Want::Sound(Sound::Bin),
        ] {
            assert!(!want.needs_the_person());
        }
    }
}
