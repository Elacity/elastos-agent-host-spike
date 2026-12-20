use crate::elastos::bus::ui::{Block, Button, Choice, ChoiceState, Confirmation, Selection, Span};
use elastos_frame_rules::*;
use serde::Deserialize;
use serde_json::Value;

type Result<T> = std::result::Result<T, &'static str>;
const FORMAT: &str = "Choose a ZIP, TAR, TAR.GZ or TGZ archive.";
const UNSAFE: &str = "This archive contains an unsafe entry.";
const LIST: &str = "Could not read the archive entries.";
const ROOTS: &str = "Could not read the destination folders.";
const PREVIEW: &str = "Could not read the selected file.";
const REPORT: &str = "Could not verify the extraction result.";
const FOLDER: &str = "Folders have no text preview.";
const POLICIES: [(&str, &str); 3] = [
    ("keep_both", "Keep both items"),
    ("replace", "Replace the existing item"),
    ("skip", "Skip the incoming item"),
];
// The select label lists up to 16 names with a newline and a numbered prefix.
const MAX_FOLDER_NAME: usize = 48;
const _: () = assert!("Destination".len() + MAX_OPTIONS * (5 + MAX_FOLDER_NAME) <= MAX_TEXT_BYTES);
const MAX_REPLY: usize = 1024 * 1024;
const _: () = assert!(MAX_OPTIONS * 600 + 4 * MAX_TEXT_BYTES <= MAX_DOCUMENT_BYTES);

fn require(valid: bool, why: &'static str) -> Result<()> {
    valid.then_some(()).ok_or(why)
}

fn read(bytes: &[u8], why: &'static str) -> Result<Value> {
    require(bytes.len() <= MAX_REPLY, "The reply exceeds 1 MiB.")?;
    let mut r: Value = serde_json::from_slice(bytes).map_err(|_| why)?;
    require(r["status"] == "ok", why)?;
    Ok(r.get_mut("data").ok_or(why)?.take())
}

#[derive(Deserialize, PartialEq)]
struct Object {
    uri: String,
    name: String,
    revision: String,
}

#[derive(Deserialize)]
struct Entry {
    path: String,
    display_path: String,
    kind: String,
    size: Option<u64>,
    safety: Value,
}

struct Destination {
    id: String,
    label: String,
    uri: String,
}

pub struct Viewer {
    object: Object,
    entries: Vec<Entry>,
    truncated: bool,
    start: usize,
    selected: Option<usize>,
    roots: Vec<Destination>,
    root: usize,
    policy: usize,
    detail: Option<Block>,
}

