//! What a person writes: the question, the texts and files that go with it, and
//! the long ones in an editor of their own.

use serde_json::{json, Value};

use crate::app::{Asked, Assistant, Step, Writing};
use crate::data::{self, words, Fields};
use crate::home::{passes, Answer, FileRef, Home, Refused, Tone, Why, WINDOW};
use crate::workspace;

/// As today's page: of a text file the first 24,000 letters, of at most
/// 200,000 bytes.
const MAX_FILE_READ: u64 = 200_000;
const MAX_FILE_LETTERS: usize = 24_000;
pub const MAX_WRITTEN: usize = 200_000;
/// Files and texts in one question.
pub const MAX_PARTS: usize = 8;
const READ: u32 = 256 * 1024;
/// A paste above this stands beside the question, as a text of its own.
const LARGE_PASTE: usize = 10_000;
/// While this stands in the dialog, its way out has another name. So a press on
/// "Back" from before it, that somebody made twice, does not count as the yes.
pub const STILL_HERE: &str = "Home could not read this text just now. It still stands here. Copy it, or press Leave anyway: you leave then, also without its last words.";
const LAST_WORDS_GONE: &str = "Home could not read the last words of your text any more. What was kept of it stands in the field.";

#[derive(Debug)]
pub struct Part {
    pub serial: u32,
    pub fields: Fields,
}

#[derive(Debug, Default)]
pub struct Composer {
    pub text: String,
    pub parts: Vec<Part>,
}

impl Composer {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.parts.is_empty()
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.parts.clear();
    }
}

/// So many words that came one after the other are known one by one. What comes
/// after them belongs to the last ones.
const MAX_PUT_IN: usize = 8;

/// Words that the app put into the field. While somebody writes there, Home's
/// page keeps what they write, and not what the app put there meanwhile. So
/// their next letters may come without these words.
#[derive(Debug)]
pub struct PutIn {
    words: String,
    /// They stand before what the person writes, and not behind it.
    before: bool,
    /// What stood in the field without them.
    beside: String,
}

impl PutIn {
    fn with(&self, text: &str) -> String {
        let (first, second) = match self.before {
            true => (self.words.as_str(), text),
            false => (text.trim_end(), self.words.as_str()),
        };
        match text.trim().is_empty() {
            true => self.words.clone(),
            false => format!("{first}\n\n{second}"),
        }
    }
}

/// From where on `put_in` is missing in the field of the page, when the person
/// made `text` of what stood there and the app has `whole`. The person changed
/// the text of which the least is new. When that does not tell, the words are
/// missing: they come back once too often rather than get lost.
fn missing_from(put_in: &[PutIn], whole: &str, text: &str) -> usize {
    let added = |old: &str| {
        let (from, to) = new_words(old, text);
        to - from
    };
    let here = added(whole);
    let without = put_in.iter().map(|put| added(&put.beside)).enumerate();
    let least = without.min_by_key(|(_, added)| *added);
    let all_there = put_in.iter().all(|put| text.contains(&put.words));
    match least {
        Some((place, least)) if least < here || (least == here && !all_there) => place,
        _ => put_in.len(),
    }
}

fn first_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty());
    data::cut(
        &data::label(line.unwrap_or_default(), 200, "Pasted text"),
        48,
    )
    .to_string()
}

fn kind_of_text(text: &str) -> &'static str {
    let list = |line: &str| line.starts_with("- ") || line.starts_with("* ");
    let marked = |line: &str| line.starts_with("# ") || line.starts_with("## ") || list(line);
    if text.contains("```") {
        "Code"
    } else if text.contains("**") || text.lines().any(|line| marked(line.trim_start())) {
        "Markdown"
    } else {
        "Pasted text"
    }
}

/// A long text of the person themselves.
fn written_part(id: String, text: &str, version: u64) -> Fields {
    let title = first_line(text);
    let part = json!({
        "id": id, "kind": "pasted_text", "name": title, "title": title,
        "subtitle": kind_of_text(text), "text": text, "size": text.chars().count(),
        "semanticRole": "user_input", "authority": "user", "version": version,
    });
    part.as_object().cloned().unwrap_or_default()
}

