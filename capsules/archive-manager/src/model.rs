//! What Archive knows and what its page says. It makes no calls: an event may
//! give one question for Home, and the answer comes back to [`Model::told`].
//!
//! Home shows at most 8 controls, 32 blocks and 16 KiB of text on a page.

use std::collections::BTreeSet;

use elastos_frame_rules::{MAX_BUTTONS, MAX_DOCUMENT_BYTES, MAX_OPTIONS, MAX_TEXT_BYTES};
use serde_json::{json, Value};

use crate::elastos::bus::types::Event;
use crate::elastos::bus::ui::{
    Block, Button, Choice, ChoiceState, Confirmation, Selection, Span, Table,
};

/// One choice is "none", so a page has one row fewer than a choice has answers.
const ROWS: usize = MAX_OPTIONS - 1;
const NONE: &str = "none";
/// The end of a long name says more than its beginning.
const MAX_NAME: usize = 240;
/// Text of one file on the page. A block of text has at most 1000 bytes.
const MAX_SHOWN: usize = 9 * 1024;
const _: () = assert!(MAX_SHOWN + 4 * MAX_TEXT_BYTES <= MAX_DOCUMENT_BYTES);
const _: () = assert!(ROWS * (MAX_NAME + 40) + 8 * MAX_TEXT_BYTES <= MAX_DOCUMENT_BYTES);
const _: () = assert!(MAX_BUTTONS == 8);

/// Home notes the person's confirmation of this one before the app hears it.
pub const EXTRACT: &str = "archive.extract";

const SAME_NAME: [(&str, &str, &str); 3] = [
    (
        "keep-both",
        "keep_both",
        "A file with the same name stays, and the new one gets another name.",
    ),
    (
        "replace",
        "replace",
        "A file with the same name is replaced.",
    ),
    (
        "skip",
        "skip",
        "A file with the same name stays, and the new one is not copied.",
    ),
];

#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub operation: &'static str,
    pub action: &'static str,
    pub reason: &'static str,
    pub body: Value,
}

struct Entry {
    path: String,
    shown: String,
    folder: bool,
    size: Option<u64>,
    blocked: bool,
}

struct Folder {
    id: String,
    label: String,
}

/// One item on a page of its own.
struct Look {
    entry: usize,
    said: Option<String>,
    text: Option<String>,
}

#[derive(Default)]
pub struct Model {
    uri: String,
    name: String,
    /// What Home is doing now.
    busy: Option<&'static str>,
    /// Why the archive is not shown.
    failed: Option<String>,
    /// What the last copy did.
    notice: Option<String>,
    /// What Home says about how the archive writes its names.
    note: Option<String>,
    revision: String,
    entries: Vec<Entry>,
    truncated: bool,
    folders: Vec<Folder>,
    page: usize,
    search: String,
    chosen: BTreeSet<usize>,
    folder: usize,
    same_name: usize,
    look: Option<Look>,
}

impl Model {
    /// What the person did. Some of it needs an answer from Home.
    pub fn event(&mut self, event: &Event) -> Option<Question> {
        match event {
            Event::Message(message) => return self.open(message),
            Event::TextSubmitted((action, text)) if action == "archive.find" => {
                self.search = text.trim().to_string();
                self.page = 0;
            }
            Event::SelectChanged((action, value)) => match action.as_str() {
                "archive.item" => return self.look_at(value),
                "archive.folder" => {
                    let known = self.folders.iter().position(|folder| folder.id == *value);
                    self.folder = known.unwrap_or(self.folder);
                }
                "archive.same-name" => {
                    let known = SAME_NAME.iter().position(|(id, ..)| id == value);
                    self.same_name = known.unwrap_or(self.same_name);
                }
                _ => {}
            },
            Event::ToggleChanged((action, on)) if action == "archive.choose" => {
                if let Some(at) = self.look.as_ref().map(|look| look.entry) {
                    self.choose(at, *on);
                }
            }
            Event::Pressed(action) => match action.as_str() {
                "archive.back" => self.look = None,
                "archive.next" if (self.page + 1) * ROWS < self.found().len() => self.page += 1,
                "archive.previous" => self.page = self.page.saturating_sub(1),
                "archive.all" => {
                    self.search.clear();
                    self.page = 0;
                }
                "archive.none" => self.chosen.clear(),
                _ => {}
            },
            Event::Confirmed(action) if action == EXTRACT => return self.extract(),
            _ => {}
        }
        None
    }