impl Viewer {
    pub fn open(uri: &str, stat: &[u8], list: &[u8], roots: &[u8]) -> Result<Self> {
        let details = "Could not read the archive details.";
        let stat = read(stat, details)?;
        let object = Object::deserialize(&stat["object"]).map_err(|_| details)?;
        require(control_refusal(&object.name).is_none(), details)?;
        let name = object.name.to_ascii_lowercase();
        let family = match name.rsplit_once('.').map(|(_, ext)| ext) {
            Some("zip") => "zip",
            Some("tar") => "tar",
            Some("tgz") => "tar.gz",
            Some("gz") if name.ends_with(".tar.gz") => "tar.gz",
            _ => return Err(FORMAT),
        };
        let list = read(list, LIST)?;
        require(list["family"] == family, FORMAT)?;
        let current = Object::deserialize(&list["object"]).map_err(|_| LIST)?;
        let stale = object.revision.is_empty() || object != current;
        if stale || object.uri != uri || list["uri"] != uri {
            return Err("The archive changed. Open it again.");
        }
        let entries = Vec::<Entry>::deserialize(&list["entries"]).map_err(|_| LIST)?;
        require(entries.len() <= 512, "The list exceeds 512 entries.")?;
        for e in &entries {
            let path = &e.path;
            if e.safety["status"] != "safe"
                || !matches!(e.kind.as_str(), "file" | "directory")
                || path.contains(['\\', '\0'])
                || path.split('/').any(|p| matches!(p, "" | "." | ".."))
                || path.as_bytes().get(1) == Some(&b':') && path.as_bytes()[0].is_ascii_alphabetic()
                || e.display_path.is_empty()
                || control_refusal(&e.display_path).is_some()
            {
                return Err(UNSAFE);
            }
            let len = e.display_path.len();
            require(len <= 500, "An entry name exceeds 500 bytes.")?;
            let size = match (e.size, e.kind.as_str()) {
                (Some(size), _) => size,
                (None, "directory") => 0,
                _ => return Err("Could not read the file size."),
            };
            require(size <= 100 * 1024 * 1024, "An entry exceeds 100 MiB.")?;
        }
        let folders = read(roots, ROOTS)?;
        let rows = folders["roots"].as_array().ok_or(ROOTS)?;
        require(rows.len() <= MAX_OPTIONS, "Too many destination folders.")?;
        let mut roots: Vec<Destination> = Vec::new();
        for r in rows {
            let id = r["id"].as_str().ok_or(ROOTS)?;
            let uri = r["uri"].as_str().ok_or(ROOTS)?;
            let folder = matches!(r["kind"].as_str(), Some("directory" | "principal-root"));
            let trash = id == "trash" || uri.contains("/.Trash");
            if !folder || trash || r["metadata"]["readonly"] == true {
                continue;
            }
            let unique = roots.iter().all(|old| old.id != id);
            require(action_refusal(id).is_none() && unique, ROOTS)?;
            require(uri.starts_with("localhost://"), ROOTS)?;
            let label = r["label"]
                .as_str()
                .filter(|s| !s.trim().is_empty() && !s.contains(char::is_control))
                .ok_or("Could not read a destination folder name.")?;
            require(
                label.len() <= MAX_FOLDER_NAME,
                "A destination folder name exceeds 48 bytes.",
            )?;
            roots.push(Destination {
                id: id.into(),
                label: label.into(),
                uri: uri.into(),
            });
        }
        Ok(Self {
            object,
            entries,
            truncated: list["limits"]["truncated"].as_bool().ok_or(LIST)?,
            start: 0,
            selected: None,
            roots,
            root: 0,
            policy: 0,
            detail: None,
        })
    }

    // Reserve one choice for clearing selection and ten blocks for the surrounding controls.
    fn page(&self) -> std::ops::Range<usize> {
        self.start..self.entries.len().min(self.start + page_size(MAX_BLOCKS))
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.map(|i| self.entries[i].path.as_str())
    }

    pub fn archive(&self) -> (&str, &str) {
        (&self.object.uri, &self.object.revision)
    }

    pub fn destination(&self) -> Option<(&str, &str)> {
        let root = self.roots.get(self.root)?;
        Some((&root.uri, POLICIES[self.policy].0))
    }

    pub fn change(&mut self, action: &str, value: &str) -> Result<()> {
        let step = page_size(MAX_BLOCKS);
        let matches_choice = |i: &usize| (i + 1).to_string() == value;
        let entry = self.page().find(matches_choice);
        match action {
            "archive.root" => {
                let i = (0..self.roots.len()).find(matches_choice);
                self.root = i.ok_or("Choose a destination folder.")?;
                return Ok(());
            }
            "archive.policy" => {
                let i = (0..POLICIES.len()).find(matches_choice);
                self.policy = i.ok_or("Choose how to handle matching names.")?;
                return Ok(());
            }
            "archive.next" if self.page().end < self.entries.len() => self.start += step,
            "archive.prev" if self.start > 0 => self.start -= step,
            "archive.entry" if value == "choose" || entry.is_some() => (),
            _ => return Err("Choose an item on this page."),
        }
        self.selected = entry.filter(|_| action == "archive.entry");
        self.detail = self.folder_selected().then(|| paragraph(FOLDER));
        Ok(())
    }

    /// A folder can be extracted without requesting a file preview.
    pub fn folder_selected(&self) -> bool {
        self.selected
            .is_some_and(|i| self.entries[i].kind == "directory")
    }

    pub fn preview(&mut self, bytes: &[u8]) -> Result<()> {
        require(!self.folder_selected(), FOLDER)?;
        let data = read(bytes, PREVIEW)?;
        let object = Object::deserialize(&data["object"]).map_err(|_| PREVIEW)?;
        let e = &data["entry"];
        let p = &data["preview"];
        require(object == self.object, PREVIEW)?;
        require(e["path"] == self.selected().ok_or(PREVIEW)?, PREVIEW)?;
        let safe = e["safety"]["status"] == "safe" && e["kind"] == "file";
        require(safe, UNSAFE)?;
        let truncated = p["truncated"].as_bool().ok_or(PREVIEW)?;
        self.detail = Some(match p.get("text") {
            Some(Value::Null) => paragraph("Binary file. Text preview is unavailable."),
            Some(Value::String(t)) if control_refusal(t).is_some() => {
                paragraph("This file contains unsupported characters.")
            }
            Some(Value::String(t)) if t.is_empty() => paragraph("Empty text file."),
            Some(Value::String(t)) => Block::CodeBlock(cut(t, truncated)),
            _ => return Err(PREVIEW),
        });
        Ok(())
    }