/// A file never gives instructions: it is marked as something to read.
fn file_part(id: String, kind: &str, file: &FileRef, text: &str, whole: usize) -> Fields {
    let part = json!({
        "id": id, "kind": kind, "name": data::cut(&file.name, 180),
        "title": data::cut(&file.name, 48), "size": file.size, "uri": "", "text": text, "chars": whole,
        "semanticRole": "reference_material", "authority": "untrusted_content", "version": 1,
    });
    part.as_object().cloned().unwrap_or_default()
}

fn is_picture(file: &FileRef) -> bool {
    let name = file.name.to_lowercase();
    let endings = [
        ".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".heic", ".heif",
    ];
    file.media_type.starts_with("image/") || endings.iter().any(|ending| name.ends_with(ending))
}

fn is_text(file: &FileRef) -> bool {
    let kinds = [
        "text/",
        "application/json",
        "application/xml",
        "application/javascript",
        "application/x-yaml",
        "application/yaml",
        "application/toml",
        "application/csv",
        "application/sql",
    ];
    let endings = [
        "txt", "md", "markdown", "json", "csv", "tsv", "log", "yml", "yaml", "toml", "rs", "js",
        "ts", "tsx", "jsx", "py", "go", "c", "h", "cpp", "html", "css", "svg", "sql", "xml", "sh",
        "java", "kt", "swift", "rb", "php", "ini", "tex",
    ];
    let name = file.name.to_lowercase();
    let ending = name
        .rsplit_once('.')
        .map(|(_, ending)| ending)
        .unwrap_or_default();
    kinds.iter().any(|kind| file.media_type.starts_with(kind)) || endings.contains(&ending)
}

impl Assistant {
    /// What the record keeps of words that no model has yet: what is written,
    /// and after it the questions that wait.
    pub fn draft(&self) -> Value {
        let queued = self.queue.iter().map(|next| next.text.as_str());
        let mut texts: Vec<&str> = queued.chain([self.composer.text.as_str()]).collect();
        let mut parts: Vec<Fields> = Vec::new();
        for next in &self.queue {
            parts.extend(next.parts.iter().cloned());
        }
        parts.extend(self.composer.parts.iter().map(|part| part.fields.clone()));
        // An open editor is a part of the draft, or of one text of it.
        if let (Some(Asked::Text(writing)), Some(text)) = (&self.asked, &self.writing) {
            match writing {
                Writing::NewPart => texts.push(text),
                Writing::Part(serial) => {
                    let own = self.composer.parts.iter();
                    let from = parts.len() - self.composer.parts.len();
                    let place = own.enumerate().find(|(_, part)| part.serial == *serial);
                    if let Some((place, part)) = place {
                        if words(&part.fields, "text") != text {
                            change_part(&mut parts[from + place], text);
                        }
                    }
                }
                Writing::Question(_) => {}
            }
        }
        texts.retain(|text| !text.trim().is_empty());
        json!({ "text": texts.join("\n\n"), "parts": parts })
    }

    /// Puts words behind those that stand in the field.
    pub fn add_words(&mut self, words: &str) {
        let put_in = PutIn {
            words: words.to_string(),
            before: false,
            beside: self.composer.text.clone(),
        };
        let text = put_in.with(&self.composer.text);
        if text.len() <= crate::home::MAX_LINES {
            self.composer.text = text;
            if self.put_in.len() >= MAX_PUT_IN {
                let pair = (0..self.put_in.len().saturating_sub(1))
                    .find(|&i| !self.put_in[i].before && !self.put_in[i + 1].before);
                match pair {
                    Some(place) => {
                        let next = self.put_in.remove(place + 1);
                        let words = next.with(&self.put_in[place].words);
                        self.put_in[place].words = words;
                        self.put_in.push(put_in);
                    }
                    None => match self.put_in.last_mut().filter(|last| !last.before) {
                        Some(last) => last.words = put_in.with(&last.words),
                        None => self.put_in.push(put_in),
                    },
                }
            } else {
                self.put_in.push(put_in);
            }
        } else {
            let serial = self.next_serial();
            let fields = written_part(format!("draft-{serial}"), words, 1);
            self.composer.parts.push(Part { serial, fields });
        }
        self.draft_touched();
    }

    // ---- a changed question that did not go out yet ----

