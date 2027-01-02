//! A person looks through their Library for a folder to copy to, for another
//! archive, or for what goes into a new ZIP file. Home's service `library`
//! says what is there.

use elastos_capsule_os::v3::words::{Row, Span, Tone};
use elastos_capsule_os::v3::Screen;
use serde_json::{json, Value};

use crate::words::{items, label, named, note, size};

pub const DIALOG: &str = "chooser";
pub const LIST: &str = "chooser.list";
pub const UP: &str = "chooser.up";
/// Without the right to look into Library, a person goes there themselves.
pub const LIBRARY: &str = "chooser.library";
/// Home gives at most this many of a folder at once.
const PAGE: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum For {
    /// The folder that files are copied into.
    Folder,
    /// Another archive to look into.
    Archive,
    /// What goes into a new ZIP file.
    NewZip,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Object {
    pub id: String,
    pub name: String,
    folder: bool,
    archive: bool,
    size: Option<u64>,
}

/// What the person did needs this of Home's service.
#[derive(Clone, Debug, PartialEq)]
pub struct Need {
    pub operation: &'static str,
    pub params: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Chosen {
    Folder { id: String, name: String },
    Archive(Object),
    NewZip(Vec<String>),
}

pub struct Chooser {
    pub what: For,
    /// Which chooser this is. An answer to an earlier one does not count.
    pub run: u64,
    /// The folders on the way here, from the person's places on.
    trail: Vec<(String, String)>,
    objects: Vec<Object>,
    /// Objects of this folder that Home counted, shown here or not.
    seen: usize,
    version: u64,
    chosen: Vec<String>,
    busy: bool,
    problem: Option<String>,
}

fn is_archive(name: &str) -> bool {
    let name = name.to_lowercase();
    let endings = [".zip", ".tar", ".tar.gz", ".tgz"];
    endings.iter().any(|ending| name.ends_with(ending))
}

impl Object {
    /// A ZIP file that Home just made.
    pub fn made(id: String, name: String) -> Self {
        Self {
            id,
            name,
            folder: false,
            archive: true,
            size: None,
        }
    }
}

impl Chooser {
    pub fn new(what: For, run: u64) -> Self {
        Self {
            what,
            run,
            trail: Vec::new(),
            objects: Vec::new(),
            seen: 0,
            version: 1,
            chosen: Vec::new(),
            busy: true,
            problem: None,
        }
    }

    /// What to ask for the folder of now, from where its list ends.
    pub fn need(&self) -> Need {
        match self.trail.last() {
            None => Need {
                operation: "places",
                params: json!({}),
            },
            Some((id, _)) => Need {
                operation: "list",
                params: json!({"id": id, "from": self.seen, "max": PAGE}),
            },
        }
    }

    fn go(&mut self) -> Need {
        self.objects.clear();
        self.chosen.clear();
        self.seen = 0;
        self.version += 1;
        self.busy = true;
        self.problem = None;
        self.need()
    }

    /// Home's answer to [`Self::need`]. A long folder comes in parts.
    pub fn told(&mut self, answer: Result<Value, String>) -> Option<Need> {
        self.busy = false;
        let answer = match answer {
            Ok(answer) => answer,
            Err(why) => {
                self.problem = Some(why);
                return None;
            }
        };
        let of_places = self.trail.is_empty();
        let name = if of_places { "places" } else { "objects" };
        let list = answer[name].as_array().map_or(&[][..], Vec::as_slice);
        let known = self.objects.len();
        for row in list {
            let text = |name: &str| row[name].as_str().unwrap_or_default().to_string();
            let (id, name, kind) = (text("id"), text("name"), text("kind"));
            let object = Object {
                folder: of_places || kind == "folder",
                archive: row["viewer"] == "archive-manager" || is_archive(&name),
                size: row["size"].as_u64(),
                id,
                name,
            };
            // Nothing is kept in Trash, or taken from it.
            let bin = of_places && (kind == "trash" || object.id.ends_with("/.Trash"));
            let refused = bin || object.id.is_empty() || !row["blocked"].is_null();
            let fits = match self.what {
                For::Folder => object.folder,
                For::Archive => object.folder || object.archive,
                For::NewZip => object.folder || kind == "file",
            };
            if fits && !refused {
                self.objects.push(object);
            }
        }
        self.seen += list.len();
        if self.objects.len() != known {
            self.version += 1;
        }
        let total = answer["total"].as_u64().unwrap_or_default() as usize;
        let more = !of_places && !list.is_empty() && self.seen < total;
        self.busy = more;
        more.then(|| self.need())
    }

    fn object(&self, key: &str) -> Option<&Object> {
        self.objects.get(key.parse::<usize>().ok()?)
    }

    /// The person opened a row. A folder needs its list; an archive is chosen.
    pub fn opened(&mut self, key: &str) -> Result<Option<Need>, Object> {
        let Some(object) = self.object(key).cloned() else {
            return Ok(None);
        };
        if object.folder {
            self.trail.push((object.id, object.name));
            return Ok(Some(self.go()));
        }
        match self.what {
            For::Archive => Err(object),
            _ => Ok(None),
        }
    }

    pub fn up(&mut self) -> Option<Need> {
        self.trail.pop()?;
        Some(self.go())
    }

    pub fn choose(&mut self, keys: &[String]) {
        let known = keys.iter().filter(|key| self.object(key).is_some());
        self.chosen = known.cloned().collect();
    }

    /// What the confirm button stands for now.
    pub fn chosen(&self) -> Option<Chosen> {
        let mut objects = self.chosen.iter().filter_map(|key| self.object(key));
        match self.what {
            For::Folder => {
                let (id, _) = self.trail.last()?;
                let names = self.trail.iter().map(|(_, name)| name.as_str());
                Some(Chosen::Folder {
                    id: id.clone(),
                    name: names.collect::<Vec<_>>().join("/"),
                })
            }
            For::Archive => {
                let object = objects.next().filter(|object| !object.folder)?;
                Some(Chosen::Archive(object.clone()))
            }
            For::NewZip => {
                // A place of the person, such as Documents, is no file.
                let ids: Vec<_> = objects.map(|object| object.id.clone()).collect();
                let some = !ids.is_empty() && !self.trail.is_empty();
                some.then_some(Chosen::NewZip(ids))
            }
        }
    }

    pub fn rows(&self, first: usize, count: usize) -> Vec<Row> {
        let objects = self.objects.iter().enumerate().skip(first).take(count);
        let row = |(at, object): (usize, &Object)| {
            let note = object.size.filter(|_| !object.folder).map(size);
            let icon = match (object.folder, object.archive) {
                (true, _) => "folder",
                (_, true) => "archive",
                _ => "file",
            };
            let cells = [named(&object.name), String::new(), note.unwrap_or_default()];
            Row {
                key: at.to_string(),
                cells: cells.map(|text| vec![Span::plain(text)]).into(),
                icon: Some(icon.into()),
                enabled: true,
                ..Row::default()
            }
        };
        objects.map(row).collect()
    }

    pub fn page(&self, page: &mut Screen) {
        let (title, confirm) = match self.what {
            For::Folder => ("Copy to which folder?", "Choose this folder"),
            For::Archive => ("Open an archive", "Open"),
            For::NewZip => (
                "Choose what goes into the new ZIP file",
                "Make the ZIP file",
            ),
        };
        let ready = self.chosen().is_some() && (!self.busy || self.what == For::Folder);
        let dialog = page.dialog(DIALOG, title, |page| self.inside(page));
        dialog.confirm(confirm).enabled(ready);
    }

    fn inside(&self, page: &mut Screen) {
        let here = self.trail.last().map(|(_, name)| named(name));
        let place = here.as_deref().unwrap_or("Your places");
        page.row("chooser.way", |page| {
            if here.is_some() {
                page.button(UP, "Back").quiet().icon("back");
            }
            page.heading("chooser.here", 2, place);
        });
        let empty = match (self.busy, self.problem.is_some(), self.what) {
            (true, ..) => "Reading…",
            (_, true, _) => "Nothing to show.",
            (_, _, For::Folder) => "There is no folder in here.",
            (_, _, For::Archive) => "There is no archive and no folder in here.",
            (_, _, For::NewZip) => "This folder is empty.",
        };
        let list = page.list(
            LIST,
            &label("", place, ""),
            self.version,
            self.objects.len(),
        );
        let list = list.opens().empty(empty);
        match self.what {
            For::Folder => {}
            For::Archive => {
                list.choose_one(self.chosen.first().map(String::as_str));
            }
            For::NewZip => {
                list.choose_many(&self.chosen);
            }
        }
        let (said, tone) = match (&self.problem, self.chosen.len()) {
            (Some(why), _) => (why.clone(), Tone::Bad),
            (_, 0) if self.busy && here.is_none() => (
                "Home asks you once whether Archive may see your Library.".into(),
                Tone::Neutral,
            ),
            (_, 0) if here.is_none() => {
                ("Open a place to see what is in it.".into(), Tone::Neutral)
            }
            (_, 0) if self.busy => (
                format!("{} so far…", items(self.seen as u64)),
                Tone::Neutral,
            ),
            (_, 0) => (items(self.objects.len() as u64), Tone::Neutral),
            (_, some) => (format!("{} chosen", items(some as u64)), Tone::Neutral),
        };
        page.status("chooser.said", &note(&said)).tone(tone);
        if self.problem.is_some() && self.what != For::Folder {
            let there = match self.what {
                For::NewZip => {
                    "In Library, choose Compress to ZIP in the menu of a file or a folder."
                }
                _ => "In Library, open an archive, and it opens here.",
            };
            page.text("chooser.there", there);
            page.button(LIBRARY, "Go to Library").icon("open");
        }
    }
}