    pub fn extracted(&mut self, bytes: &[u8]) -> Result<()> {
        let r = read(bytes, REPORT)?;
        let (dest, _) = self.destination().ok_or(REPORT)?;
        let same = r["source_uri"] == self.object.uri && r["destination_uri"] == dest;
        require(same && self.selected.is_some(), REPORT)?;
        let count = |key: &str| r["receipt"]["progress"][key].as_u64().ok_or(REPORT);
        let summary = match r["receipt"]["status"].as_str() {
            Some("cancelled") => "Extraction cancelled.".to_string(),
            Some("completed" | "completed_with_blocked_entries") => format!(
                "{} written, {} skipped, {} blocked.",
                count("written_entries")?,
                count("skipped_entries")?,
                count("blocked_entries")?
            ),
            _ => return Err(REPORT),
        };
        self.selected = None;
        self.detail = Some(paragraph(&summary));
        Ok(())
    }
}

fn page_size(blocks: usize) -> usize {
    (MAX_OPTIONS - 1).min(blocks - 10)
}

fn cut(text: &str, truncated: bool) -> String {
    if !truncated && text.len() <= MAX_TEXT_BYTES {
        return text.into();
    }
    let mark = "\n… Text shortened.";
    let end = text.floor_char_boundary(MAX_TEXT_BYTES - mark.len());
    format!("{}{mark}", &text[..end])
}

fn spans(text: &str) -> Vec<Span> {
    let label = if control_refusal(text).is_some() {
        "This text contains unsupported characters."
    } else {
        text
    };
    vec![Span::Plain(cut(label, false))]
}

fn paragraph(text: &str) -> Block {
    Block::Paragraph(spans(text))
}

fn button(action: &str, label: &str) -> Button {
    Button {
        action: action.into(),
        label: spans(label),
        grant: None,
    }
}

fn choice(action: &str, label: &str, options: Vec<String>, selected: String) -> Block {
    Block::Choice(Choice {
        control: button(action, label),
        state: ChoiceState::Select(Selection { options, selected }),
    })
}

// Home displays option IDs verbatim. Keep names in the label and send only numbers.
fn numbered_choice<'a>(
    action: &str,
    title: &str,
    names: impl Iterator<Item = &'a str>,
    selected: usize,
) -> Block {
    let mut label = title.to_owned();
    let mut options = Vec::new();
    for (i, name) in names.enumerate() {
        let number = (i + 1).to_string();
        label.push_str(&format!("\n{number}. {name}"));
        options.push(number);
    }
    choice(action, &label, options, (selected + 1).to_string())
}