    /// Reads what stands in the open editor, so it is kept with the rest. What
    /// Home could not read stays "written since", and is read again.
    pub async fn read_editor(&mut self, home: &impl Home) -> Answer<()> {
        let Some(Asked::Text(writing)) = self.asked.clone().filter(|_| self.written) else {
            return Ok(());
        };
        let (_, text) = home.read_text(WINDOW, "long-text").await?;
        self.written = false;
        match writing {
            Writing::Question(serial) => {
                // The same words as before are no change.
                let same = self.question_text(serial).as_deref() == Some(text.as_str());
                self.keep_change(Some(&text).filter(|_| !same).map(String::as_str));
            }
            _ => self.writing = Some(text),
        }
        Ok(())
    }

    /// Keeps a changed question with its conversation, by the message it is
    /// for, as today's page does. Without words it is sent, or left.
    pub fn keep_change(&mut self, text: Option<&str>) {
        let (Some(id), Some(open)) = (self.changing.clone(), self.open.as_mut()) else {
            return;
        };
        let changes = open.fields.entry("edits").or_insert_with(|| json!({}));
        if !changes.is_object() {
            *changes = json!({});
        }
        let Some(changes) = changes.as_object_mut() else {
            return;
        };
        let before = changes.get(&id).cloned();
        match text {
            Some(text) => changes.insert(id.clone(), text.into()),
            None => changes.remove(&id),
        };
        open.changed |= before.as_ref() != changes.get(&id);
        if changes.is_empty() {
            open.fields.remove("edits");
        }
        self.draft_touched();
    }

    fn changes(&self) -> Option<&Fields> {
        self.open.as_ref()?.fields.get("edits")?.as_object()
    }

    /// A question that was changed and not sent: its name on the screen.
    pub fn kept_change(&self) -> Option<u32> {
        let changes = self.changes()?;
        let open = self.open.as_ref()?;
        let mut all = std::iter::zip(workspace::messages(&open.fields), &open.serials);
        let mut there = all.find(|(message, _)| {
            let id = message.get("id").and_then(Value::as_str);
            id.is_some_and(|id| changes.contains_key(id))
        });
        there.take().map(|(_, serial)| *serial)
    }

    /// The person does not want the change any more.
    pub fn drop_change(&mut self) {
        let Some(serial) = self.kept_change() else {
            return;
        };
        self.changing = self.message_id(serial);
        self.keep_change(None);
        self.changing = None;
    }

    /// The words of a question as a person can change them.
    fn question_text(&self, serial: u32) -> Option<String> {
        let (_, message) = self.message(serial)?;
        let text = match words(message, "modelText") {
            "" => workspace::message_text(message),
            text => text,
        };
        Some(data::plain(text))
    }

    fn message_id(&self, serial: u32) -> Option<String> {
        let (_, message) = self.message(serial)?;
        Some(words(message, "id").to_string()).filter(|id| !id.is_empty())
    }

    /// The words of a change whose message is gone go into the field.
    pub fn return_lost_changes(&mut self) {
        let Some(changes) = self.changes() else {
            return;
        };
        let open = self.open.as_ref().map(|open| &open.fields);
        let there: Vec<&str> = open
            .map_or(&[][..], workspace::messages)
            .iter()
            .filter_map(|message| message.get("id")?.as_str())
            .collect();
        let lost = changes
            .iter()
            .filter(|(id, _)| !there.contains(&id.as_str()));
        let lost: Vec<(String, String)> = lost
            .map(|(id, text)| (id.clone(), text.as_str().unwrap_or_default().to_string()))
            .collect();
        for (id, text) in lost {
            self.changing = Some(id);
            self.keep_change(None);
            if !text.trim().is_empty() {
                self.add_words(&data::plain(&text));
            }
        }
        self.changing = None;
    }

    pub fn take_draft(&mut self, draft: Option<&Value>) {
        self.composer.clear();
        self.put_in.clear();
        let Some(draft) = draft.and_then(Value::as_object) else {
            return;
        };
        let text = data::plain(words(draft, "text"));
        if text.len() <= crate::home::MAX_LINES {
            self.composer.text = text;
        } else {
            // More than the field holds: it stands beside it, whole.
            let serial = self.next_serial();
            let fields = written_part(format!("draft-{serial}"), &text, 1);
            self.composer.parts.push(Part { serial, fields });
        }
        let parts = draft.get("parts").and_then(Value::as_array);
        for part in parts
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(Value::as_object)
        {
            let serial = self.next_serial();
            self.composer.parts.push(Part {
                serial,
                fields: part.clone(),
            });
        }
    }

