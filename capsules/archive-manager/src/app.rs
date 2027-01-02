//! The window of Archive. An event of the person and an answer of Home change
//! it, and may give something to ask. Nothing here calls Home. Home runs the app
//! once for each window, so an archive has a window of its own.

use std::collections::BTreeMap;

use elastos_capsule_os::v3::words::{Event, Happening, Row, Tone, WindowWidth};
use elastos_capsule_os::v3::Screen;
use serde_json::{json, Value};

use crate::archive::{self, Archive};
use crate::chooser::{self, Chooser, Chosen, For, Need, Object};
use crate::words::{label, note};

/// What Home answers this app about, for the file that the person opened.
const LIST: &str = "archive_entries";
const LOOK: &str = "archive_preview_entry";
const COPY: &str = "archive_extract_entries";
/// Home answers within 28 s, and says when it still works. A large archive may
/// take half an hour to read.
const PATIENCE: usize = 72;
const NO_ANSWER: &str = "Home did not answer. Try again.";
const STILL_COPIES: &str =
    "Home still copies files out of this archive. Open the other one when it is done.";

/// What the app needs of Home. A `tag` comes back with the answer.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// A question about an archive that the person opened.
    Archive {
        tag: u64,
        operation: &'static str,
        action: &'static str,
        params: Value,
    },
    /// An operation of Home's service `library`. The person allows the app to
    /// read it, or to `change` it.
    Library {
        tag: u64,
        operation: &'static str,
        change: bool,
        params: Value,
    },
    /// Opens another app, for the press of the person that asked for it.
    App {
        press: Option<u64>,
        app: &'static str,
    },
    /// The keyboard goes to this element.
    Focus(&'static str),
}

/// What an answer is for.
#[derive(Clone, Debug, PartialEq)]
enum About {
    List {
        from: u32,
        tries: usize,
    },
    Look {
        node: u32,
        number: u32,
        tries: usize,
    },
    Copy,
    Stop,
    Chooser,
    NewZip,
    /// Whether the person pressed for it and hears why not.
    Show {
        pressed: bool,
    },
}

struct Waiting {
    /// Of the archive or the chooser that asked.
    run: u64,
    about: About,
}

#[derive(Default)]
pub struct Archives {
    /// The window is as narrow as a phone.
    compact: bool,
    archive: Option<Archive>,
    chooser: Option<Chooser>,
    /// Said while there is no archive in the window.
    notice: Option<(String, Tone)>,
    /// A ZIP file that this app made and has not shown yet.
    made: Option<Object>,
    /// Home makes one now.
    making: bool,
    waiting: BTreeMap<u64, Waiting>,
    asks: Vec<Ask>,
    last: u64,
}

impl Archives {
    fn says(&mut self, said: String, tone: Tone) {
        match &mut self.archive {
            Some(archive) => archive.notice = Some((said, tone)),
            None => self.notice = Some((said, tone)),
        }
    }

    /// What Home is to be asked now, in this order.
    pub fn asks(&mut self) -> Vec<Ask> {
        std::mem::take(&mut self.asks)
    }

