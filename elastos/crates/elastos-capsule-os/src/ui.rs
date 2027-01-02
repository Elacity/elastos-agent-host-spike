//! A typed document. [`Document::push`] refuses a block past a shared bound.
//! Tuple order: Control(action, label, grant), Tab(label, content, action, grant),
//! Confirmation(opener, prompt), Table(headers, rows), Card(title, body),
//! StatusBadge(label, state).

use std::collections::HashSet;

use elastos_frame_rules::{
    action_refusal, control_refusal, picture_measures_ok, MAX_BLOCKS, MAX_BUTTONS, MAX_COLUMNS,
    MAX_DEPTH, MAX_DOCUMENT_BYTES, MAX_ITEMS, MAX_OPTIONS, MAX_PICTURE_BYTES, MAX_QUOTE_PARAGRAPHS,
    MAX_ROWS, MAX_SPANS, MAX_TEXT_BYTES,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Span {
    Plain(String),
    Strong(String),
    Emphasis(String),
    Code(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Spans(Vec<Span>),
    Blocks(Vec<Block>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    Toggle(bool),
    Select {
        options: Vec<String>,
        selected: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Control(pub String, pub Vec<Span>, pub Option<String>);

impl Control {
    pub fn new(action: &str, label: &str) -> Self {
        Self(action.into(), vec![Span::Plain(label.into())], None)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tab(
    pub Vec<Span>,
    pub Vec<Span>,
    pub Option<String>,
    pub Option<String>,
);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirmation(pub Control, pub Vec<Span>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table(pub Vec<String>, pub Vec<Vec<String>>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card(pub String, pub String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusBadge(pub String, pub String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Heading {
        level: u8,
        spans: Vec<Span>,
    },
    Paragraph {
        spans: Vec<Span>,
    },
    Code {
        text: String,
    },
    Quote {
        paragraphs: Vec<Vec<Span>>,
    },
    List {
        ordered: bool,
        items: Vec<Item>,
    },
    Rule,
    /// Home shows only the text of this block, or the word "Picture" when it
    /// has none. Use [`Block::Picture`] for a picture that a person should see.
    Image {
        grant: String,
        alt: String,
    },
    /// Home lets the person choose one file for the app.
    FilePicker(Control),
    /// A PNG, JPEG or WebP picture of at most 12 KiB, from a file the app has
    /// read. A normal photo is larger, and Home refuses it. One per screen.
    Picture {
        grant: String,
        alt: String,
    },
    Button(Control),
    Composer(Control),
    Choice {
        control: Control,
        state: Choice,
    },
    Tabs {
        tabs: Vec<Tab>,
    },
    ModalConfirm(Confirmation),
    Table(Table),
    Card(Card),
    StatusBadge(StatusBadge),
}

/// Whether Home shows these bytes as a [`Block::Picture`]: a PNG, JPEG or WebP
/// file of at most 12 KiB that measures at most 2048 by
/// 2048 pixels and does not move.
pub fn fits_as_picture(bytes: &[u8]) -> bool {
    bytes.len() <= MAX_PICTURE_BYTES && picture_measures_ok(bytes)
}

#[derive(Default)]
struct Counts {
    blocks: usize,
    spans: usize,
    items: usize,
    paragraphs: usize,
    text: usize,
    actions: HashSet<String>,
    picture: bool,
}

fn add(slot: &mut usize, n: usize, max: usize, unit: &str) -> Result<(), String> {
    match slot.checked_add(n) {
        Some(sum) if sum <= max => {
            *slot = sum;
            Ok(())
        }
        _ => Err(format!("a document has at most {max} {unit}")),
    }
}

fn text(value: &str, counts: &mut Counts) -> Result<(), String> {
    if let Some(why) = control_refusal(value) {
        return Err(why.to_string());
    }
    if value.len() > MAX_TEXT_BYTES {
        return Err(format!("a text has at most {MAX_TEXT_BYTES} bytes"));
    }
    add(&mut counts.text, value.len(), MAX_DOCUMENT_BYTES, "bytes")
}

fn words(span: &Span) -> &str {
    match span {
        Span::Plain(text) | Span::Strong(text) | Span::Emphasis(text) | Span::Code(text) => text,
    }
}

fn spans(list: &[Span], counts: &mut Counts) -> Result<(), String> {
    for span in list {
        add(&mut counts.spans, 1, MAX_SPANS, "spans")?;
        text(words(span), counts)?;
    }
    Ok(())
}

fn action(name: &str, grant: Option<&str>, counts: &mut Counts) -> Result<(), String> {
    if let Some(why) = action_refusal(name) {
        return Err(why.to_string());
    }
    if !counts.actions.insert(name.to_string()) {
        return Err("actions are unique within a frame".to_string());
    }
    if counts.actions.len() > MAX_BUTTONS {
        return Err(format!("a document has at most {MAX_BUTTONS} buttons"));
    }
    text(name, counts)?;
    match grant {
        Some("") => Err("a control names a grant".to_string()),
        Some(id) => text(id, counts),
        None => Ok(()),
    }
}

fn control(control: &Control, counts: &mut Counts) -> Result<(), String> {
    action(&control.0, control.2.as_deref(), counts)?;
    spans(&control.1, counts)
}

fn select(options: &[String], selected: &str, counts: &mut Counts) -> Result<(), String> {
    if options.is_empty() || options.len() > MAX_OPTIONS {
        return Err(format!("a select has 1 to {MAX_OPTIONS} options"));
    }
    let mut seen = HashSet::new();
    for option in options {
        if action_refusal(option).is_some() || !seen.insert(option.as_str()) {
            return Err("a select option is a unique action id".to_string());
        }
        text(option, counts)?;
    }
    if !seen.contains(selected) {
        return Err("a select names a declared option".to_string());
    }
    text(selected, counts)
}

fn table(table: &Table, counts: &mut Counts) -> Result<(), String> {
    let width = table.0.len();
    if width == 0 || width > MAX_COLUMNS {
        return Err(format!("a table has 1 to {MAX_COLUMNS} columns"));
    }
    if table.1.len() > MAX_ROWS {
        return Err(format!("a table has at most {MAX_ROWS} rows"));
    }
    if table.1.iter().any(|row| row.len() != width) {
        return Err("a table row has one cell per column".to_string());
    }
    for cell in table.0.iter().chain(table.1.iter().flatten()) {
        text(cell, counts)?;
    }
    Ok(())
}

fn admit(node: &Block, depth: usize, counts: &mut Counts) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err(format!("depth cap {MAX_DEPTH}"));
    }
    // Bus v2 `variant nested` omits these; keep depth-2 in that set.
    if depth > 1 {
        match node {
            Block::Tabs { .. }
            | Block::ModalConfirm(_)
            | Block::Table(_)
            | Block::Card(_)
            | Block::StatusBadge(_)
            | Block::FilePicker(_)
            | Block::Picture { .. } => {
                return Err("a nested block stays in the nested set".to_string());
            }
            _ => {}
        }
    }
    add(&mut counts.blocks, 1, MAX_BLOCKS, "blocks")?;
    match node {
        Block::Heading {
            level,
            spans: label,
        } => {
            if !(1..=6).contains(level) {
                return Err("a heading level is 1 to 6".to_string());
            }
            spans(label, counts)
        }
        Block::Paragraph { spans: label } => spans(label, counts),
        Block::Code { text: body } => text(body, counts),
        Block::Quote { paragraphs } => {
            for paragraph in paragraphs {
                add(
                    &mut counts.paragraphs,
                    1,
                    MAX_QUOTE_PARAGRAPHS,
                    "quote paragraphs",
                )?;
                spans(paragraph, counts)?;
            }
            Ok(())
        }
        Block::List { items, .. } => {
            for item in items {
                add(&mut counts.items, 1, MAX_ITEMS, "items")?;
                match item {
                    Item::Spans(label) => spans(label, counts)?,
                    Item::Blocks(blocks) => {
                        if depth == MAX_DEPTH {
                            return Err(format!("depth cap {MAX_DEPTH}"));
                        }
                        for child in blocks {
                            admit(child, depth + 1, counts)?;
                        }
                    }
                }
            }
            Ok(())
        }
        Block::Rule => Ok(()),
        Block::Picture { .. } if std::mem::replace(&mut counts.picture, true) => {
            Err("a document has at most one picture".to_string())
        }
        // As in Home: only the words a person reads count.
        Block::Picture { grant, .. } if grant.is_empty() => {
            Err("a picture names a file the app has read".to_string())
        }
        Block::Picture { alt, .. } => text(alt, counts),
        Block::Image { grant, alt } => {
            if grant.is_empty() {
                return Err("a control names a grant".to_string());
            }
            text(grant, counts)?;
            text(alt, counts)
        }
        Block::Button(body) | Block::Composer(body) | Block::FilePicker(body) => {
            control(body, counts)
        }
        Block::Choice {
            control: body,
            state,
        } => {
            control(body, counts)?;
            if let Choice::Select { options, selected } = state {
                select(options, selected, counts)?;
            }
            Ok(())
        }
        Block::Tabs { tabs } => {
            if tabs.is_empty() {
                return Err("tab count is outside the document item budget".to_string());
            }
            add(&mut counts.items, tabs.len(), MAX_ITEMS, "items")?;
            for tab in tabs {
                spans(&tab.0, counts)?;
                spans(&tab.1, counts)?;
                match (&tab.2, tab.3.as_deref()) {
                    (None, Some(_)) => return Err("a control names an action".to_string()),
                    (Some(name), grant) => action(name, grant, counts)?,
                    (None, None) => {}
                }
            }
            Ok(())
        }
        Block::ModalConfirm(Confirmation(opener, prompt)) => {
            control(opener, counts)?;
            spans(prompt, counts)
        }
        Block::Table(body) => table(body, counts),
        Block::Card(Card(title, body)) => {
            text(title, counts)?;
            text(body, counts)
        }
        Block::StatusBadge(StatusBadge(label, state)) => {
            if label.is_empty() || state.is_empty() {
                return Err("a status badge names a label and a state".to_string());
            }
            text(label, counts)?;
            text(state, counts)
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Document {
    blocks: Vec<Block>,
}

impl Document {
    pub fn new() -> Self {
        Self { blocks: Vec::new() }
    }

    /// Checks `node` against the shared bounds, then keeps it.
    /// A refusal leaves the document as it was.
    pub fn push(&mut self, node: Block) -> Result<(), String> {
        let mut counts = Counts::default();
        for kept in &self.blocks {
            admit(kept, 1, &mut counts)?;
        }
        admit(&node, 1, &mut counts)?;
        self.blocks.push(node);
        Ok(())
    }

    pub fn heading(&mut self, level: u8, text: &str) -> Result<(), String> {
        let spans = vec![Span::Plain(text.into())];
        self.push(Block::Heading { level, spans })
    }

    pub fn paragraph(&mut self, text: &str) -> Result<(), String> {
        let spans = vec![Span::Plain(text.into())];
        self.push(Block::Paragraph { spans })
    }

    /// A button. Pressing it sends [`Event::Pressed`](crate::Event) with `action`.
    pub fn button(&mut self, action: &str, label: &str) -> Result<(), String> {
        self.push(Block::Button(Control::new(action, label)))
    }

    /// A text field. Sending it gives [`Event::TextSubmitted`](crate::Event).
    pub fn text_field(&mut self, action: &str, label: &str) -> Result<(), String> {
        self.push(Block::Composer(Control::new(action, label)))
    }

    /// A button that lets the person choose one file for the app. The answer is
    /// [`Event::FilePicked`](crate::Event) or [`Event::Cancelled`](crate::Event).
    /// The app's `asks` name the folders it may be given files from.
    pub fn file_picker(&mut self, action: &str, label: &str) -> Result<(), String> {
        self.push(Block::FilePicker(Control::new(action, label)))
    }

    /// The picture in a file the app has read. Ask [`fits_as_picture`] first:
    /// Home refuses the whole screen otherwise.
    pub fn picture(&mut self, grant: &str, alt: &str) -> Result<(), String> {
        let (grant, alt) = (grant.into(), alt.into());
        self.push(Block::Picture { grant, alt })
    }

    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// Every right that this screen names.
    #[doc(hidden)]
    pub fn rights(&self) -> impl Iterator<Item = &str> {
        crate::seen::every(&self.blocks).flat_map(|block| match block {
            Block::Image { grant, .. } | Block::Picture { grant, .. } => vec![grant.as_str()],
            Block::Button(control)
            | Block::Composer(control)
            | Block::FilePicker(control)
            | Block::Choice { control, .. }
            | Block::ModalConfirm(Confirmation(control, _)) => {
                control.2.as_deref().into_iter().collect()
            }
            Block::Tabs { tabs } => tabs.iter().filter_map(|tab| tab.3.as_deref()).collect(),
            _ => Vec::new(),
        })
    }

    /// The grant of the picture on this screen.
    pub(crate) fn picture_grant(&self) -> Option<&str> {
        self.blocks.iter().find_map(|block| match block {
            Block::Picture { grant, .. } => Some(grant.as_str()),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn para(text: &str) -> Block {
        Block::Paragraph {
            spans: vec![Span::Plain(text.to_string())],
        }
    }

    fn press(action: &str) -> Block {
        Block::Button(Control(action.to_string(), vec![], None))
    }

    fn fail(node: Block) {
        let mut doc = Document::new();
        assert!(doc.push(node).is_err());
        assert!(doc.blocks().is_empty());
    }

    fn picks(count: usize) -> Block {
        let options = (0..count).map(|n| format!("o{n}")).collect();
        Block::Choice {
            control: Control("pick".into(), vec![], None),
            state: Choice::Select {
                options,
                selected: "o0".into(),
            },
        }
    }

    #[test]
    fn push_keeps_each_bound_and_refuses_one_past_it() {
        let mut doc = Document::new();
        doc.push(para("line\n\tok")).unwrap();
        doc.push(press("save")).unwrap();
        let row = vec!["v".into(); MAX_COLUMNS];
        doc.push(Block::Table(Table(row.clone(), vec![row; MAX_ROWS])))
            .unwrap();
        doc.push(picks(MAX_OPTIONS)).unwrap();
        doc.push(Block::Card(Card("Card".into(), "Body".into())))
            .unwrap();
        doc.push(Block::StatusBadge(StatusBadge(
            "Run".into(),
            "ready".into(),
        )))
        .unwrap();
        doc.push(Block::List {
            ordered: false,
            items: vec![Item::Blocks(vec![Block::List {
                ordered: true,
                items: vec![Item::Spans(vec![Span::Emphasis("item".into())])],
            }])],
        })
        .unwrap();
        assert_eq!(doc.blocks().len(), 7);

        fail(para(&"a".repeat(MAX_TEXT_BYTES + 1)));
        fail(para("\u{1}"));
        fail(Block::Paragraph {
            spans: vec![Span::Plain("a".into()); MAX_SPANS + 1],
        });
        fail(Block::List {
            ordered: false,
            items: vec![Item::Spans(vec![]); MAX_ITEMS + 1],
        });
        fail(Block::List {
            ordered: false,
            items: vec![Item::Blocks(vec![Block::List {
                ordered: false,
                items: vec![Item::Blocks(vec![])],
            }])],
        });
        fail(Block::Quote {
            paragraphs: vec![vec![Span::Plain("a".into())]; MAX_QUOTE_PARAGRAPHS + 1],
        });
        fail(Block::Table(Table(
            vec!["c".into(); MAX_COLUMNS + 1],
            vec![],
        )));
        let headers = vec!["c".into(); MAX_COLUMNS];
        fail(Block::Table(Table(
            headers.clone(),
            vec![headers; MAX_ROWS + 1],
        )));
        fail(Block::Table(Table(
            vec!["c".into(), "d".into()],
            vec![vec!["only".into()]],
        )));
        fail(picks(MAX_OPTIONS + 1));
        fail(Block::Choice {
            control: Control("pick".into(), vec![], None),
            state: Choice::Select {
                options: vec!["one".into(), "one".into()],
                selected: "one".into(),
            },
        });
        fail(Block::Heading {
            level: 0,
            spans: vec![],
        });
        fail(press(""));
        fail(Block::Button(Control(
            "save".into(),
            vec![],
            Some(String::new()),
        )));
        fail(Block::StatusBadge(StatusBadge(
            String::new(),
            "ready".into(),
        )));
        fail(Block::Tabs { tabs: vec![] });

        let wide = "a".repeat(MAX_TEXT_BYTES);
        let mut doc = Document::new();
        for _ in 0..(MAX_DOCUMENT_BYTES / MAX_TEXT_BYTES) {
            doc.push(Block::Code { text: wide.clone() }).unwrap();
        }
        assert!(doc.push(Block::Code { text: wide }).is_err());
        let mut doc = Document::new();
        for _ in 0..MAX_BLOCKS {
            doc.push(Block::Rule).unwrap();
        }
        assert!(doc.push(Block::Rule).is_err());
        assert_eq!(doc.blocks().len(), MAX_BLOCKS);
        let mut doc = Document::new();
        doc.push(press("open")).unwrap();
        assert!(doc.push(press("open")).is_err());
        for name in ["b", "c", "d", "e", "f", "g", "h"] {
            doc.push(press(name)).unwrap();
        }
        assert!(doc.push(press("i")).is_err());
    }

    #[test]
    fn select_refuses_undeclared_selected() {
        fail(Block::Choice {
            control: Control("pick".into(), vec![], None),
            state: Choice::Select {
                options: vec!["one".into(), "two".into()],
                selected: "missing".into(),
            },
        });
    }

    #[test]
    fn table_refuses_zero_columns_and_checks_cell_text() {
        fail(Block::Table(Table(vec![], vec![])));
        fail(Block::Table(Table(
            vec!["c".into()],
            vec![vec!["\u{1}".into()]],
        )));
    }

    #[test]
    fn a_screen_has_one_picture_from_a_small_picture_file() {
        let small = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x18\0\0\0\x1e\x08\x02\0\0\0crc.\0\0\0\0IENDcrc.";
        // Bytes after the picture's end change its length and nothing else.
        let png = |size| [&small[..], &vec![0; size - small.len()]].concat();
        assert!(fits_as_picture(&png(MAX_PICTURE_BYTES)));
        assert!(!fits_as_picture(&png(MAX_PICTURE_BYTES + 1)));
        assert!(!fits_as_picture(b"<svg/>"));
        let mut doc = Document::new();
        doc.file_picker("choose", "Choose a file").unwrap();
        assert!(doc.picture("", "nothing").is_err());
        doc.picture("shared-file:1", "one").unwrap();
        assert!(doc.picture("shared-file:2", "two").is_err());
        // Home counts the same words, so what fits here fits there.
        let mut full = Document::new();
        full.picture("shared-file:1", "Photo").unwrap();
        let words = MAX_DOCUMENT_BYTES - "Photo".len();
        for start in (0..words).step_by(1000) {
            full.paragraph(&"w".repeat(1000.min(words - start)))
                .unwrap();
        }
        assert!(full.paragraph("w").is_err());
        for block in &doc.blocks {
            let items = vec![Item::Blocks(vec![block.clone()])];
            fail(Block::List {
                ordered: false,
                items,
            });
        }
    }

    #[test]
    fn image_refuses_empty_grant() {
        fail(Block::Image {
            grant: String::new(),
            alt: "photo".into(),
        });
    }

    #[test]
    fn tabs_refuse_item_cap_and_grant_without_action() {
        fail(Block::Tabs {
            tabs: vec![Tab(vec![], vec![], None, Some("g1".into()))],
        });
        let tabs = (0..MAX_ITEMS + 1)
            .map(|n| Tab(vec![Span::Plain(format!("t{n}"))], vec![], None, None))
            .collect();
        fail(Block::Tabs { tabs });
    }

    #[test]
    fn modal_confirm_checks_opener_action() {
        fail(Block::ModalConfirm(Confirmation(
            Control(String::new(), vec![], None),
            vec![Span::Plain("sure?".into())],
        )));
    }

    #[test]
    fn nested_blocks_stay_in_nested_set() {
        for child in [
            Block::Tabs {
                tabs: vec![Tab(vec![], vec![], None, None)],
            },
            Block::ModalConfirm(Confirmation(Control("ask".into(), vec![], None), vec![])),
            Block::Table(Table(vec!["c".into()], vec![])),
            Block::Card(Card("t".into(), "b".into())),
            Block::StatusBadge(StatusBadge("Run".into(), "ready".into())),
        ] {
            fail(Block::List {
                ordered: false,
                items: vec![Item::Blocks(vec![child])],
            });
        }
    }

    #[test]
    fn add_refusal_names_the_unit() {
        let mut doc = Document::new();
        for _ in 0..MAX_BLOCKS {
            doc.push(Block::Rule).unwrap();
        }
        let err = doc.push(Block::Rule).unwrap_err();
        assert!(err.contains("blocks"), "{err}");
        assert!(err.contains(&MAX_BLOCKS.to_string()), "{err}");
    }
}