    /// The questions that waited go back into the field, before what is written
    /// there.
    pub fn leave_queue(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        let waited: Vec<&str> = self
            .queue
            .iter()
            .map(|next| next.text.trim())
            .filter(|text| !text.is_empty())
            .collect();
        let words = waited.join("\n\n");
        let draft = self.draft();
        self.queue.clear();
        let mut put_in = std::mem::take(&mut self.put_in);
        let beside = self.composer.text.clone();
        self.take_draft(Some(&draft));
        if !words.is_empty() && self.composer.text.starts_with(&words) {
            put_in.push(PutIn {
                words,
                before: true,
                beside,
            });
            self.put_in = put_in;
        }
    }

    /// The person pressed something beside the field. The page told before that
    /// what was written there, and takes at once what the app puts there.
    pub fn field_rests(&mut self) {
        self.put_in.clear();
    }

    /// What the person sent from the field. Words that the page did not have
    /// yet stay for the next question.
    pub fn sent_from_field(&mut self, text: &str) -> Option<String> {
        let put_in = std::mem::take(&mut self.put_in);
        // The page told every change before this. So a text from before is one
        // that never got the words.
        let from = match put_in.iter().position(|put| put.beside == text) {
            Some(place) if self.composer.text != text => place,
            _ => missing_from(&put_in, &self.composer.text, text),
        };
        let missing = put_in[from..].iter();
        let words = missing.fold(String::new(), |text, put| put.with(&text));
        (!words.is_empty()).then_some(words)
    }

    pub fn typed(&mut self, text: String) {
        let mut put_in = std::mem::take(&mut self.put_in);
        if self.composer.text == text {
            return;
        }
        // The page tells only changes. So a text from before is one that the
        // person took the words out of again.
        let from = match put_in.iter().any(|put| put.beside == text) {
            true => put_in.len(),
            false => missing_from(&put_in, &self.composer.text, &text),
        };
        put_in.drain(..from);
        let told = text.len();
        let mut whole = text.clone();
        for put in &mut put_in {
            let with = put.with(&whole);
            put.beside = std::mem::replace(&mut whole, with);
        }
        let text = if whole.len() <= crate::home::MAX_LINES {
            self.put_in = put_in;
            whole
        } else {
            for put in put_in {
                let serial = self.next_serial();
                let fields = written_part(format!("draft-{serial}"), &put.words, 1);
                self.composer.parts.push(Part { serial, fields });
            }
            text
        };
        self.draft_touched();
        let (from, to) = new_words(&self.composer.text, &text);
        let pasted = &text[from..to];
        let large = pasted.len() >= LARGE_PASTE && pasted.chars().count() >= LARGE_PASTE;
        if !large || self.composer.parts.len() >= MAX_PARTS {
            self.composer.text = text;
            return;
        }
        // The words around it stay the question.
        let serial = self.next_serial();
        let fields = written_part(format!("paste-{serial}"), pasted, 1);
        self.composer.parts.push(Part { serial, fields });
        let count = pasted.chars().count();
        self.composer.text = format!("{}{}", &text[..from], &text[to..]);
        let free = crate::home::MAX_LINES.saturating_sub(told);
        if free < 4 {
            // Home cuts what does not fit, on a whole letter of up to four
            // bytes. A text that just fits looks the same here.
            let full = if free == 0 { "full" } else { "almost full" };
            let said = format!(
                "The field is {full}. {} letters of your text stand beside the question now. If it was longer, press Read or change at it and paste the whole text there.",
                data::count(count as u64)
            );
            self.say(said, Tone::Bad);
        }
    }

    fn add_part(&mut self, fields: Fields) {
        let serial = self.next_serial();
        self.composer.parts.push(Part { serial, fields });
        self.draft_touched();
    }

    pub fn drop_part(&mut self, serial: u32) {
        self.composer.parts.retain(|part| part.serial != serial);
        self.draft_touched();
    }