    fn open(&mut self, message: &[u8]) -> Option<Question> {
        let message: Value = serde_json::from_slice(message).ok()?;
        let uri = message["archive"].as_str()?;
        *self = Self {
            uri: uri.to_string(),
            name: uri.rsplit('/').next().unwrap_or(uri).to_string(),
            busy: Some("Reading the archive…"),
            ..Self::default()
        };
        Some(self.ask("archive_entries", "read", json!({})))
    }

    fn ask(&self, operation: &'static str, action: &'static str, mut body: Value) -> Question {
        body["uri"] = json!(self.uri);
        Question {
            operation,
            action,
            reason: match action {
                "write" => "Copy files out of the archive you opened",
                _ => "Show what is inside the archive you opened",
            },
            body,
        }
    }

    fn look_at(&mut self, number: &str) -> Option<Question> {
        let entry = number.parse::<usize>().ok()?.checked_sub(1)?;
        let known = self.entries.get(entry)?;
        let said = match (known.blocked, known.folder) {
            (true, _) => Some(
                "This item is blocked: its name, its place or its kind is not safe. It is not copied."
                    .into(),
            ),
            (_, true) if self.truncated => Some(
                "This is a folder. Choose it to copy all that is in it, also what this list does not have."
                    .into(),
            ),
            (_, true) => Some("This is a folder. Choose it to copy all that is in it.".into()),
            _ => None,
        };
        let path = known.path.clone();
        let asks = said.is_none();
        self.look = Some(Look {
            entry,
            said,
            text: None,
        });
        if !asks {
            return None;
        }
        self.busy = Some("Reading this file…");
        Some(self.ask("archive_preview_entry", "read", json!({ "entry": path })))
    }

    /// Whether `folder` is a folder that has `at` in it.
    fn holds(&self, folder: usize, at: usize) -> bool {
        let (folder, entry) = (&self.entries[folder], &self.entries[at]);
        let rest = entry.path.strip_prefix(folder.path.trim_end_matches('/'));
        folder.folder && rest.is_some_and(|rest| rest.len() > 1 && rest.starts_with('/'))
    }

    /// A chosen folder is copied with all that is in it.
    fn is_chosen(&self, at: usize) -> bool {
        let mut chosen = self.chosen.iter();
        !self.entries[at].blocked && chosen.any(|one| *one == at || self.holds(*one, at))
    }

    /// A folder stands for all that is in it. When one item of a chosen folder is
    /// not chosen any more, the others that the list has take the folder's place.
    fn choose(&mut self, at: usize, on: bool) {
        let above = self.chosen.iter().copied();
        let above: Vec<_> = above.filter(|one| self.holds(*one, at)).collect();
        let mut chosen = std::mem::take(&mut self.chosen);
        chosen.retain(|one| *one != at && !self.holds(at, *one) && (on || !above.contains(one)));
        self.chosen = chosen;
        if on {
            self.chosen.insert(at);
            return;
        }
        for other in 0..self.entries.len() {
            let left = above.iter().any(|folder| self.holds(*folder, other));
            let stays = other != at && !self.holds(other, at) && !self.holds(at, other);
            if left && stays && !self.entries[other].blocked && !self.is_chosen(other) {
                self.chosen.insert(other);
            }
        }
    }

    fn extract(&mut self) -> Option<Question> {
        let entries = self.to_copy();
        let folder = self.folders.get(self.folder)?;
        if entries.is_empty() {
            return None;
        }
        let body = json!({
            "entries": entries,
            "folder": folder.id,
            "same_name": SAME_NAME[self.same_name].1,
            "revision": self.revision,
        });
        self.busy = Some("Copying the files…");
        Some(self.ask("archive_extract_entries", "write", body))
    }

