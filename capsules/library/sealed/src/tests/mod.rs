//! Library against a Home of the tests, as a person uses it: they press what
//! the screen shows, and nothing else.

mod answers;
mod everyday;
mod fake;
mod files;
mod folders;
mod photos;
mod screens;

use std::cell::RefCell;
use std::rc::Rc;

use elastos_capsule_os::fake::drive;
use elastos_capsule_os::v3::words::{Body, Element, Menu, RowsLook};
use elastos_capsule_os::v3::{
    run, Dropped, Event, FileRef, FormValue, Happening, MenuItem, Tone, Value as Written,
    WindowWidth,
};
use serde_json::{json, Value};

use fake::{Fake, Seat, ROOT};

use crate::folder::row_named;
use crate::Library;

pub struct Stage {
    pub app: Library,
    pub home: Fake,
}

pub fn docs(name: &str) -> String {
    format!("{ROOT}/Documents/{name}")
}

/// Documents with one of each.
pub fn some_files() -> Fake {
    let mut home = Fake::new();
    home.folder(&docs("Letters"));
    home.file(&docs("Letters/one.txt"), "text/plain", b"one");
    home.folder(&docs("Album"));
    home.file(&docs("notes.md"), "text/plain", b"# Notes\r\nFirst");
    home.file(&docs("sea.png"), "image/png", b"\x89PNG picture");
    home.file(&docs("report.pdf"), "application/pdf", &[7; 3_000]);
    home.file(&docs("backup.zip"), "application/zip", b"zip");
    home.put(&docs("shortcut"), "link", "inode/symlink", b"");
    home
}

impl Stage {
    pub fn with(home: Fake, start: Value) -> Self {
        let mut stage = Self {
            app: Library::default(),
            home,
        };
        stage
            .home
            .events
            .push_back(Event::Started(start.to_string().into_bytes()));
        stage.settle();
        stage
    }

    pub fn of(home: Fake) -> Self {
        Self::with(home, json!({}))
    }

    /// Home says nothing to an app that it opens without a start value.
    pub fn without_a_word(home: Fake) -> Self {
        let mut stage = Self {
            app: Library::default(),
            home,
        };
        stage.settle();
        stage
    }

    /// Home tells the running app a start value.
    pub fn started(&mut self, start: Value) {
        let start = start.to_string().into_bytes();
        self.home.events.push_back(Event::Started(start));
        self.settle();
    }

    /// Let the app and Home go on until both wait for the person.
    pub fn settle(&mut self) {
        let home = Rc::new(RefCell::new(std::mem::take(&mut self.home)));
        let mut seat = Seat(home.clone());
        let answer = drive(run(&mut self.app, &mut seat.clone(), &mut seat));
        drop(seat);
        self.home = Rc::try_unwrap(home)
            .ok()
            .expect("the app let go of Home")
            .into_inner();
        answer.unwrap();
    }

    pub fn event(&mut self, window: u32, press: Option<u64>, what: Happening) {
        self.home.event(window, press, what);
        self.settle();
    }

    pub fn body(&self, window: u32, id: &str) -> Option<&Body> {
        let screen = self.home.screens.get(&window)?;
        screen
            .iter()
            .find(|element| element.id == id)
            .map(|element| &element.body)
    }

    pub fn elements(&self) -> &[Element] {
        &self.home.screens[&0]
    }

    pub fn menu(&self, window: u32, id: &str) -> Vec<MenuItem> {
        match self.body(window, id) {
            Some(Body::Menu(Menu { items, .. })) => items.clone(),
            _ => Vec::new(),
        }
    }

    /// The names of the items in a menu.
    pub fn items(&self, menu: &str) -> Vec<String> {
        self.menu(0, menu).into_iter().map(|item| item.id).collect()
    }

    /// Press a button, or an item in a menu that a button opens.
    pub fn press(&mut self, id: &str) {
        self.press_in(0, id);
    }

