//! Puts a screen together, element by element.

use elastos_capsule_os::v3::words::*;

/// A line of somebody else's choosing: no line breaks, and not too long.
pub fn line(text: &str, most: usize) -> String {
    let mut clean: String = text
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    if clean.len() > most {
        let mut end = most.saturating_sub('…'.len_utf8());
        while !clean.is_char_boundary(end) {
            end -= 1;
        }
        clean.truncate(end);
        clean.push('…');
    }
    clean.trim().to_string()
}

pub fn label(text: &str) -> String {
    line(text, MAX_LABEL)
}

pub fn plain(text: &str) -> Vec<Span> {
    vec![Span::plain(line(text, MAX_NOTE))]
}

pub fn quiet(text: &str) -> Vec<Span> {
    let mut span = Span::plain(line(text, MAX_NOTE));
    span.style = Style::QUIET;
    vec![span]
}

/// A short name for a key of Home, for the id of an element. The same key has
/// the same one, wherever it stands in its list by then.
pub fn tag(key: &str) -> String {
    let step = |hash: u64, byte: u8| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    format!("{:016x}", key.bytes().fold(0xcbf2_9ce4_8422_2325, step))
}

#[derive(Default)]
pub struct Paper {
    elements: Vec<Element>,
    /// The elements that are open, innermost last.
    inside: Vec<String>,
}

impl Paper {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn done(self) -> Vec<Element> {
        self.elements
    }

    pub fn put(&mut self, id: impl Into<String>, body: Body) {
        self.elements.push(Element {
            id: id.into(),
            parent: self.inside.last().cloned(),
            shown_on: ShownOn::EveryWidth,
            body,
        });
    }

    /// What `fill` puts stands inside this element.
    pub fn with(&mut self, id: impl Into<String>, body: Body, fill: impl FnOnce(&mut Self)) {
        let id = id.into();
        self.put(id.clone(), body);
        self.inside.push(id);
        fill(self);
        self.inside.pop();
    }

    pub fn group(
        &mut self,
        id: impl Into<String>,
        name: &str,
        arrangement: Arrangement,
        fill: impl FnOnce(&mut Self),
    ) {
        let body = Body::Group(Group {
            label: label(name),
            arrangement,
            accepts: Drops::default(),
            scrolls: false,
        });
        self.with(id, body, fill);
    }

    /// A part of a page. Home's page writes its name above it.
    pub fn section(&mut self, id: &str, name: &str, fill: impl FnOnce(&mut Self)) {
        self.group(id, name, Arrangement::Section, fill);
    }

    pub fn row(&mut self, id: impl Into<String>, fill: impl FnOnce(&mut Self)) {
        self.group(id, "", Arrangement::Row, fill);
    }

    fn words(&mut self, id: impl Into<String>, role: TextRole, spans: Vec<Span>) {
        self.put(id, Body::Text(Text { role, spans }));
    }

    pub fn heading(&mut self, id: impl Into<String>, level: u8, text: &str) {
        self.words(id, TextRole::Heading(level), plain(text));
    }

    pub fn text(&mut self, id: impl Into<String>, text: &str) {
        self.words(id, TextRole::Paragraph, plain(text));
    }

    pub fn caption(&mut self, id: impl Into<String>, text: &str) {
        self.words(id, TextRole::Caption, plain(text));
    }

    /// A name and its value, such as "Version" and "3.1.0".
    pub fn fact(&mut self, id: impl Into<String>, name: &str, value: &str) {
        let mut spans = quiet(&format!("{name}: "));
        spans[0].text.push(' ');
        spans.extend(plain(value));
        self.words(id, TextRole::Paragraph, spans);
    }

    pub fn status(&mut self, id: impl Into<String>, text: &str, tone: Tone) {
        let text = line(text, MAX_NOTE);
        self.put(id, Body::Status(Status { text, tone }));
    }

    pub fn badge(&mut self, id: impl Into<String>, text: &str, tone: Tone) {
        let label = label(text);
        self.put(id, Body::Badge(Badge { label, tone }));
    }

    pub fn button(&mut self, id: impl Into<String>, name: &str, look: Look, enabled: bool) {
        self.badged_button(id, name, look, enabled, None);
    }