    /// Home's answer to the question that [`Self::event`] gave, or why there is none.
    pub fn told(&mut self, question: &Question, answer: Result<Value, String>) {
        self.busy = None;
        match (question.operation, answer) {
            ("archive_entries", Ok(list)) => self.listed(&list),
            ("archive_entries", Err(why)) => self.failed = Some(why),
            ("archive_preview_entry", answer) => {
                let Some(look) = &mut self.look else { return };
                match answer {
                    Ok(read) => {
                        let cut = read["truncated"] == true;
                        look.said = match read["text"].as_str() {
                            None => Some(
                                "This file is not plain text. Copy it out to open it from Library."
                                    .into(),
                            ),
                            Some("") => Some("This file is empty.".into()),
                            Some(text) => {
                                let text = readable(text);
                                let shown = &text[..text.floor_char_boundary(MAX_SHOWN)];
                                look.text = Some(shown.to_string());
                                let cut = cut || shown.len() < text.len();
                                cut.then(|| "This is only the beginning of the file.".into())
                            }
                        };
                    }
                    Err(why) => look.said = Some(why),
                }
            }
            (_, Ok(done)) => {
                let count = |name: &str| done[name].as_u64().unwrap_or_default();
                let mut said = format!(
                    "{} copied to {}.",
                    items(count("written")),
                    done["folder"].as_str().unwrap_or("your folder")
                );
                for (name, why) in [("skipped", "not copied"), ("blocked", "blocked")] {
                    if count(name) > 0 {
                        said.push_str(&format!(" {} {why}.", items(count(name))));
                    }
                }
                let first = &done["first_blocked"];
                if let (Some(path), Some(reason)) =
                    (first["path"].as_str(), first["reason"].as_str())
                {
                    said.push_str(&format!(" First blocked: {path}. {reason}."));
                }
                self.notice = Some(said);
                self.chosen.clear();
            }
            (_, Err(why)) => self.notice = Some(why),
        }
    }

    fn listed(&mut self, list: &Value) {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        let rows = |name: &str| list[name].as_array().cloned().unwrap_or_default();
        self.revision = text(&list["revision"]);
        self.note = list["note"].as_str().map(readable);
        self.truncated = list["truncated"] == true;
        self.entries = rows("entries")
            .iter()
            .map(|row| Entry {
                path: text(&row["path"]),
                shown: readable(&text(&row["shown"])).replace(['\n', '\t'], " "),
                folder: row["folder"] == true,
                size: row["size"].as_u64(),
                blocked: row["blocked"] == true,
            })
            .collect();
        // An archive has its items in any order. A person pages through them.
        self.entries.sort_by_cached_key(|entry| {
            let name = entry.shown.to_lowercase();
            name.split('/').map(String::from).collect::<Vec<_>>()
        });
        self.folders = rows("folders")
            .iter()
            .take(MAX_OPTIONS)
            .map(|row| Folder {
                id: text(&row["id"]),
                label: text(&row["label"]),
            })
            .collect();
    }

    /// The entries that the search finds, by their place in the archive.
    fn found(&self) -> Vec<usize> {
        let wanted = self.search.to_lowercase();
        let entries = self.entries.iter().enumerate();
        entries
            .filter(|(_, entry)| entry.shown.to_lowercase().contains(&wanted))
            .map(|(at, _)| at)
            .collect()
    }

    /// What Extract copies: the chosen items, else what the search found, else
    /// all. A folder stands for all below it, listed or not: the names at the top
    /// for a whole list, and one that the person chose. Of a list that is not
    /// whole, only the files are copied.
    fn to_copy(&self) -> Vec<&str> {
        let mut places = match (self.chosen.is_empty(), self.search.is_empty()) {
            (false, _) => self.chosen.iter().copied().collect(),
            _ => self.found(),
        };
        places.retain(|at| !self.entries[*at].blocked);
        let files_only = self.truncated && self.chosen.is_empty();
        if files_only {
            places.retain(|at| !self.entries[*at].folder);
        }
        let paths = places.iter().map(|at| self.entries[*at].path.as_str());
        if files_only || !self.chosen.is_empty() || !self.search.is_empty() {
            return paths.collect();
        }
        let tops = paths.filter_map(|path| path.split('/').next());
        tops.collect::<BTreeSet<_>>().into_iter().collect()
    }