    pub fn press_in(&mut self, window: u32, id: &str) {
        let screen = &self.home.screens[&window];
        let button = screen.iter().any(|it| it.id == id && matches!(&it.body, Body::Button(button) if button.enabled && button.menu.is_none()));
        let opens = |menu: &str| {
            screen.iter().any(|it| match &it.body {
                Body::Button(button) => button.menu.as_deref() == Some(menu),
                Body::Menu(other) => other
                    .items
                    .iter()
                    .any(|item| item.menu.as_deref() == Some(menu)),
                _ => false,
            })
        };
        let item = screen.iter().any(|it| match &it.body {
            Body::Menu(menu) => {
                opens(&it.id)
                    && menu
                        .items
                        .iter()
                        .any(|item| item.id == id && item.enabled && item.menu.is_none())
            }
            _ => false,
        });
        assert!(button || item, "a person finds nothing named {id} to press");
        let press = self.home.press();
        self.event(window, Some(press), Happening::Pressed(id.into()));
    }

    /// The rows of a list, as Home asks for them.
    pub fn rows(&mut self, window: u32, list: &str) -> Vec<(String, Vec<String>)> {
        let Some(Body::Rows(rows)) = self.body(window, list).cloned() else {
            panic!("there is no list {list}")
        };
        let mut first = 0;
        while first < rows.total {
            self.event(
                window,
                None,
                Happening::RowsWanted(list.into(), rows.version, first, 200),
            );
            first += 200;
        }
        let Some((version, kept)) = self.home.rows.get(&(window, list.into())) else {
            return Vec::new();
        };
        if rows.total == 0 {
            return Vec::new();
        }
        assert_eq!(
            (*version, kept.len()),
            (rows.version, rows.total as usize),
            "every row comes"
        );
        assert!(matches!(
            rows.look,
            RowsLook::Table | RowsLook::List | RowsLook::Tiles
        ));
        let words = |cell: &Vec<elastos_capsule_os::v3::Span>| {
            cell.iter()
                .map(|span| span.text.clone())
                .collect::<String>()
        };
        kept.values()
            .map(|row| (row.key.clone(), row.cells.iter().map(words).collect()))
            .collect()
    }

    pub fn names_in(&mut self, window: u32) -> Vec<String> {
        self.rows(window, "files")
            .into_iter()
            .map(|(_, mut cells)| cells.remove(0))
            .collect()
    }

    pub fn names(&mut self) -> String {
        self.names_in(0).join(" ")
    }

    pub fn row(&mut self, list: &str, name: &str) -> String {
        let rows = self.rows(0, list);
        let row = rows.into_iter().find(|(_, cells)| cells[0] == name);
        row.unwrap_or_else(|| panic!("{name} is not in the list")).0
    }

    pub fn open(&mut self, name: &str) {
        let (row, press) = (self.row("files", name), self.home.press());
        self.event(0, Some(press), Happening::RowOpened("files".into(), row));
    }

    pub fn go(&mut self, place: &str) {
        let row = self.row("places", place);
        self.event(0, None, Happening::RowsChosen("places".into(), vec![row]));
    }

    pub fn choose(&mut self, names: &[&str]) {
        let rows = names.iter().map(|name| self.row("files", name)).collect();
        self.event(0, None, Happening::RowsChosen("files".into(), rows));
    }

    /// Choose these and take this item of their menu.
    pub fn act(&mut self, names: &[&str], item: &str) {
        self.choose(names);
        let there = self
            .menu(0, "item-menu")
            .into_iter()
            .chain(self.menu(0, "with-menu"))
            .find(|other| other.id == item);
        assert!(
            there.is_some_and(|item| item.enabled && item.menu.is_none()),
            "the menu has no {item}: {:?}",
            self.items("item-menu")
        );
        let (row, press) = (self.row("files", names[0]), self.home.press());
        self.event(
            0,
            Some(press),
            Happening::RowPressed("files".into(), row, item.into()),
        );
    }

    /// Take this item of the menu that Home opens from the end of a row. The
    /// row does not become a chosen one by that.
    pub fn act_on_row(&mut self, name: &str, item: &str) {
        assert!(self.items("item-menu").contains(&item.into()), "{item}");
        let (row, press) = (self.row("files", name), self.home.press());
        let what = Happening::RowPressed("files".into(), row, item.into());
        self.event(0, Some(press), what);
    }

