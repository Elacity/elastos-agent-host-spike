//! One opened archive: what is known of it, and what its window shows.

use std::collections::BTreeSet;

use elastos_capsule_os::v3::words::{
    Badge, ColumnWidth, Group, MenuItem, Moment, MomentLook, OptionRow, Row, Span, TextRole, Tone,
    MAX_CHOSEN,
};
use elastos_capsule_os::v3::{Made, Screen};
use serde_json::{json, Value};

use crate::tree::{ranges, Entry, Node, Shown, Tree};
use crate::words::{
    count, items, label, named, note, number, one_block, one_line, readable, short, size,
};

/// Home notes the person's yes to this dialog before the app hears of it.
pub const EXTRACT: &str = "archive.extract";
pub const ITEMS: &str = "items";
pub const SEARCH: &str = "search";
pub const PANES: &str = "panes";
pub const COPYING: &str = "copying";
/// The key of a folder that the person looked up in their Library.
const OTHER: &str = "other-folder";
/// Bytes of a file's text in one element. A mark for a character that cannot
/// be shown is three bytes long.
const TEXT_BLOCK: usize = 60 * 1024;
const MOST_SEARCHED: usize = 1_000;
/// The files of a Space have another keeper, which only replaces.
const SPACES: &str = "localhost://WebSpaces";
const CHANGED: &str = "This archive was changed. This is what is in it now.";
const CHANGES_LATER: &str =
    "This archive was changed. What is in it now is shown when this copy is done.";

struct Rule {
    key: &'static str,
    label: &'static str,
    detail: &'static str,
}

const SAME_NAME: [Rule; 3] = [
    Rule {
        key: "keep_both",
        label: "Keep both",
        detail: "The file in the folder stays, and the new one gets another name.",
    },
    Rule {
        key: "replace",
        label: "Replace",
        detail: "The new file takes the place of the one in the folder.",
    },
    Rule {
        key: "skip",
        label: "Leave out",
        detail: "The file in the folder stays, and the new one is not copied.",
    },
];

pub enum Stage {
    Reading { have: usize, of: usize },
    Failed(String),
    Ready,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Chosen,
    Found,
    Everything,
}

impl What {
    fn key(self) -> &'static str {
        match self {
            Self::Chosen => "chosen",
            Self::Found => "found",
            Self::Everything => "everything",
        }
    }
}

struct Place {
    id: String,
    label: String,
}

/// The item in the second pane.
struct Look {
    node: u32,
    busy: bool,
    said: Option<String>,
    text: String,
}

/// Files that Home copies out now.
struct Copying {
    to: String,
    done: u64,
    of: u64,
    stopping: bool,
    /// Home knew no copy when Stop came.
    missed: bool,
}

pub struct Archive {
    pub uri: String,
    /// Which reading this is. An answer to an earlier one does not count.
    pub run: u64,
    pub name: String,
    pub revision: String,
    pub stage: Stage,
    arriving: Vec<Entry>,
    tree: Tree,
    /// Home lists the first items only. Some limits also prevent extraction.
    truncated: bool,
    copy_unavailable: Option<&'static str>,
    /// What Home says about how the archive writes its names.
    names_note: Option<String>,
    places: Vec<Place>,
    search: String,
    rows: Vec<Shown>,
    version: u64,
    chosen: BTreeSet<u32>,
    look: Option<Look>,
    /// The item that was in the second pane last. The list goes back to it.
    last_seen: Option<u32>,
    /// The dialog of Extract, and what it is for.
    asking: Option<What>,
    folder: String,
    other: Option<Place>,
    inside: String,
    same_name: usize,
    copying: Option<Copying>,
    pub notice: Option<(String, Tone)>,
    /// The file is another one than the person saw. It is read again, after the
    /// copy that goes on.
    pub changed: bool,
    /// The window is as narrow as a phone.
    compact: bool,
}