    pub fn page(&self) -> Vec<Block> {
        if self.uri.is_empty() {
            return vec![
                heading(1, "No archive is open"),
                says("Open a ZIP, TAR, TAR.GZ or TGZ file from Library."),
            ];
        }
        let mut page = Vec::new();
        match &self.look {
            Some(look) => self.item(look, &mut page),
            None => self.list(&mut page),
        }
        page
    }

    fn list(&self, page: &mut Vec<Block>) {
        page.push(heading(1, &short(&self.name)));
        if let Some(busy) = self.busy {
            return page.push(says(busy));
        }
        if let Some(why) = &self.failed {
            return page.push(says(why));
        }
        if let Some(notice) = &self.notice {
            page.push(says(notice));
        }
        if let Some(note) = &self.note {
            page.push(says(note));
        }
        let found = self.found();
        let shown = &found[self.page * ROWS..found.len().min((self.page + 1) * ROWS)];
        page.push(says(&self.summary(&found, shown.len())));
        if self.entries.is_empty() {
            return;
        }
        if self.search.is_empty() {
            let find = button("archive.find", "Find items by name");
            page.push(Block::Composer(find));
        } else {
            page.push(Block::Button(button("archive.all", "Show all items")));
        }
        if !shown.is_empty() {
            page.push(self.table(shown));
        }
        if self.page > 0 {
            page.push(Block::Button(button("archive.previous", "Previous items")));
        }
        if (self.page + 1) * ROWS < found.len() {
            page.push(Block::Button(button("archive.next", "Next items")));
        }
        if !shown.is_empty() {
            let mut options = vec![NONE.to_string()];
            options.extend(shown.iter().map(|at| (at + 1).to_string()));
            let label = "Open an item, to see it or to choose it";
            page.push(select("archive.item", label, options, NONE));
        }
        if !self.chosen.is_empty() {
            page.push(Block::Button(button("archive.none", "Choose nothing")));
        }
        self.copy_controls(page);
    }

    fn summary(&self, found: &[usize], shown: usize) -> String {
        let mut said = match (self.entries.len(), self.search.is_empty()) {
            (0, _) => "This archive is empty.".to_string(),
            (all, true) if self.truncated => {
                format!("More than {} in this archive.", items(all as u64))
            }
            (all, true) => format!("{} in this archive.", items(all as u64)),
            (all, false) => format!(
                "{} of {all} with “{}” in the name.",
                items(found.len() as u64),
                short(&self.search)
            ),
        };
        if shown < found.len() {
            let first = self.page * ROWS + 1;
            said.push_str(&format!(" You see {first} to {}.", first + shown - 1));
        }
        if self.truncated {
            said.push_str(
                " This list does not have all of them. To copy out all of it, use Extract Here in Library.",
            );
        }
        let blocked = self.entries.iter().filter(|entry| entry.blocked).count();
        if blocked > 0 {
            said.push_str(&format!(" {} blocked.", items(blocked as u64)));
        }
        said
    }

    /// Three columns, because a phone shows no more of them side by side.
    fn table(&self, shown: &[usize]) -> Block {
        let row = |at: &usize| {
            let entry = &self.entries[*at];
            let size = match (entry.blocked, entry.folder) {
                (true, _) => "blocked".to_string(),
                (_, true) => "folder".to_string(),
                _ => entry.size.map_or_else(String::new, bytes),
            };
            let size = match (self.is_chosen(*at), size.is_empty()) {
                (true, false) => format!("{size}, chosen"),
                (true, true) => "chosen".to_string(),
                _ => size,
            };
            vec![(at + 1).to_string(), short(&entry.shown), size]
        };
        Block::Table(Table {
            headers: ["Number", "Name", "Size"].map(String::from).into(),
            rows: shown.iter().map(row).collect(),
        })
    }