pub fn render_frame(view: Result<&Viewer>) -> Vec<Block> {
    let v = match view {
        Ok(v) => v,
        Err(why) => return vec![paragraph(why)],
    };
    let more = if v.truncated { " (partial list)" } else { "" };
    let title = Block::Heading((1, spans(&v.object.name)));
    let summary = format!("Entries listed: {}{more}", v.entries.len());
    let mut frame = vec![title, paragraph(&summary)];
    let mut ids = vec!["choose".to_string()];
    for i in v.page() {
        ids.push((i + 1).to_string());
        let e = &v.entries[i];
        let label = format!("{}. {} ({})", i + 1, e.display_path, e.kind);
        frame.push(paragraph(&label));
    }
    if !v.entries.is_empty() {
        let id = v.selected.map_or("choose".into(), |i| (i + 1).to_string());
        frame.push(choice("archive.entry", "Entry number", ids, id));
    }
    if v.start > 0 {
        frame.push(Block::Button(button("archive.prev", "Previous page")));
    }
    if v.page().end < v.entries.len() {
        frame.push(Block::Button(button("archive.next", "Next page")));
    }
    frame.extend(v.detail.clone());
    let Some(root) = v.roots.get(v.root) else {
        frame.push(paragraph("No writable folder is available."));
        return frame;
    };
    frame.push(numbered_choice(
        "archive.root",
        "Destination",
        v.roots.iter().map(|r| r.label.as_str()),
        v.root,
    ));
    frame.push(numbered_choice(
        "archive.policy",
        "If names match",
        POLICIES.iter().map(|p| p.1),
        v.policy,
    ));
    if let Some(i) = v.selected {
        let name = &v.entries[i].display_path;
        let prompt = format!(
            "Extract {name} to {}?\n{} if names match.",
            root.label, POLICIES[v.policy].1
        );
        frame.push(Block::ModalConfirm(Confirmation {
            opener: button("archive.extract", "Extract"),
            prompt: spans(&prompt),
        }));
    }
    frame
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const URI: &str = "localhost://Users/me/Notes.ZIP";

    fn ok(data: Value) -> Vec<u8> {
        serde_json::to_vec(&json!({"status":"ok","data":data})).unwrap()
    }

    fn object() -> Value {
        json!({"schema":"elastos.library.object/v1","uri":URI,"name":"Notes.ZIP",
            "kind":"file","mime":"application/zip","size":123,"created_at":0,"modified_at":1,
            "revision":"rev:123","availability":"local","published":false,"shared":false,
            "capabilities":["read"],"metadata":{"extra":{"nested":{"note":"🍋"}}}})
    }

    fn entry(path: &str) -> Value {
        json!({"path":path,"display_path":path,"kind":"file","size":1,"safety":{"status":"safe"}})
    }

    fn listing(n: usize) -> Value {
        let entries: Vec<_> = (1..=n).map(|i| entry(&format!("File {i}: 🍋"))).collect();
        json!({"schema":"elastos.library.archive-entries/v1","object":object(),"uri":URI,
            "family":"zip","entries":entries,"limits":{"max_entries":512,"returned_entries":n,"truncated":false}})
    }

    fn open(list: Vec<u8>) -> Result<Viewer> {
        with_roots(&list, vec![home()])
    }

    fn home() -> Value {
        json!({"schema":"elastos.library.root/v1","id":"home","label":"Home",
            "kind":"principal-root","uri":"localhost://Users/me"})
    }

    fn with_roots(list: &[u8], roots: Vec<Value>) -> Result<Viewer> {
        let stat = ok(json!({"object":object()}));
        Viewer::open(URI, &stat, list, &ok(json!({"roots":roots})))
    }

    fn message(b: &Block) -> &str {
        let Block::Paragraph(s) = b else { panic!() };
        plain(s)
    }

    fn plain(s: &[Span]) -> &str {
        let [Span::Plain(t)] = s else { panic!() };
        t
    }

    fn select<'a>(frame: &'a [Block], action: &str) -> (&'a str, &'a Selection) {
        frame
            .iter()
            .find_map(|block| {
                let Block::Choice(c) = block else { return None };
                let ChoiceState::Select(s) = &c.state else {
                    return None;
                };
                (c.control.action == action).then(|| (plain(&c.control.label), s))
            })
            .unwrap()
    }

    #[test]
    fn named_choices_send_provider_policies() {
        let dest = "localhost://Users/me/Documents";
        let docs = json!({"schema":"elastos.library.root/v1","id":"documents",
            "label":"Work: Notes 🍋","kind":"directory","uri":dest});
        let mut v = with_roots(&ok(listing(1)), vec![home(), docs]).unwrap();
        assert_eq!(v.archive(), (URI, "rev:123"));
        assert_eq!(v.destination(), Some(("localhost://Users/me", "keep_both")));
        v.change("archive.entry", "1").unwrap();
        v.change("archive.root", "2").unwrap();
        for (choice, id, label) in [
            ("1", "keep_both", "Keep both items"),
            ("2", "replace", "Replace the existing item"),
            ("3", "skip", "Skip the incoming item"),
        ] {
            v.change("archive.policy", choice).unwrap();
            assert_eq!(v.destination(), Some((dest, id)));
            let frame = render_frame(Ok(&v));
            let (names, roots) = select(&frame, "archive.root");
            assert_eq!(names, "Destination\n1. Home\n2. Work: Notes 🍋");
            assert_eq!(roots.options, ["1", "2"]);
            assert_eq!(roots.selected, "2");
            let (policies, options) = select(&frame, "archive.policy");
            assert_eq!(policies, "If names match\n1. Keep both items\n2. Replace the existing item\n3. Skip the incoming item");
            assert_eq!(options.options, ["1", "2", "3"]);
            assert_eq!(options.selected, choice);
            let Some(Block::ModalConfirm(c)) = frame.last() else {
                panic!()
            };
            assert_eq!(
                plain(&c.prompt),
                format!("Extract File 1: 🍋 to Work: Notes 🍋?\n{label} if names match.")
            );
        }
        for invalid in ["fail", "rename", "0", "4", "01", ""] {
            assert_eq!(
                v.change("archive.policy", invalid),
                Err("Choose how to handle matching names.")
            );
        }
        assert_eq!(
            v.change("archive.root", "3"),
            Err("Choose a destination folder.")
        );
        assert_eq!(v.destination(), Some((dest, "skip")));
    }

    #[test]
    fn folders_remain_extractable_without_a_preview() {
        let mut list = listing(2);
        list["entries"][0]["kind"] = json!("directory");
        list["entries"][0]["size"] = Value::Null;
        let mut v = open(ok(list.clone())).unwrap();
        v.change("archive.entry", "1").unwrap();
        let notice = "Folders have no text preview.";
        assert!(v.folder_selected());
        let frame = render_frame(Ok(&v));
        assert!(frame
            .iter()
            .any(|b| matches!(b, Block::Paragraph(s) if plain(s) == notice)));
        assert!(matches!(frame.last(), Some(Block::ModalConfirm(_))));
        let reply = ok(json!({"object":object(),"entry":list["entries"][0]}));
        assert_eq!(v.preview(&reply), Err(notice));
        assert_eq!(v.selected(), Some("File 1: 🍋"));
        v.change("archive.entry", "2").unwrap();
        assert!(!v.folder_selected());
        assert!(v.detail.is_none());
        assert_eq!(v.preview(&reply), Err(PREVIEW));
        list["entries"][0]["path"] = json!(v.selected().unwrap());
        let wrong_kind = ok(json!({"object":object(),"entry":list["entries"][0]}));
        assert_eq!(v.preview(&wrong_kind), Err(UNSAFE));
    }

    #[test]
    fn provider_truncation_and_terminal_receipts() {
        let mut list = listing(1);
        list["limits"]["truncated"] = json!(true);
        let mut v = open(ok(list.clone())).unwrap();
        assert_eq!(
            message(&render_frame(Ok(&v))[1]),
            "Entries listed: 1 (partial list)"
        );
        v.change("archive.entry", "1").unwrap();
        let preview = ok(json!({"object":object(),"entry":list["entries"][0],
            "preview":{"text":"short","truncated":true}}));
        v.preview(&preview).unwrap();
        assert!(matches!(&v.detail, Some(Block::CodeBlock(t)) if t == "short\n… Text shortened."));
        for (status, expected) in [
            ("cancelled", "Extraction cancelled."),
            (
                "completed_with_blocked_entries",
                "0 written, 0 skipped, 1 blocked.",
            ),
        ] {
            v.change("archive.entry", "1").unwrap();
            let r = ok(
                json!({"source_uri":URI,"destination_uri":"localhost://Users/me",
                "receipt":{"status":status,"progress":{"written_entries":0,"skipped_entries":0,"blocked_entries":1}}}),
            );
            v.extracted(&r).unwrap();
            assert_eq!(message(v.detail.as_ref().unwrap()), expected);
            assert_eq!(v.selected(), None);
        }
    }

    #[test]
    fn destination_labels_stay_readable() {
        for label in [
            json!(""),
            json!("  "),
            json!("a\0b"),
            json!("a\nb"),
            json!("a\tb"),
            Value::Null,
        ] {
            let mut root = home();
            root["label"] = label;
            assert_eq!(
                with_roots(&ok(listing(1)), vec![root]).err(),
                Some("Could not read a destination folder name.")
            );
        }
        let mut root = home();
        root["label"] = json!("x".repeat(49));
        assert_eq!(
            with_roots(&ok(listing(1)), vec![root]).err(),
            Some("A destination folder name exceeds 48 bytes.")
        );
        for name in [
            "Photos",
            "myFiles",
            "ZIP",
            "Plan?#",
            ".",
            "..",
            "[::1]",
            "Work: Notes 🍋",
        ] {
            let mut root = home();
            root["label"] = json!(name);
            let v = with_roots(&ok(listing(1)), vec![root]).unwrap();
            let frame = render_frame(Ok(&v));
            assert_eq!(
                select(&frame, "archive.root").0,
                format!("Destination\n1. {name}")
            );
        }
        assert_eq!(
            message(&render_frame(Err("bad\0text"))[0]),
            "This text contains unsupported characters."
        );
    }

    #[test]
    fn file_size_is_required() {
        let mut list = listing(1);
        list["entries"][0].as_object_mut().unwrap().remove("size");
        assert_eq!(
            open(ok(list.clone())).err(),
            Some("Could not read the file size.")
        );
        list["entries"][0]["size"] = Value::Null;
        assert_eq!(open(ok(list)).err(), Some("Could not read the file size."));
    }

    #[test]
    fn full_page_fits_host_text_budget() {
        let mut list = listing(512);
        for e in list["entries"].as_array_mut().unwrap() {
            e["display_path"] = json!("x".repeat(500));
            e["size"] = json!(104857600);
        }
        let roots = (0..MAX_OPTIONS).map(|i| json!({
            "id":format!("root{i}"),"kind":"directory","uri":format!("localhost://Users/me/{i}"),
            "label":format!("{i:048}")
        })).collect();
        let mut v = with_roots(&ok(list), roots).unwrap();
        v.object.name = "x".repeat(MAX_TEXT_BYTES);
        v.change("archive.next", "").unwrap();
        v.change("archive.entry", "16").unwrap();
        v.detail = Some(Block::CodeBlock("x".repeat(MAX_TEXT_BYTES)));
        let frame = render_frame(Ok(&v));
        let (label, folders) = select(&frame, "archive.root");
        assert!(label.ends_with(&format!("16. {:048}", 15)));
        assert_eq!(folders.options.len(), MAX_OPTIONS);
        let count = |text: &str| {
            assert!(text.len() <= MAX_TEXT_BYTES && control_refusal(text).is_none());
            text.len()
        };
        let control = |b: &Button| count(&b.action) + count(plain(&b.label));
        let total: usize = frame
            .iter()
            .map(|b| match b {
                Block::Heading((_, s)) | Block::Paragraph(s) => count(plain(s)),
                Block::CodeBlock(t) => count(t),
                Block::Button(b) => control(b),
                Block::ModalConfirm(c) => control(&c.opener) + count(plain(&c.prompt)),
                Block::Choice(c) => {
                    let ChoiceState::Select(s) = &c.state else {
                        panic!()
                    };
                    assert!(s.options.contains(&s.selected));
                    assert!(s.options.iter().all(|o| action_refusal(o).is_none()));
                    control(&c.control)
                        + count(&s.selected)
                        + s.options.iter().map(|o| count(o)).sum::<usize>()
                }
                _ => panic!(),
            })
            .sum();
        assert!(total <= MAX_DOCUMENT_BYTES, "{total}");
    }

    #[test]
    fn destination_limits() {
        let check = |rows| with_roots(&ok(listing(1)), rows).err();
        let many = check(vec![home(); MAX_OPTIONS + 1]);
        assert_eq!(many, Some("Too many destination folders."));
        assert_eq!(check(vec![home(), home()]), Some(ROOTS));
        let mut root = home();
        root["metadata"] = json!({"readonly":true});
        let v = with_roots(&ok(listing(1)), vec![root]).unwrap();
        assert_eq!(v.destination(), None);
    }

    #[test]
    fn bounded_pages_require_confirmation() {
        let mut v = open(ok(listing(MAX_OPTIONS + 1))).unwrap();
        let frame = render_frame(Ok(&v));
        assert_eq!((page_size(11), page_size(32)), (1, MAX_OPTIONS - 1));
        assert!(frame.len() <= MAX_BLOCKS);
        let first = &frame[1 + MAX_OPTIONS];
        let Block::Choice(c) = first else { panic!() };
        assert!(matches!(&c.state, ChoiceState::Select(s) if s.options.len() == MAX_OPTIONS));
        assert!(!frame.iter().any(|b| matches!(b, Block::ModalConfirm(_))));
        v.change("archive.next", "").unwrap();
        let stale = v.change("archive.entry", "1");
        assert_eq!(stale, Err("Choose an item on this page."));
        v.change("archive.entry", "17").unwrap();
        assert_eq!(v.selected(), Some("File 17: 🍋"));
        let f = render_frame(Ok(&v));
        let action = "archive.extract";
        assert!(matches!(f.last(), Some(Block::ModalConfirm(c)) if c.opener.action == action));
        let direct = |b: &Block| matches!(b, Block::Button(c) if c.action == action);
        assert!(!f.iter().any(direct));
        v.change("archive.prev", "").unwrap();
        assert_eq!(v.selected(), None);
    }

    #[test]
    fn listing_refusals() {
        let error = br#"{"status":"error","code":"library_error","message":"private"}"#;
        let denied = json!({"status":"error","data":listing(1)});
        assert_eq!(open(denied.to_string().into_bytes()).err(), Some(LIST));
        assert_eq!(open(error.to_vec()).err(), Some(LIST));
        let mut obj = object();
        for name in "a.rar a.7Z x.zip? x.zip# x.zips x.ZipFile".split_whitespace() {
            obj["name"] = json!(name);
            let stat = ok(json!({"object":obj}));
            assert_eq!(Viewer::open(URI, &stat, error, error).err(), Some(FORMAT));
        }
        let mut list = listing(1);
        list["object"]["revision"] = json!("rev:456");
        let stale = open(ok(list.clone())).err();
        assert_eq!(stale, Some("The archive changed. Open it again."));
        list["object"] = object();
        list["entries"][0]["safety"]["status"] = json!("blocked");
        let frame = render_frame(open(ok(list)).as_ref().map_err(|e| *e));
        assert_eq!(message(&frame[0]), "This archive contains an unsafe entry.");
        let reject = |key: &str, value: Value| {
            let mut list = listing(1);
            list["entries"][0][key] = value;
            open(ok(list)).err().unwrap()
        };
        for path in ["", "..", "a/./b", "/x", "a//b", "a\\b", "C:/file"] {
            assert_eq!(reject("path", json!(path)), UNSAFE);
        }
        assert_eq!(reject("kind", json!("symlink")), UNSAFE);
        let size = reject("size", json!(104857601));
        assert_eq!(size, "An entry exceeds 100 MiB.");
        let long = reject("display_path", json!("x".repeat(501)));
        assert_eq!(long, "An entry name exceeds 500 bytes.");
        let many = open(ok(listing(513))).err();
        assert_eq!(many, Some("The list exceeds 512 entries."));
        let big = open(vec![0; MAX_REPLY + 1]).err();
        assert_eq!(big, Some("The reply exceeds 1 MiB."));
    }

    #[test]
    fn preview_and_receipt() {
        let mut v = open(ok(listing(1))).unwrap();
        v.change("archive.entry", "1").unwrap();
        assert_eq!(v.preview(b"{}"), Err(PREVIEW));
        assert_eq!(v.extracted(b"{}"), Err(REPORT));
        let e = entry(v.selected().unwrap());
        let preview = |text: Value| {
            ok(json!({"object":object(),"entry":e,
            "preview":{"text":text,"truncated":false}}))
        };
        for (text, label) in [
            (json!(""), "Empty text file."),
            (Value::Null, "Binary file. Text preview is unavailable."),
            (json!("\0"), "This file contains unsupported characters."),
        ] {
            v.preview(&preview(text)).unwrap();
            assert_eq!(message(v.detail.as_ref().unwrap()), label);
        }
        v.preview(&preview(json!("🍋".repeat(250) + "x"))).unwrap();
        let bad = v.change("archive.policy", "rename");
        assert_eq!(bad, Err("Choose how to handle matching names."));
        let missing = v.change("archive.root", "trash");
        assert_eq!(missing, Err("Choose a destination folder."));
        v.change("archive.root", "1").unwrap();
        v.change("archive.policy", "2").unwrap();
        let frame = render_frame(Ok(&v));
        assert!(frame.iter().any(|b| matches!(b, Block::CodeBlock(t) if t.len()<=MAX_TEXT_BYTES && t.ends_with("Text shortened."))));
        assert_eq!(v.destination(), Some(("localhost://Users/me", "replace")));
        let r = ok(
            json!({"source_uri":URI,"destination_uri":"localhost://Users/me","receipt":{
            "status":"completed","progress":{"written_entries":1,"skipped_entries":0,"blocked_entries":0}}}),
        );
        v.extracted(&r).unwrap();
        assert_eq!(v.selected(), None);
        let summary = message(v.detail.as_ref().unwrap());
        assert_eq!(summary, "1 written, 0 skipped, 0 blocked.");
    }
}