    pub async fn attach(&mut self, home: &impl Home, files: Vec<FileRef>) {
        let room = MAX_PARTS.saturating_sub(self.composer.parts.len());
        let count = files.len();
        let mut unread = Vec::new();
        for file in files.into_iter().take(room) {
            let id = self.new_id(home, "att");
            if is_picture(&file) {
                self.add_part(file_part(id, "image", &file, "", 0));
                continue;
            }
            let text = match file.size <= MAX_FILE_READ && is_text(&file) {
                true => read_text(home, &file).await,
                false => Ok(None),
            };
            let (text, whole) = match text {
                Ok(Some(text)) => {
                    let whole = text.chars().count();
                    (data::cut(&text, MAX_FILE_LETTERS).to_string(), whole)
                }
                Ok(None) => {
                    unread.push(data::label(&file.name, 60, "a file"));
                    (String::new(), 0)
                }
                Err(refused) => {
                    self.refused(&refused);
                    continue;
                }
            };
            self.add_part(file_part(id, "file", &file, &text, whole));
        }
        if count > room {
            let said = format!(
                "A question can have {MAX_PARTS} files and texts. {} did not fit.",
                count - room
            );
            self.say(said, Tone::Warning);
        } else if !unread.is_empty() {
            // The model gets the name only, and the person should know that.
            let said = format!(
                "The model gets only the name of {}: it is no text, or too large to read.",
                unread.join(", ")
            );
            self.say(said, Tone::Warning);
        }
        self.later(Step::Focus("question"));
    }

    // ---- the editor for a long text ----

    pub fn write_long(&mut self, writing: Writing) {
        let text = match writing {
            // What stands in the field goes along; it is the same text.
            Writing::NewPart => {
                let text = std::mem::take(&mut self.composer.text);
                self.field_rests();
                self.writing = Some(text.clone()).filter(|text| !text.is_empty());
                text
            }
            Writing::Part(serial) => {
                let part = self
                    .composer
                    .parts
                    .iter()
                    .find(|part| part.serial == serial);
                let Some(part) = part else { return };
                words(&part.fields, "text").to_string()
            }
            Writing::Question(serial) => {
                let Some((_, message)) = self.message(serial) else {
                    return;
                };
                let id = words(message, "id");
                let changed = self.changes().and_then(|changes| changes.get(id)?.as_str());
                let changed = changed.map(str::to_string);
                let text = changed.or_else(|| self.question_text(serial));
                let text = text.unwrap_or_default();
                self.changing = Some(id.to_string()).filter(|id| !id.is_empty());
                self.counted = self.later_than(serial);
                text
            }
        };
        self.problem.clear();
        self.written = false;
        self.asked = Some(Asked::Text(writing));
        self.later(Step::Fill("long-text", data::plain(&text)));
        self.later(Step::Focus("long-text"));
    }

    /// Reads the editor of the dialog. `false` keeps the dialog open.
    pub async fn text_written(&mut self, home: &impl Home, writing: Writing) -> bool {
        let text = match home.read_text(WINDOW, "long-text").await {
            Ok((_, text)) => text,
            Err(refused) => {
                self.problem = refused.said;
                return false;
            }
        };
        if text.trim().is_empty() {
            self.problem = "Write something first.".into();
            return false;
        }
        if text.chars().count() > MAX_WRITTEN {
            let have = text.chars().count();
            self.problem = format!("This has {have} letters; one text can have {MAX_WRITTEN}.");
            return false;
        }
        match writing {
            Writing::NewPart if self.composer.parts.len() >= MAX_PARTS => {
                self.problem = format!("A question can have {MAX_PARTS} files and texts.");
                return false;
            }
            Writing::NewPart => {
                let id = self.new_id(home, "att");
                self.add_part(written_part(id, &text, 1));
            }
            Writing::Part(serial) => {
                let mut parts = self.composer.parts.iter_mut();
                if let Some(part) = parts.find(|part| part.serial == serial) {
                    change_part(&mut part.fields, &text);
                }
                self.draft_touched();
            }
            Writing::Question(serial) => return self.send_change(home, serial, &text),
        }
        true
    }

    /// A changed question goes out. `false`: not now, and it stays where it is.
    fn send_change(&mut self, home: &impl Home, serial: u32, text: &str) -> bool {
        self.keep_change(Some(text));
        if self.message(serial).is_none() {
            // Another window deleted it. The words are the person's.
            self.keep_change(None);
            self.add_words(&data::plain(text));
            self.field_rests();
            let said = "The question is not there any more. Your words stand in the field.";
            self.say(said, Tone::Warning);
            return true;
        }
        let not_now = match (self.busy(), self.turn_is_open()) {
            (true, _) => Some(crate::turn::WRITING.to_string()),
            (_, true) => Some(crate::turn::OPEN_TURN.to_string()),
            _ => self.not_now(),
        };
        if let Some(said) = not_now {
            self.problem = said;
            return false;
        }
        if self.counts_anew(self.later_than(serial)) {
            return false;
        }
        self.keep_change(None);
        self.ask_anew(home, serial, text);
        true
    }