    pub fn badged_button(
        &mut self,
        id: impl Into<String>,
        name: &str,
        look: Look,
        enabled: bool,
        badge: Option<Badge>,
    ) {
        let button = Button {
            label: label(name),
            icon: None,
            look,
            enabled,
            menu: None,
            copies: None,
            badge,
        };
        self.put(id, Body::Button(button));
    }

    pub fn copy_button(&mut self, id: impl Into<String>, name: &str, copies: &str) {
        let button = Button {
            label: label(name),
            icon: Some("copy".into()),
            look: Look::Plain,
            enabled: true,
            menu: None,
            copies: Some(copies.into()),
            badge: None,
        };
        self.put(id, Body::Button(button));
    }

    pub fn toggle(&mut self, id: impl Into<String>, name: &str, on: bool, enabled: bool) {
        let label = label(name);
        self.put(id, Body::Toggle(Toggle { label, on, enabled }));
    }

    pub fn choice(
        &mut self,
        id: impl Into<String>,
        name: &str,
        look: ChoiceLook,
        options: Vec<OptionRow>,
        chosen: Option<&str>,
        enabled: bool,
    ) {
        // A choice can only name what it offers.
        let chosen = chosen.filter(|key| options.iter().any(|option| option.key == *key));
        let choice = Choice {
            label: label(name),
            look,
            chosen: chosen.map(str::to_string).into_iter().collect(),
            options,
            many: false,
            enabled,
        };
        self.put(id, Body::Choice(choice));
    }

    pub fn dialog(
        &mut self,
        id: &str,
        title: &str,
        confirm: &str,
        danger: bool,
        fill: impl FnOnce(&mut Self),
    ) {
        let dialog = Dialog {
            title: label(title),
            confirm: label(confirm),
            cancel: "Cancel".into(),
            danger,
            enabled: true,
        };
        self.with(id, Body::Dialog(dialog), fill);
    }

    /// The list that was put last has nothing chosen, and a person can choose.
    pub fn unchoose(&mut self) {
        if let Some(Body::Rows(rows)) = self.elements.last_mut().map(|last| &mut last.body) {
            rows.chosen.clear();
        }
    }

    /// A list whose rows come when Home asks for them. `version` says which
    /// rows these are: other rows have another one.
    pub fn list(&mut self, id: &str, name: &str, list: List<'_>) {
        let rows = Rows {
            label: label(name),
            look: RowsLook::List,
            columns: Vec::new(),
            version: list.version,
            total: list.total,
            choose: if list.chosen.is_some() {
                Choose::One
            } else {
                Choose::None
            },
            chosen: list.chosen.map(str::to_string).into_iter().collect(),
            sort: None,
            opens: list.opens,
            drags: false,
            accepts: Drops::default(),
            menu: None,
            empty: line(list.empty, MAX_NOTE),
            show: None,
        };
        self.put(id, Body::Rows(rows));
    }
}

#[derive(Default)]
pub struct List<'a> {
    pub version: u64,
    pub total: u32,
    pub chosen: Option<&'a str>,
    pub opens: bool,
    /// Said when there are no rows.
    pub empty: &'a str,
}

pub fn option(key: &str, name: &str, detail: &str) -> OptionRow {
    OptionRow {
        key: key.into(),
        label: label(name),
        detail: line(detail, MAX_NOTE),
        icon: None,
    }
}

/// A row with a title, a second line and a note at the end.
pub fn row(key: &str, title: &str, second: &str, note: &str) -> Row {
    Row {
        key: line(key, MAX_KEY),
        cells: vec![plain(title), quiet(second), quiet(note)],
        enabled: true,
        ..Row::default()
    }
}

pub fn row_button(id: &str, name: &str) -> RowButton {
    let (id, label) = (id.to_string(), label(name));
    RowButton {
        id,
        label,
        icon: None,
    }
}

/// The same rows have the same version, and other rows another one.
pub fn version(rows: &[Row]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in format!("{rows:?}").bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    // A browser counts in doubles, which are exact up to here.
    hash & ((1 << 53) - 1)
}
