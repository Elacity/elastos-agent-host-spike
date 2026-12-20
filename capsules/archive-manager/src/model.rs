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
const POLICIES: [&str; 3] = ["fail", "skip", "rename"];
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
pub struct Viewer {
    object: Object,
    entries: Vec<Entry>,
    truncated: bool,
    start: usize,
    selected: Option<usize>,
    roots: Vec<(String, String)>,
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
            let size = e.size.unwrap_or_default();
            require(size <= 100 * 1024 * 1024, "An entry exceeds 100 MiB.")?;
        }
        let folders = read(roots, ROOTS)?;
        let rows = folders["roots"].as_array().ok_or(ROOTS)?;
        require(rows.len() <= MAX_OPTIONS, "Too many destination folders.")?;
        let mut roots = Vec::new();
        for r in rows {
            let id = r["id"].as_str().ok_or(ROOTS)?;
            let uri = r["uri"].as_str().ok_or(ROOTS)?;
            let folder = matches!(r["kind"].as_str(), Some("directory" | "principal-root"));
            let trash = id == "trash" || uri.contains("/.Trash");
            if !folder || trash || r["metadata"]["readonly"] == true {
                continue;
            }
            let unique = roots.iter().all(|(old, _)| old != id);
            require(action_refusal(id).is_none() && unique, ROOTS)?;
            require(uri.starts_with("localhost://"), ROOTS)?;
            roots.push((id.to_string(), uri.to_string()));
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
        let (_, uri) = self.roots.get(self.root)?;
        Some((uri, POLICIES[self.policy]))
    }
    pub fn change(&mut self, action: &str, value: &str) -> Result<()> {
        let step = page_size(MAX_BLOCKS);
        let entry = self.page().find(|i| (i + 1).to_string() == value);
        match action {
            "archive.root" => {
                let i = self.roots.iter().position(|(id, _)| id == value);
                self.root = i.ok_or("Choose a destination folder.")?;
                return Ok(());
            }
            "archive.policy" => {
                let i = POLICIES.iter().position(|p| *p == value);
                self.policy = i.ok_or("Choose how to handle matching names.")?;
                return Ok(());
            }
            "archive.next" if self.page().end < self.entries.len() => self.start += step,
            "archive.prev" if self.start > 0 => self.start -= step,
            "archive.entry" if value == "choose" || entry.is_some() => (),
            _ => return Err("Choose an item on this page."),
        }
        self.selected = entry.filter(|_| action == "archive.entry");
        self.detail = None;
        Ok(())
    }
    pub fn preview(&mut self, bytes: &[u8]) -> Result<()> {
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
    let label = control_refusal(text).unwrap_or(text);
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
    let Some((root, _)) = v.roots.get(v.root) else {
        frame.push(paragraph("No writable folder is available."));
        return frame;
    };
    let ids = v.roots.iter().map(|r| r.0.clone()).collect();
    frame.push(choice("archive.root", "Destination", ids, root.clone()));
    let policy = POLICIES[v.policy];
    let opts = POLICIES.map(String::from).to_vec();
    let current = policy.into();
    frame.push(choice("archive.policy", "If names match", opts, current));
    if let Some(i) = v.selected {
        let name = &v.entries[i].display_path;
        let prompt = format!("Extract {name} to {root}? If a name exists, {policy}.");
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
        json!({"name":"Notes.ZIP","uri":URI,"revision":"rev:123"})
    }
    fn entry(path: &str) -> Value {
        json!({"path":path,"display_path":path,"kind":"file","size":1,"safety":{"status":"safe"}})
    }
    fn listing(n: usize) -> Value {
        let entries: Vec<_> = (1..=n).map(|i| entry(&format!("File {i}: 🍋"))).collect();
        json!({"object":object(),"uri":URI,"family":"zip","entries":entries,"limits":{"truncated":false}})
    }
    fn open(list: Vec<u8>) -> Result<Viewer> {
        with_roots(&list, vec![home()])
    }
    fn home() -> Value {
        json!({"id":"home","kind":"principal-root","uri":"localhost://Users/me"})
    }
    fn with_roots(list: &[u8], roots: Vec<Value>) -> Result<Viewer> {
        let stat = ok(json!({"object":object()}));
        Viewer::open(URI, &stat, list, &ok(json!({"roots":roots})))
    }
    fn message(b: &Block) -> &str {
        let Block::Paragraph(s) = b else { panic!() };
        let Span::Plain(t) = &s[0] else { panic!() };
        t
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
        let bad = v.change("archive.policy", "replace");
        assert_eq!(bad, Err("Choose how to handle matching names."));
        let missing = v.change("archive.root", "trash");
        assert_eq!(missing, Err("Choose a destination folder."));
        v.change("archive.root", "home").unwrap();
        v.change("archive.policy", "rename").unwrap();
        let frame = render_frame(Ok(&v));
        assert!(frame.iter().any(|b| matches!(b, Block::CodeBlock(t) if t.len()<=MAX_TEXT_BYTES && t.ends_with("Text shortened."))));
        assert_eq!(v.destination(), Some(("localhost://Users/me", "rename")));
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