    fn copy_controls(&self, page: &mut Vec<Block>) {
        let count = self.to_copy().len() as u64;
        let Some(folder) = self.folders.get(self.folder).filter(|_| count > 0) else {
            return page.push(says("There is no file here to copy out."));
        };
        let ids = self.folders.iter().map(|folder| folder.id.clone());
        page.push(select(
            "archive.folder",
            &format!("Copy to: {}", folder.label),
            ids.collect(),
            &folder.id,
        ));
        let (id, _, meaning) = SAME_NAME[self.same_name];
        page.push(select(
            "archive.same-name",
            meaning,
            SAME_NAME.iter().map(|(id, ..)| id.to_string()).collect(),
            id,
        ));
        let what = match (self.chosen.is_empty(), self.search.is_empty()) {
            (false, _) => format!("the {} you chose", items(count)),
            (true, false) if self.truncated => "the files found".to_string(),
            (true, false) => format!("the {} found", items(count)),
            (true, true) if self.truncated => "the files in this list".to_string(),
            (true, true) => "everything".to_string(),
        };
        page.push(Block::ModalConfirm(Confirmation {
            opener: button(EXTRACT, &format!("Extract {what}")),
            prompt: plain(&format!(
                "Copy {what} from {} to {}? {meaning}",
                short(&self.name),
                folder.label
            )),
        }));
    }

    fn item(&self, look: &Look, page: &mut Vec<Block>) {
        let entry = &self.entries[look.entry];
        page.push(heading(1, &short(&entry.shown)));
        let size = entry.size.filter(|_| !entry.folder).map(bytes);
        let size = size.map_or_else(String::new, |size| format!("{size}, "));
        page.push(says(&format!("{size}in {}", short(&self.name))));
        page.push(Block::Button(button("archive.back", "Back to the list")));
        if let Some(busy) = self.busy {
            return page.push(says(busy));
        }
        if !entry.blocked {
            page.push(Block::Choice(Choice {
                control: button("archive.choose", "Choose this item for Extract"),
                state: ChoiceState::Toggle(self.is_chosen(look.entry)),
            }));
        }
        if let Some(said) = &look.said {
            page.push(says(said));
        }
        let mut rest = look.text.as_deref().unwrap_or_default();
        while !rest.is_empty() {
            let (block, more) = rest.split_at(one_block(rest));
            page.push(Block::CodeBlock(block.trim_end_matches('\n').to_string()));
            rest = more;
        }
    }
}

/// How much of `text` fits into one block, up to the end of a line if it can.
fn one_block(text: &str) -> usize {
    let most = text.floor_char_boundary(MAX_TEXT_BYTES);
    if most == text.len() {
        return most;
    }
    text[..most].rfind('\n').map_or(most, |end| end + 1)
}

/// Text that a page takes: control characters other than a new line and a tab
/// are shown as a mark.
fn readable(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let shown = |ch: char| match ch.is_control() && ch != '\n' && ch != '\t' {
        true => '\u{fffd}',
        false => ch,
    };
    text.chars().map(shown).collect()
}

fn short(name: &str) -> String {
    let name = readable(name).replace(['\n', '\t'], " ");
    if name.len() <= MAX_NAME {
        return name;
    }
    let half = (MAX_NAME - '…'.len_utf8()) / 2;
    let start = &name[..name.floor_char_boundary(half)];
    let end = &name[name.ceil_char_boundary(name.len() - half)..];
    format!("{start}…{end}")
}

fn items(count: u64) -> String {
    match count {
        1 => "1 item".into(),
        _ => format!("{count} items"),
    }
}

fn bytes(size: u64) -> String {
    let mut value = size as f64;
    for unit in ["bytes", "KB", "MB"] {
        if value < 1024.0 {
            return match unit {
                "bytes" => format!("{size} bytes"),
                _ => format!("{value:.1} {unit}"),
            };
        }
        value /= 1024.0;
    }
    format!("{value:.1} GB")
}

fn plain(text: &str) -> Vec<Span> {
    let text = readable(text);
    vec![Span::Plain(
        text[..text.floor_char_boundary(MAX_TEXT_BYTES)].to_string(),
    )]
}

fn heading(level: u8, text: &str) -> Block {
    Block::Heading((level, plain(text)))
}

fn says(text: &str) -> Block {
    Block::Paragraph(plain(text))
}

fn button(action: &str, label: &str) -> Button {
    Button {
        action: action.into(),
        label: plain(label),
        grant: None,
    }
}

fn select(action: &str, label: &str, options: Vec<String>, selected: &str) -> Block {
    Block::Choice(Choice {
        control: button(action, label),
        state: ChoiceState::Select(Selection {
            options,
            selected: selected.into(),
        }),
    })
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