    fn next(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    fn wait(&mut self, run: u64, about: About) -> u64 {
        let tag = self.next();
        self.waiting.insert(tag, Waiting { run, about });
        tag
    }

    // -- an archive is opened -----------------------------------------------

    /// The start value, or what the person opened since then.
    pub fn message(&mut self, message: &[u8]) {
        let message: Value = serde_json::from_slice(message).unwrap_or_default();
        let Some(uri) = message["archive"].as_str().filter(|uri| !uri.is_empty()) else {
            return;
        };
        match &mut self.archive {
            // What is being copied is not disturbed.
            Some(archive) if archive.is_copying() => {
                if archive.uri != uri {
                    archive.notice = Some((STILL_COPIES.into(), Tone::Warning));
                }
            }
            _ => self.read(uri.to_string()),
        }
    }

    /// Why Home did not do what this window needed.
    pub fn refused(&mut self, why: String) {
        self.says(why, Tone::Bad);
    }

    fn read(&mut self, uri: String) {
        let run = self.next();
        let mut archive = Archive::new(uri, run);
        archive.set_compact(self.compact);
        self.archive = Some(archive);
        (self.chooser, self.notice, self.made) = (None, None, None);
        self.list(0, 0);
    }

    // -- questions about an archive -------------------------------------------

    fn ask(&mut self, about: About, operation: &'static str, mut params: Value) {
        let Some(archive) = self.archive.as_mut() else {
            return;
        };
        params["uri"] = json!(archive.uri);
        let run = archive.run;
        let action = if operation == COPY { "write" } else { "read" };
        let tag = self.wait(run, about);
        self.asks.push(Ask::Archive {
            tag,
            operation,
            action,
            params,
        });
    }

    fn list(&mut self, from: u32, tries: usize) {
        let Some(archive) = self.archive.as_mut() else {
            return;
        };
        let revision = if from == 0 {
            ""
        } else {
            archive.revision.as_str()
        };
        let params = json!({"from": from, "revision": revision});
        self.ask(About::List { from, tries }, LIST, params);
    }

    fn look(&mut self, node: u32, number: u32, tries: usize) {
        let Some(archive) = self.archive.as_mut() else {
            return;
        };
        let params = json!({"number": number, "revision": archive.revision});
        let about = About::Look {
            node,
            number,
            tries,
        };
        self.ask(about, LOOK, params);
    }

    /// Home's answer, or why there is none.
    pub fn told(&mut self, tag: u64, answer: Result<Value, String>) {
        let Some(waiting) = self.waiting.remove(&tag) else {
            return;
        };
        let Waiting { run, about } = waiting;
        match about {
            About::List { .. } | About::Look { .. } | About::Copy | About::Stop => {
                let same = |archive: &mut Archive| archive.run == run;
                if self.archive.as_mut().is_some_and(same) {
                    self.told_of_archive(about, answer);
                }
            }
            About::Chooser => {
                let chooser = self.chooser.as_mut();
                let chooser = chooser.filter(|chooser| chooser.run == run);
                if let Some(need) = chooser.and_then(|chooser| chooser.told(answer)) {
                    self.library(run, About::Chooser, need);
                }
            }
            About::NewZip => self.zip_made(answer),
            About::Show { pressed } => match answer {
                Ok(_) => self.made = None,
                Err(why) if pressed => self.says(why, Tone::Bad),
                // The button that opens it stays.
                Err(_) => {}
            },
        }
    }

    fn told_of_archive(&mut self, about: About, answer: Result<Value, String>) {
        let mut answer = answer.unwrap_or_else(|why| json!({"code": "no-answer", "message": why}));
        let ok = answer["status"] == "ok";
        let code = answer["code"].as_str().unwrap_or_default().to_string();
        let why = answer["message"].as_str().unwrap_or(NO_ANSWER).to_string();
        let (done, of) = (answer["done"].as_u64(), answer["of"].as_u64());
        let answer = answer["data"].take();
        let Some(archive) = self.archive.as_mut() else {
            return;
        };
        if about == About::Copy && code != "working" {
            self.waiting.retain(|_, old| old.about != About::Stop);
        }
        match about {
            About::List { from, tries }
            | About::Look {
                number: from,
                tries,
                ..
            } if !ok && code == "working" && tries < PATIENCE => match about {
                About::Look { node, .. } => self.look(node, from, tries + 1),
                _ => self.list(from, tries + 1),
            },
            About::List { from, .. } => match (ok, code.as_str()) {
                (true, _) => {
                    if let Some(from) = archive.listed(&answer) {
                        self.list(from, 0);
                    }
                }
                // It changed between two parts of the list.
                (_, "changed") if from > 0 => self.again(),
                _ => archive.failed(why),
            },
            // The copy has ended, or has not begun yet. Its next answer tells.
            About::Stop if !ok && code == "nothing" => archive.stop_missed(),
            About::Stop if !ok && !matches!(code.as_str(), "changed" | "not_opened") => {
                archive.stop_failed(why)
            }
            About::Copy if code == "working" => {
                let stop = archive.copied_so_far(done.unwrap_or(0), of.unwrap_or(0));
                self.ask(About::Copy, COPY, json!({"copying": "wait"}));
                if stop {
                    self.ask(About::Stop, COPY, json!({"copying": "stop"}));
                }
            }
            _ if !ok && code == "changed" => {
                match about {
                    About::Copy => archive.copy_is_over(),
                    About::Look { node, .. } => {
                        archive.looked(node, Err("This archive was changed.".into()));
                    }
                    _ => {}
                }
                archive.changed = true;
                // A copy that goes on stays in sight, with its Stop, until it
                // has ended.
                if !archive.is_copying() {
                    self.again();
                }
            }
            About::Look { node, .. } => {
                archive.looked(node, if ok { Ok(answer) } else { Err(why) })
            }
            About::Copy => {
                archive.copied(if ok { Ok(answer) } else { Err(why) });
                if archive.changed {
                    self.again();
                }
            }
            // The copy itself says how it ended.
            _ => {}
        }
    }

    /// Reads the archive again. What was said of it stays, such as how a copy
    /// ended, and so does what the person chooses for something else.
    fn again(&mut self) {
        let Some(before) = self.archive.take() else {
            return;
        };
        let (chooser, made) = (self.chooser.take(), self.made.take());
        self.read(before.uri);
        if let Some(archive) = &mut self.archive {
            (archive.notice, archive.changed) = (before.notice, before.changed);
        }
        // The question that a folder is chosen for is gone with the old list.
        self.chooser = chooser.filter(|chooser| chooser.what != For::Folder);
        self.made = made;
    }

    // -- the person's Library ---------------------------------------------------

    fn library(&mut self, run: u64, about: About, need: Need) {
        if about == About::Chooser {
            // One folder at a time. Back or Open can overtake the next page.
            self.waiting.retain(|_, old| old.about != About::Chooser);
        }
        let change = about == About::NewZip;
        let tag = self.wait(run, about);
        self.asks.push(Ask::Library {
            tag,
            operation: need.operation,
            change,
            params: need.params,
        });
    }

    fn choose(&mut self, what: For) {
        let run = self.next();
        let chooser = Chooser::new(what, run);
        let need = chooser.need();
        self.chooser = Some(chooser);
        self.library(run, About::Chooser, need);
    }

    /// Home opens it as a press on it in Library does, in a window of its own.
    fn show(&mut self, id: &str, pressed: bool) {
        let need = Need {
            operation: "show",
            params: json!({ "id": id }),
        };
        self.library(0, About::Show { pressed }, need);
    }

    fn confirmed(&mut self) {
        let Some(chosen) = self.chooser.as_ref().and_then(Chooser::chosen) else {
            return;
        };
        self.chooser = None;
        match chosen {
            Chosen::Folder { id, name } => {
                if let Some(archive) = &mut self.archive {
                    archive.other_folder(id, name);
                }
            }
            Chosen::Archive(object) => self.show(&object.id, true),
            Chosen::NewZip(ids) => {
                self.making = true;
                let need = Need {
                    operation: "compress",
                    params: json!({ "ids": ids }),
                };
                self.library(0, About::NewZip, need);
            }
        }
    }

    fn zip_made(&mut self, answer: Result<Value, String>) {
        self.making = false;
        let answer = match answer {
            Ok(answer) => answer,
            Err(why) => return self.says(why, Tone::Bad),
        };
        let text = |name: &str| {
            let text = answer["object"][name].as_str();
            text.unwrap_or_default().to_string()
        };
        let object = Object::made(text("id"), text("name"));
        if object.id.is_empty() {
            return self.says(NO_ANSWER.into(), Tone::Bad);
        }
        self.says(
            label("“", &object.name, "” is in your Library."),
            Tone::Good,
        );
        // Home opens it when the press for it is not long ago.
        self.show(&object.id, false);
        self.made = Some(object);
    }

    // -- what the person does -----------------------------------------------------

    pub fn hear(&mut self, event: &Event) {
        match &event.what {
            Happening::WindowShown(width) => {
                self.compact = *width == WindowWidth::Compact;
                if let Some(archive) = &mut self.archive {
                    archive.set_compact(self.compact);
                }
            }
            Happening::Pressed(id) if id == chooser::LIBRARY => {
                self.chooser = None;
                let (press, app) = (event.press, "library");
                self.asks.push(Ask::App { press, app });
            }
            Happening::Pressed(id) => self.pressed(id),
            Happening::Confirmed(id) if id == chooser::DIALOG => self.confirmed(),
            Happening::RowOpened(list, key) if list == chooser::LIST => self.row_opened(key),
            Happening::RowsChosen(list, keys) if list == chooser::LIST => {
                if let Some(chooser) = &mut self.chooser {
                    chooser.choose(keys);
                }
            }
            Happening::Left(id) if id == chooser::DIALOG => self.chooser = None,
            what => self.of_archive(what),
        }
    }

    fn row_opened(&mut self, key: &str) {
        let Some(chooser) = &mut self.chooser else {
            return;
        };
        let run = chooser.run;
        match chooser.opened(key) {
            Ok(Some(need)) => self.library(run, About::Chooser, need),
            Ok(None) => {}
            Err(object) => {
                self.chooser = None;
                self.show(&object.id, true);
            }
        }
    }

    fn pressed(&mut self, id: &str) {
        match id {
            "open" => return self.choose(For::Archive),
            "new" => return self.choose(For::NewZip),
            "extract.other" => return self.choose(For::Folder),
            "again" => return self.again(),
            "look.close" => return self.close_look(),
            "made.open" => {
                if let Some(id) = self.made.as_ref().map(|made| made.id.clone()) {
                    self.show(&id, true);
                }
                return;
            }
            chooser::UP => {
                let chooser = self.chooser.as_mut();
                let need = chooser.and_then(|chooser| Some((chooser.run, chooser.up()?)));
                if let Some((run, need)) = need {
                    self.library(run, About::Chooser, need);
                }
                return;
            }
            _ => {}
        }
        let Some(archive) = &mut self.archive else {
            return;
        };
        match id {
            "choose.all" => archive.choose_all(),
            "choose.none" => archive.choose_none(),
            "extract" => archive.ask_extract(),
            "look.extract" => archive.ask_extract_of_look(),
            _ => {}
        }
    }

    fn focus_list(&mut self) {
        self.asks.push(Ask::Focus(archive::ITEMS));
    }

    /// The button that the person pressed is gone, so the keyboard goes back to
    /// the list.
    fn close_look(&mut self) {
        if self.archive.as_mut().is_some_and(Archive::close_look) {
            self.focus_list();
        }
    }

    fn open(&mut self, key: &str) {
        let Some(archive) = &mut self.archive else {
            return;
        };
        let was = archive.is_looking();
        let look = archive.open(key);
        if !was && archive.is_looking() && !self.compact {
            // The list moves beside the file, and the keyboard with it.
            self.focus_list();
        }
        if let Some((node, number)) = look {
            self.look(node, number, 0);
        }
    }

    fn of_archive(&mut self, what: &Happening) {
        let archive = self.archive.as_mut();
        let Some(archive) = archive.filter(|archive| archive.is_ready()) else {
            return;
        };
        match what {
            Happening::Typed(id, words) if id == archive::SEARCH => archive.search(words),
            Happening::Typed(id, words) => archive.answer(id, words),
            Happening::Chosen(id, keys) => keys.iter().for_each(|key| archive.answer(id, key)),
            Happening::RowsChosen(_, keys) => archive.choose(keys),
            Happening::RowUnfolded(_, key, open) => archive.unfold(key, *open),
            Happening::RowPressed(_, key, item) => match item.as_str() {
                "row.choose" => archive.turn(key),
                "row.extract" => archive.ask_extract_of(key),
                _ => self.open(key),
            },
            Happening::RowOpened(_, key) => self.open(key),
            Happening::Confirmed(id) if id == archive::EXTRACT => {
                if let Some(body) = archive.extract() {
                    self.ask(About::Copy, COPY, body);
                }
            }
            Happening::Left(id) => match id.as_str() {
                archive::EXTRACT => archive.ask_nothing(),
                // The way back of a phone. Home's page has the keyboard on the
                // list by now, and the person may have gone on from there.
                archive::PANES => {
                    archive.close_look();
                }
                archive::COPYING if archive.stop() => {
                    self.ask(About::Stop, COPY, json!({"copying": "stop"}));
                }
                _ => {}
            },
            _ => {}
        }
    }

    // -- what the window shows ------------------------------------------------------

    pub fn screen(&self, page: &mut Screen) {
        match &self.archive {
            Some(archive) => {
                archive.page(page, self.chooser.is_none(), |page| self.news(page));
            }
            None => {
                nothing_open(page);
                self.news(page);
            }
        }
        if let Some(chooser) = &self.chooser {
            chooser.page(page);
        }
    }

    fn news(&self, page: &mut Screen) {
        if let Some((said, tone)) = &self.notice {
            page.status("notice", &note(said)).tone(*tone);
        }
        if self.making {
            page.status("made", "Making the ZIP file…");
        } else if let Some(object) = &self.made {
            page.button("made.open", &label("Open “", &object.name, "”"));
        }
    }

    /// The rows of a list from `first` on.
    pub fn rows(&self, list: &str, first: usize, count: usize) -> Vec<Row> {
        let rows = match list {
            chooser::LIST => self.chooser.as_ref().map(|it| it.rows(first, count)),
            _ => self.archive.as_ref().map(|it| it.rows(first, count)),
        };
        rows.unwrap_or_default()
    }
}

fn nothing_open(page: &mut Screen) {
    page.title("Archive");
    page.heading("title", 1, "No archive is open");
    let what =
        "Open a ZIP, TAR, TAR.GZ or TGZ file, or make a new ZIP file of what is in your Library.";
    page.text("what", what);
    page.row("start", |page| {
        page.button("open", "Open an archive…").primary();
        page.button("new", "New ZIP file…");
    });
}

#[cfg(test)]
#[path = "app_tests.rs"]
mod tests;