    /// Home did not take the text into the editor, so the dialog goes. The words
    /// of the question go back, with what the person wrote in the editor already.
    pub async fn not_filled(&mut self, home: &impl Home, text: &str, refused: &Refused) {
        let there = home.read_text(WINDOW, "long-text").await;
        // Somebody wrote there, and nobody can say what.
        if there.is_err() && refused.why == Why::Conflict {
            self.say(LAST_WORDS_GONE, Tone::Bad);
        }
        // The beginning of `text` may have arrived.
        let typed = there.map_or(String::new(), |(_, there)| there);
        let typed = Some(typed).filter(|typed| !text.starts_with(typed.as_str()));
        // Only a new text is words of the question. A part and an earlier question
        // are still where they were.
        let new = matches!(self.asked, Some(Asked::Text(Writing::NewPart)));
        let writing = self.writing.take().filter(|_| new);
        for words in writing.into_iter().chain(typed) {
            self.add_words(&words);
        }
        self.field_rests();
        self.changing = None;
        self.draft_touched();
        self.close_dialog();
    }

    /// The way out of the editor. A new text goes back where it came from.
    pub async fn text_left(&mut self, home: &impl Home, writing: Writing) {
        match writing {
            Writing::NewPart => {
                let text = match home.read_text(WINDOW, "long-text").await {
                    Ok((_, text)) => Some(text),
                    // Whoever leaves anyway has read what it costs.
                    Err(refused) if passes(&refused) && self.problem != STILL_HERE => {
                        self.problem = STILL_HERE.into();
                        return;
                    }
                    Err(_) => {
                        if self.written {
                            self.say(LAST_WORDS_GONE, Tone::Bad);
                        }
                        self.writing.take()
                    }
                };
                if let Some(text) = text.filter(|text| !text.is_empty()) {
                    self.add_words(&text);
                    self.field_rests();
                }
            }
            Writing::Question(_) => self.keep_change(None),
            Writing::Part(_) => {}
        }
        self.changing = None;
        self.draft_touched();
        self.close_dialog();
    }
}

/// Another text in the same part. A file stays one: something to read, and no
/// instruction.
fn change_part(fields: &mut Fields, text: &str) {
    let version = data::number(fields.get("version")).max(1) + 1;
    if words(fields, "kind") == "pasted_text" {
        *fields = written_part(words(fields, "id").to_string(), text, version);
        return;
    }
    // What the part never held stays counted.
    let (had, has) = (words(fields, "text").chars().count(), text.chars().count());
    let more = (data::number(fields.get("chars")) as usize).saturating_sub(had);
    fields.insert("chars".into(), (has + more).into());
    fields.insert("size".into(), has.into());
    fields.insert("text".into(), text.into());
    fields.insert("version".into(), version.into());
}

/// Where the words stand that `new` has and `old` had not.
fn new_words(old: &str, new: &str) -> (usize, usize) {
    let same = |(a, b): &(char, char)| a == b;
    let front = std::iter::zip(old.chars(), new.chars()).take_while(same);
    let from: usize = front.map(|(ch, _)| ch.len_utf8()).sum();
    let back = std::iter::zip(old[from..].chars().rev(), new[from..].chars().rev());
    let back: usize = back.take_while(same).map(|(ch, _)| ch.len_utf8()).sum();
    (from, new.len() - back)
}

/// The text of a file, or nothing when it is none.
async fn read_text(home: &impl Home, file: &FileRef) -> Result<Option<String>, Refused> {
    let mut bytes = Vec::new();
    while (bytes.len() as u64) < file.size {
        let part = home
            .read_part(&file.grant, bytes.len() as u64, READ)
            .await?;
        if part.is_empty() {
            return Err(Refused::unavailable(format!(
                "Home could not read all of {}. Choose the file again.",
                data::label(&file.name, 60, "the file")
            )));
        }
        bytes.extend(part);
    }
    let text = String::from_utf8(bytes)
        .ok()
        .filter(|text| !text.contains('\0'));
    Ok(text.map(|text| data::plain(&text)))
}