    /// Press the stop of the only work under way.
    pub fn stop(&mut self) {
        let works = self.elements().iter().map(|it| it.id.clone());
        let mut works = works.filter(|id| id.starts_with("work-"));
        let (work, more) = (works.next().unwrap(), works.next());
        drop(works);
        assert_eq!(more, None);
        self.event(0, None, Happening::Left(work));
    }

    pub fn drop_on(&mut self, names: &[&str], list: &str, onto: &str) {
        let rows = names.iter().map(|name| self.row("files", name)).collect();
        let onto = self.row(list, onto);
        let dropped = Dropped::Rows("files".into(), rows);
        self.event(
            0,
            None,
            Happening::DroppedOn(list.into(), Some(onto), dropped),
        );
    }

    pub fn upload(&mut self, files: &[(&str, &[u8])]) {
        assert!(
            matches!(self.body(0, "upload"), Some(Body::FileButton(_))),
            "there is a button for files"
        );
        let files: Vec<FileRef> = files
            .iter()
            .map(|(name, bytes)| self.home.device_file(name, bytes))
            .collect();
        let press = self.home.press();
        self.event(
            0,
            Some(press),
            Happening::FilesChosen("upload".into(), files),
        );
    }

    pub fn said(&self) -> &str {
        match self.body(0, "said") {
            Some(Body::Status(status)) => &status.text,
            _ => "",
        }
    }

    pub fn bad(&self) -> bool {
        matches!(self.body(0, "said"), Some(Body::Status(status)) if status.tone == Tone::Bad)
    }

    pub fn dialog(&self) -> Option<&str> {
        match self.body(0, "dialog") {
            Some(Body::Dialog(dialog)) => Some(&dialog.title),
            _ => None,
        }
    }

    pub fn write_name(&mut self, name: &str) {
        assert!(
            self.dialog().is_some() && self.home.focused.last().is_some_and(|id| id == "d-name")
        );
        let value = FormValue {
            id: "d-name".into(),
            value: Written::Text(name.into()),
        };
        self.event(0, None, Happening::FormSent("d-form".into(), vec![value]));
    }

    pub fn field(&self, id: &str) -> (&str, &str) {
        match self.body(0, id) {
            Some(Body::Field(field)) => (&field.value, &field.problem),
            _ => panic!("there is no field {id}"),
        }
    }

    pub fn close_dialog(&mut self) {
        assert!(self.dialog().is_some());
        self.event(0, None, Happening::Left("dialog".into()));
    }

    pub fn search(&mut self, words: &str) {
        assert!(matches!(self.body(0, "search"), Some(Body::Field(_))));
        self.event(0, None, Happening::Typed("search".into(), words.into()));
    }

    /// Everything the texts of the window say.
    pub fn words(&self) -> String {
        let mut words = String::new();
        for element in self.elements() {
            match &element.body {
                Body::Text(text) => text
                    .spans
                    .iter()
                    .for_each(|span| words += &format!("{} ", span.text)),
                Body::Status(status) => words += &format!("{} ", status.text),
                Body::Progress(progress) => words += &format!("{} ", progress.label),
                _ => {}
            }
        }
        words
    }

    pub fn hide(&mut self) {
        self.event(0, None, Happening::WindowHidden);
    }

    pub fn look(&mut self) {
        self.event(0, None, Happening::WindowShown(WindowWidth::Wide));
    }

    /// What is chosen in the first window, by its names.
    pub fn chosen_names(&self) -> Vec<String> {
        let chosen = self.app.0.windows[&0].chosen();
        chosen
            .iter()
            .map(|object| object.name.to_string())
            .collect()
    }

    pub fn chosen(&self) -> usize {
        match self.body(0, "files") {
            Some(Body::Rows(rows)) => {
                assert!(rows.chosen.iter().all(|row| row_named(row).is_some()));
                rows.chosen.len()
            }
            _ => 0,
        }
    }
}