/// The last part of an address.
fn last(uri: &str) -> &str {
    uri.rsplit('/').next().unwrap_or(uri)
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

impl Archive {
    pub fn new(uri: String, run: u64) -> Self {
        Self {
            name: one_line(last(&uri)),
            uri,
            run,
            revision: String::new(),
            stage: Stage::Reading { have: 0, of: 0 },
            arriving: Vec::new(),
            tree: Tree::default(),
            truncated: false,
            copy_unavailable: None,
            names_note: None,
            places: Vec::new(),
            search: String::new(),
            rows: Vec::new(),
            version: 1,
            chosen: BTreeSet::new(),
            look: None,
            last_seen: None,
            asking: None,
            folder: String::new(),
            other: None,
            inside: String::new(),
            same_name: 0,
            copying: None,
            notice: None,
            changed: false,
            compact: false,
        }
    }

    pub fn set_compact(&mut self, compact: bool) {
        if self.compact != compact {
            self.compact = compact;
            // The list has other cells now.
            self.version += 1;
        }
    }

    /// Whether the list has little room: on a phone, or beside a file.
    fn is_narrow(&self) -> bool {
        self.compact || self.look.is_some()
    }

    pub fn title(&self) -> String {
        label("", &self.name, "")
    }

    pub fn is_ready(&self) -> bool {
        matches!(self.stage, Stage::Ready)
    }

    pub fn has_failed(&self) -> bool {
        matches!(self.stage, Stage::Failed(_))
    }

    pub fn is_copying(&self) -> bool {
        self.copying.is_some()
    }

    // -- what Home says -----------------------------------------------------

    /// A part of the list. `Some` is where the next one starts.
    pub fn listed(&mut self, part: &Value) -> Option<u32> {
        let rows = part["entries"].as_array().map_or(&[][..], Vec::as_slice);
        self.arriving.extend(rows.iter().map(|row| Entry {
            shown: readable(row["shown"].as_str().unwrap_or_default()),
            folder: row["folder"] == true,
            blocked: row["blocked"] == true,
            size: row["size"].as_u64(),
            modified: row["modified"].as_u64(),
        }));
        self.revision = text(&part["revision"]);
        if let Some(name) = part["name"].as_str().filter(|name| !name.is_empty()) {
            self.name = one_line(name);
        }
        if let Some(places) = part["folders"].as_array() {
            self.names_note = part["note"].as_str().map(|note| short(note, 400));
            let place = |place: &Value| Place {
                id: text(&place["id"]),
                label: text(&place["label"]),
            };
            self.places = places.iter().map(place).collect();
            self.folder = self
                .places
                .first()
                .map_or(String::new(), |it| it.id.clone());
        }
        let (have, of) = (self.arriving.len(), part["total"].as_u64().unwrap_or(0));
        if !rows.is_empty() && (have as u64) < of {
            let of = of as usize;
            self.stage = Stage::Reading { have, of };
            return Some(have as u32);
        }
        self.truncated = part["truncated"] == true;
        self.copy_unavailable = match part["truncated_reason"].as_str() {
            Some("entry_limit") => {
                Some("Home cannot copy files from this archive because it has too many items.")
            }
            Some("expanded_limit") => {
                Some("Home cannot copy files from this archive because it is too large.")
            }
            _ => None,
        };
        self.tree = Tree::of(std::mem::take(&mut self.arriving));
        self.stage = Stage::Ready;
        self.show_rows();
        None
    }

    /// Why there is no list.
    pub fn failed(&mut self, why: String) {
        self.arriving.clear();
        self.stage = Stage::Failed(why);
    }

    /// The beginning of the file in the second pane, or why there is none.
    pub fn looked(&mut self, node: u32, answer: Result<Value, String>) {
        let Some(look) = self.look.as_mut().filter(|look| look.node == node) else {
            return;
        };
        look.busy = false;
        let answer = match answer {
            Ok(answer) => answer,
            Err(why) => {
                look.said = Some(why);
                return;
            }
        };
        look.said = match answer["text"].as_str() {
            None if self.copy_unavailable.is_some() => Some("This file is not plain text.".into()),
            None => Some("This file is not plain text. Extract it to open it from Library.".into()),
            Some("") => Some("This file is empty.".into()),
            Some(text) => {
                look.text = readable(text);
                let cut = answer["truncated"] == true;
                cut.then(|| "This is only the beginning of the file.".into())
            }
        };
    }

    /// Home still copies.
    /// Says whether Stop has to be sent again.
    pub fn copied_so_far(&mut self, done: u64, of: u64) -> bool {
        let Some(copying) = &mut self.copying else {
            return false;
        };
        (copying.done, copying.of) = (done, of);
        std::mem::take(&mut copying.missed)
    }

    pub fn stop_missed(&mut self) {
        if let Some(copying) = &mut self.copying {
            copying.missed = true;
        }
    }

    /// Home copies no more.
    pub fn copy_is_over(&mut self) {
        self.copying = None;
    }

    /// The copy has ended, and this is how.
    pub fn copied(&mut self, answer: Result<Value, String>) {
        self.copy_is_over();
        let done = match answer {
            Ok(done) => done,
            Err(why) => {
                self.notice = Some((why, Tone::Bad));
                return;
            }
        };
        let of = |name: &str| done[name].as_u64().unwrap_or_default();
        let to = done["folder"].as_str().unwrap_or("your folder");
        let to = short(to, 300);
        let mut said = match of("written") {
            0 => format!("Nothing was copied to {to}."),
            some => format!("{} copied to {to}.", items(some)),
        };
        if of("skipped") > 0 {
            said.push_str(&format!(" {} not copied.", items(of("skipped"))));
        }
        if of("blocked") > 0 {
            said.push_str(&format!(" {} blocked.", items(of("blocked"))));
        }
        let first = &done["first_blocked"];
        if let (Some(path), Some(reason)) = (first["path"].as_str(), first["reason"].as_str()) {
            let (path, reason) = (short(path, 300), short(reason, 400));
            said.push_str(&format!(" First blocked: {path}. {reason}."));
        }
        if done["stopped"] == true {
            said.push_str(" You stopped it. What was copied by then is in the folder.");
        }
        let why = done["why"].as_str();
        if let Some(why) = why {
            said.push_str(&format!(" The rest was not copied: {}", short(why, 400)));
        }
        let whole = why.is_none()
            && done["stopped"] != true
            && of("written") > 0
            && of("skipped") == 0
            && of("blocked") == 0;
        let tone = if whole { Tone::Good } else { Tone::Warning };
        self.notice = Some((said, tone));
        if whole {
            self.chosen.clear();
        }
    }

    // -- what the person does -----------------------------------------------

    fn show_rows(&mut self) {
        self.rows = match self.search.is_empty() {
            true => self.tree.rows(),
            false => self.tree.found(&self.search),
        };
        self.version += 1;
    }

    pub fn search(&mut self, words: &str) {
        let words = words.trim();
        if self.search != words {
            self.search = words.to_string();
            self.show_rows();
        }
    }

    fn node(&self, key: &str) -> Option<u32> {
        let at = key.parse().ok()?;
        self.tree.node(at).map(|_| at)
    }

    pub fn unfold(&mut self, key: &str, open: bool) {
        let Some(at) = self.node(key) else { return };
        let node = &mut self.tree.nodes[at as usize];
        if node.folder && node.open != open {
            node.open = open;
            self.show_rows();
        }
    }

    /// Opens a row. A file is read by Home: its number.
    pub fn open(&mut self, key: &str) -> Option<(u32, u32)> {
        let at = self.node(key)?;
        if self.tree.is_blocked(at) {
            return None;
        }
        let node = self.tree.node(at)?;
        let (folder, files, entry) = (node.folder, node.files, node.entry);
        let said = folder.then(|| match files {
            0 => "This folder is empty.".to_string(),
            some => format!("A folder with {}.", count(some, "file", "files")),
        });
        let look = Look {
            node: at,
            busy: !folder,
            said,
            text: String::new(),
        };
        if self.look.replace(look).is_none() {
            // The list stands beside it now, with other cells.
            self.version += 1;
        }
        entry.filter(|_| !folder).map(|number| (at, number))
    }

    /// Whether there was one to close.
    pub fn close_look(&mut self) -> bool {
        let was = self.look.take();
        if let Some(look) = &was {
            self.version += 1;
            self.last_seen = Some(look.node);
        }
        was.is_some()
    }

    pub fn is_looking(&self) -> bool {
        self.look.is_some()
    }

    /// The chosen rows of the list. What is chosen and not in the list, because
    /// it is in a folded folder or not found by the search, stays chosen.
    pub fn choose(&mut self, keys: &[String]) {
        let shown: BTreeSet<_> = self.rows.iter().map(|(at, _)| *at).collect();
        self.chosen.retain(|at| !shown.contains(at));
        let known = keys.iter().filter_map(|key| self.node(key));
        let known = known.filter(|at| !self.tree.is_blocked(*at));
        let room = MAX_CHOSEN.saturating_sub(self.chosen.len());
        let known: Vec<_> = known.take(room).collect();
        self.chosen.extend(known);
    }

    /// Chooses this row beside the others, or no longer.
    pub fn turn(&mut self, key: &str) {
        let Some(at) = self.node(key).filter(|at| !self.tree.is_blocked(*at)) else {
            return;
        };
        if !self.chosen.remove(&at) && self.chosen.len() < MAX_CHOSEN {
            self.chosen.insert(at);
        }
    }

    /// The rows that "Choose all" would choose. A folder stands for all in it.
    fn all(&self) -> Vec<u32> {
        let found = self.rows.iter().map(|(at, _)| *at);
        let rows: Vec<_> = match self.search.is_empty() {
            true => self.tree.tops().to_vec(),
            false => found.collect(),
        };
        let free = rows.into_iter().filter(|at| !self.tree.is_blocked(*at));
        free.collect()
    }

    pub fn choose_all(&mut self) {
        let all = self.all();
        if self.chosen.len() + all.len() <= MAX_CHOSEN {
            self.chosen.extend(all);
        }
    }

    pub fn choose_none(&mut self) {
        self.chosen.clear();
    }

    fn numbers(&self, what: What) -> BTreeSet<u32> {
        match what {
            What::Chosen => self.tree.numbers(self.chosen.iter().copied()),
            What::Found => self.tree.numbers(self.rows.iter().map(|(at, _)| *at)),
            What::Everything => self.tree.numbers(self.tree.tops().iter().copied()),
        }
    }

    /// What there is to copy, the narrowest first.
    fn offers(&self) -> Vec<(What, String)> {
        if self.copy_unavailable.is_some() {
            return Vec::new();
        }
        let mut offers = Vec::new();
        for what in [What::Chosen, What::Found, What::Everything] {
            let here = match what {
                What::Chosen => !self.chosen.is_empty(),
                What::Found => !self.search.is_empty(),
                What::Everything => true,
            };
            if what == What::Everything && self.truncated {
                offers.push((what, "Everything in the archive".into()));
                continue;
            }
            let numbers = if here { self.numbers(what) } else { continue };
            if numbers.is_empty() {
                continue;
            }
            let said = self.tree.said(&numbers);
            let said = match what {
                What::Chosen => format!("What you chose: {said}"),
                What::Found if self.truncated => {
                    format!("What the search found in this list: {said}")
                }
                What::Found => format!("What the search found: {said}"),
                What::Everything => format!("Everything: {said}"),
            };
            offers.push((what, said));
        }
        offers
    }

    pub fn ask_extract(&mut self) {
        let first = self.offers().first().map(|(what, _)| *what);
        if self.is_ready() && self.copying.is_none() {
            self.asking = first;
        }
    }

    /// Only this row, whatever was chosen before.
    pub fn ask_extract_of(&mut self, key: &str) {
        let Some(at) = self.node(key).filter(|at| !self.tree.is_blocked(*at)) else {
            return;
        };
        self.chosen = BTreeSet::from([at]);
        self.ask_extract();
    }

    pub fn ask_extract_of_look(&mut self) {
        if let Some(look) = &self.look {
            self.ask_extract_of(&look.node.to_string());
        }
    }

    pub fn is_asking(&self) -> bool {
        self.asking.is_some()
    }

    pub fn ask_nothing(&mut self) {
        self.asking = None;
    }

    /// An answer in the dialog of Extract.
    pub fn answer(&mut self, id: &str, key: &str) {
        match id {
            "extract.what" => {
                let mut offers = self.offers().into_iter().map(|(what, _)| what);
                if let Some(what) = offers.find(|what| what.key() == key) {
                    self.asking = Some(what);
                }
            }
            "extract.folder" => {
                let known = self.places.iter().any(|place| place.id == key);
                if known || (key == OTHER && self.other.is_some()) {
                    self.folder = key.into();
                }
            }
            "extract.same-name" => {
                let known = SAME_NAME.iter().position(|rule| rule.key == key);
                self.same_name = known.unwrap_or(self.same_name);
            }
            "extract.inside" => self.inside = key.trim().to_string(),
            _ => {}
        }
    }

    /// The folder that the person looked up in their Library.
    pub fn other_folder(&mut self, id: String, label: String) {
        self.other = Some(Place { id, label });
        self.folder = OTHER.into();
    }

    fn target(&self) -> Option<&Place> {
        match self.folder == OTHER {
            true => self.other.as_ref(),
            false => self.places.iter().find(|place| place.id == self.folder),
        }
    }

    fn is_for_a_space(&self) -> bool {
        let target = self.target();
        let own =
            target.is_some_and(|place| self.places.first().is_some_and(|own| own.id == place.id));
        let at = |uri: &str| uri.starts_with(SPACES);
        target.is_some_and(|place| at(&place.id)) || (own && at(&self.uri))
    }

    /// The name of the new folder. The dialog asks for none in a Space, and
    /// what was typed for another folder before does not count there.
    fn inside(&self) -> &str {
        match self.is_for_a_space() {
            true => "",
            false => &self.inside,
        }
    }

    fn same_name(&self) -> &'static str {
        match self.is_for_a_space() {
            true => "replace",
            false => SAME_NAME[self.same_name].key,
        }
    }

    /// Why the name of the new folder is none.
    fn inside_problem(&self) -> &'static str {
        let name = self.inside();
        let bad = matches!(name, "." | "..")
            || name.len() > 255
            || name.contains(['/', '\\', ':'])
            || name.chars().any(char::is_control);
        match bad {
            true => "A folder's name has at most 255 bytes, and none of / \\ and : in it.",
            false => "",
        }
    }

    /// The person said yes: what Home is asked to do.
    pub fn extract(&mut self) -> Option<Value> {
        let what = self.asking.take()?;
        let target = self.target()?;
        if !self.inside_problem().is_empty()
            || self.copying.is_some()
            || self.copy_unavailable.is_some()
        {
            return None;
        }
        let everything = what == What::Everything;
        let numbers = match everything {
            true => BTreeSet::new(),
            false => self.numbers(what),
        };
        let body = json!({
            "items": ranges(&numbers),
            "everything": everything,
            "folder": target.id,
            "inside": self.inside(),
            "same_name": self.same_name(),
            "revision": self.revision,
        });
        let to = match self.inside() {
            "" => target.label.clone(),
            inside => format!("{}/{inside}", target.label),
        };
        self.copying = Some(Copying {
            to,
            done: 0,
            of: 0,
            stopping: false,
            missed: false,
        });
        (self.notice, self.changed) = (None, false);
        Some(body)
    }

    /// The person presses Stop. Once is enough.
    pub fn stop(&mut self) -> bool {
        let copying = self.copying.as_mut().filter(|copying| !copying.stopping);
        copying.map(|copying| copying.stopping = true).is_some()
    }

    pub fn stop_failed(&mut self, why: String) {
        if let Some(copying) = &mut self.copying {
            copying.stopping = false;
            self.notice = Some((
                format!("Could not stop the copy. {why} Try Stop again."),
                Tone::Warning,
            ));
        }
    }

    // -- what the window shows ----------------------------------------------

    pub fn rows(&self, first: usize, count: usize) -> Vec<Row> {
        let rows = self.rows.iter().skip(first).take(count);
        rows.map(|shown| self.row(*shown)).collect()
    }

    /// A narrow list has the name, below it where or when, and at the end how
    /// large. A wide one is a table with all in a line.
    fn row(&self, (at, level): Shown) -> Row {
        let node = &self.tree.nodes[at as usize];
        let entry = self.tree.entry(at);
        let blocked = self.tree.is_blocked(at);
        let (narrow, searching) = (self.is_narrow(), !self.search.is_empty());
        let place = entry.filter(|_| blocked || (searching && !narrow));
        let name = named(place.map_or(node.name.as_str(), |entry| &entry.shown));
        let much = match (node.folder, node.files, entry.and_then(|entry| entry.size)) {
            (true, 0, _) => "empty".into(),
            (true, files, _) => count(files, "file", "files"),
            (_, _, Some(bytes)) => size(bytes),
            _ => String::new(),
        };
        let when = entry.and_then(|entry| changed_at(entry.modified));
        let when = when.map(|when| Span {
            when: Some(when),
            ..Span::default()
        });
        let when: Vec<_> = when.into_iter().collect();
        let folder = entry.and_then(|entry| entry.shown.rsplit_once('/'));
        let (name, much) = (vec![Span::plain(name)], vec![Span::plain(much)]);
        let cells = match (narrow, folder.filter(|_| searching)) {
            (false, _) => vec![name, much, when],
            (_, Some((folder, _))) => vec![name, vec![Span::plain(named(folder))], much],
            _ => vec![name, when, much],
        };
        let icon = match (blocked, node.folder) {
            (true, _) => "warning",
            (_, true) => "folder",
            _ => "file",
        };
        let badge = Badge {
            label: "Blocked".into(),
            tone: Tone::Warning,
        };
        Row {
            key: at.to_string(),
            cells,
            icon: Some(icon.into()),
            badges: blocked.then_some(badge).into_iter().collect(),
            level,
            unfolded: (node.folder && !searching).then_some(node.open),
            enabled: !blocked,
            ..Row::default()
        }
    }

    fn summary(&self) -> String {
        let entries = &self.tree.entries;
        let all = entries.len() as u64;
        let ends = format!("This list ends at {}. The archive has more.", items(all));
        let found = || {
            format!(
                "{} of {} found.",
                number(self.rows.len() as u64),
                items(all)
            )
        };
        let mut said = match (all, self.search.is_empty(), self.truncated) {
            (0, _, false) => "This archive is empty.".to_string(),
            (_, true, false) => format!("{} in this archive.", items(all)),
            (_, true, true) => ends,
            (_, false, false) => found(),
            // The search looks through the list, and not through the rest.
            (_, false, true) => format!("{} {ends}", found()),
        };
        if let Some(reason) = self.copy_unavailable {
            said.push(' ');
            said.push_str(reason);
        }
        if !self.chosen.is_empty() {
            let chosen = self.tree.said(&self.numbers(What::Chosen));
            said.push_str(&format!(" You chose {chosen}."));
        }
        let blocked = entries.iter().filter(|entry| entry.blocked).count() as u64;
        if blocked > 0 {
            said.push_str(&match blocked {
                1 => " 1 item is blocked. Its place or its kind is not safe, so Home does not \
                      copy it out."
                    .to_string(),
                some => format!(
                    " {} are blocked. Their places or their kinds are not safe, so Home does \
                     not copy them out.",
                    items(some)
                ),
            });
        }
        if let Some(note) = &self.names_note {
            said.push_str(&format!(" {note}"));
        }
        said
    }

    /// `news` is what else there is to say. One dialog at a time: while the
    /// person looks through their Library, the one of Extract waits (`alone` is
    /// false).
    pub fn page(&self, page: &mut Screen, alone: bool, news: impl FnOnce(&mut Screen)) {
        page.title(&self.title());
        page.heading("title", 1, &named(&self.name));
        match &self.stage {
            Stage::Failed(why) => {
                page.status("summary", &note(why)).tone(Tone::Bad);
                page.row("retry", |page| {
                    page.button("again", "Try again").primary();
                    page.button("open", "Open another archive…");
                });
                self.news(page);
                return news(page);
            }
            Stage::Reading { have, of } if *of > 0 => {
                page.progress("reading", "Reading the archive…", *have as u64, *of as u64);
                return self.news(page);
            }
            Stage::Reading { .. } => {
                page.status("summary", "Reading the archive…");
                return self.news(page);
            }
            Stage::Ready => {}
        }
        // A phone shows an opened file alone, with the way back.
        let looking = self.look.is_some();
        let find = self.find(page);
        if looking {
            find.wide_only();
        }
        self.menus(page);
        let ready = self.copying.is_none() && !self.offers().is_empty();
        let bar = page.toolbar("bar", "Extract", |page| {
            page.button("extract", "Extract…").primary().enabled(ready);
        });
        if looking {
            bar.wide_only();
        }
        let summary = page.status("summary", &note(&self.summary()));
        if looking {
            summary.wide_only();
        }
        self.news(page);
        news(page);
        // The list is the last one, so it takes all the room that is left.
        if looking {
            let labels = ("Items", "Preview");
            let list = |page: &mut Screen| self.list(page);
            let look = |page: &mut Screen| self.second_pane(page);
            page.split(PANES, labels, true, list, look);
        } else {
            self.list(page);
        }
        if let Some(what) = self.asking.filter(|_| alone) {
            self.dialog(what, page);
        }
    }

    fn find<'a>(&self, page: &'a mut Screen) -> Made<'a, Group> {
        page.row("find", |page| {
            let field = page.field(SEARCH, "Search files").value(&self.search);
            field.search().max_bytes(MOST_SEARCHED);
            page.button("choose", "Choose").quiet().menu("choose.menu");
            page.button("file", "File").quiet().menu("file.menu");
        })
    }

    fn menus(&self, page: &mut Screen) {
        // On a phone a tap opens a row, and "Choose" begins a choice of many.
        let row = page.menu("row.menu", "Item");
        let row = row.item("row.look", "Show the beginning");
        let row = row.item("row.choose", "Choose or not");
        row.menu_item(item(
            "row.extract",
            "Extract only this…",
            self.copy_unavailable.is_none(),
        ));
        let all = self.all().len();
        let fits = all > 0 && self.chosen.len() + all <= MAX_CHOSEN;
        let some = !self.chosen.is_empty();
        let choose = page.menu("choose.menu", "Choose");
        let choose = choose.menu_item(item("choose.all", "Choose all", fits));
        choose.menu_item(item("choose.none", "Choose nothing", some));
        let file = page.menu("file.menu", "File");
        file.item("open", "Open another archive…")
            .item("new", "New ZIP file…");
    }

    /// What happens now and what happened last.
    fn news(&self, page: &mut Screen) {
        if let Some((said, tone)) = &self.notice {
            page.status("notice", &note(said)).tone(*tone);
        }
        if self.changed && self.is_ready() {
            let said = match self.is_copying() {
                true => CHANGES_LATER,
                false => CHANGED,
            };
            page.status("changed", said).tone(Tone::Warning);
        }
        let Some(copying) = &self.copying else { return };
        let to = &copying.to;
        let label = match (copying.stopping, copying.of) {
            (true, _) => "Stopping…".to_string(),
            (_, 0) => label("Copying to ", to, "…"),
            (_, of) => {
                let far = format!(": {} of {}", number(copying.done), items(of));
                label("Copying to ", to, &far)
            }
        };
        let progress = page.progress(COPYING, &label, copying.done, copying.of);
        if !copying.stopping {
            progress.can_stop();
        }
    }

    fn list(&self, page: &mut Screen) {
        let shown = self.rows.iter().map(|(at, _)| at);
        let chosen = shown.filter(|at| self.chosen.contains(*at));
        let chosen: Vec<_> = chosen.take(MAX_CHOSEN).map(u32::to_string).collect();
        let words = short(&self.search, 200);
        let empty = match (self.search.is_empty(), self.truncated) {
            (true, _) => "This archive is empty.".to_string(),
            (_, false) => format!("Nothing here has “{words}” in its name."),
            (_, true) => format!("Nothing in this list has “{words}” in its name."),
        };
        let (version, total) = (self.version, self.rows.len());
        let list = match self.is_narrow() {
            true => page.list(ITEMS, "Files", version, total),
            false => {
                let list = page.table(ITEMS, "Files", version, total);
                let list = list.column("name", "Name", ColumnWidth::Wide).on_phone();
                let list = list.column("size", "Size", ColumnWidth::Narrow);
                let list = list.at_end().on_phone();
                list.column("modified", "Modified", ColumnWidth::Medium)
            }
        };
        let seen = self.look.as_ref().map(|look| look.node);
        let seen = seen.or(self.last_seen);
        let place = |at| self.rows.iter().position(|(shown, _)| *shown == at);
        let list = list.show(seen.and_then(place).map(|at| at as u32));
        let list = list.opens().choose_many(&chosen).menu("row.menu");
        list.empty(&empty);
    }

    fn second_pane(&self, page: &mut Screen) {
        let look = self.look.as_ref();
        let look = look.and_then(|look| Some((look, self.tree.node(look.node)?)));
        let pane = page.column("look", |page| {
            if let Some((look, node)) = look {
                self.looked_at(look, node, page);
            }
        });
        pane.label("Preview").scrolls();
    }

    fn looked_at(&self, look: &Look, node: &Node, page: &mut Screen) {
        page.heading("look.name", 2, &named(&node.name));
        let entry = self.tree.entry(look.node);
        let mut about = Vec::new();
        if let Some(bytes) = entry.and_then(|entry| entry.size).filter(|_| !node.folder) {
            about.push(Span::plain(size(bytes)));
        }
        if let Some(when) = entry.and_then(|entry| changed_at(entry.modified)) {
            let before = if about.is_empty() {
                "Modified "
            } else {
                ", modified "
            };
            about.push(Span {
                when: Some(when),
                ..Span::plain(before)
            });
        }
        if !about.is_empty() {
            page.rich("look.about", TextRole::Caption, about);
        }
        if let Some(reason) = self.copy_unavailable {
            page.status("look.limit", reason).phone_only();
        }
        let can = self.copying.is_none() && self.copy_unavailable.is_none();
        page.row("look.does", |page| {
            page.button("look.extract", "Extract only this…")
                .enabled(can);
            let close = page.button("look.close", "Close the preview").quiet();
            close.wide_only();
        });
        if look.busy {
            page.status("look.said", "Reading this file…");
        } else if let Some(said) = &look.said {
            page.status("look.said", &note(said));
        }
        let mut rest = look.text.as_str();
        let mut block = 0;
        while !rest.is_empty() {
            let (now, more) = rest.split_at(one_block(rest, TEXT_BLOCK));
            page.code(&format!("look.text.{block}"), now.trim_end_matches('\n'));
            (rest, block) = (more, block + 1);
        }
    }

    fn dialog(&self, what: What, page: &mut Screen) {
        let problem = self.inside_problem();
        let ready = self.target().is_some() && problem.is_empty();
        let title = label("Extract from ", &self.name, "");
        let dialog = page.dialog(EXTRACT, &title, |page| self.answers(what, problem, page));
        dialog.confirm("Extract").enabled(ready);
    }

    fn answers(&self, what: What, problem: &str, page: &mut Screen) {
        let offers = page.choice("extract.what", "What to copy").radio();
        offers.chosen(what.key()).with(|choice| {
            for (what, said) in self.offers() {
                choice.options.push(option(what.key(), &said, ""));
            }
        });
        let places = self
            .places
            .iter()
            .map(|place| (place.id.as_str(), &place.label));
        let other = self.other.iter().map(|place| (OTHER, &place.label));
        let folder = page
            .choice("extract.folder", "Copy to")
            .chosen(&self.folder);
        folder.with(|choice| {
            for (key, name) in places.chain(other) {
                choice.options.push(option(key, &label("", name, ""), ""));
            }
        });
        page.button("extract.other", "Another folder…").quiet();
        if self.is_for_a_space() {
            let said = "In a Space, a new file takes the place of a file with the same name.";
            page.text("extract.space", said);
            return;
        }
        let inside = page
            .field("extract.inside", "Into a new folder")
            .value(&self.inside);
        let hint = "Leave it empty to copy straight into the folder.";
        inside.hint(hint).problem(problem).max_bytes(400);
        let same = page.choice(
            "extract.same-name",
            "When a file with the same name is there",
        );
        same.chosen(self.same_name()).with(|choice| {
            for rule in &SAME_NAME {
                choice
                    .options
                    .push(option(rule.key, rule.label, rule.detail));
            }
        });
    }
}

fn changed_at(seconds: Option<u64>) -> Option<Moment> {
    let at = seconds.filter(|at| *at > 0)?;
    Some(Moment {
        at_ms: at.saturating_mul(1000),
        look: MomentLook::DayAndClock,
    })
}

fn option(key: &str, label: &str, detail: &str) -> OptionRow {
    OptionRow {
        key: key.into(),
        label: label.into(),
        detail: detail.into(),
        icon: None,
    }
}

fn item(id: &str, label: &str, enabled: bool) -> MenuItem {
    MenuItem {
        id: id.into(),
        label: label.into(),
        icon: None,
        enabled,
        checked: None,
        danger: false,
        copies: None,
        menu: None,
    }
}
