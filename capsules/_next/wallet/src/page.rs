//! A screen as a flat list of elements, written from the outside in.

use elastos_frame_rules::v3::{
    Arrangement, Badge, Body, Button, Choice, ChoiceLook, Choose, Dialog, Drops, Element, Field,
    FieldKind, Form, Group, Image, Look, Menu, MenuItem, Moment, MomentLook, OptionRow,
    Page as TabPage, Picture, Rows, RowsLook, ShownOn, Size, Span, Status, Style, Tabs, Tells,
    Text, TextRole, Toggle, Tone, MAX_LABEL, MAX_NOTE,
};

use crate::text;

#[derive(Default)]
pub struct Page {
    elements: Vec<Element>,
    parents: Vec<String>,
}

/// Home refuses a whole screen for one control character, so none goes out.
pub fn plain(text: impl Into<String>) -> Span {
    let mut text = text.into();
    text.retain(|it| !it.is_control() || it == '\n');
    Span {
        text,
        ..Span::default()
    }
}

/// The name of something for a person who hears the screen: one line, and
/// never empty.
fn label(text: impl Into<String>) -> String {
    let text = text::cut(&text::clean(&text.into()), MAX_LABEL);
    if text.trim().is_empty() {
        "—".into()
    } else {
        text
    }
}

pub fn strong(text: impl Into<String>) -> Span {
    Span {
        style: Style::STRONG,
        ..plain(text)
    }
}

/// An address, a hash or data. It stands in a paragraph, which wraps: nothing
/// of it lies outside of a narrow window.
pub fn exact(text: impl Into<String>) -> Span {
    Span {
        style: Style::CODE,
        ..plain(text)
    }
}

pub fn quiet(text: impl Into<String>) -> Span {
    Span {
        style: Style::QUIET,
        ..plain(text)
    }
}

/// A point in time, which Home writes in the person's own words.
pub fn time(text: &str, seconds: u64, look: MomentLook) -> Span {
    Span {
        when: Some(Moment {
            at_ms: seconds.saturating_mul(1_000),
            look,
        }),
        ..quiet(text)
    }
}

pub fn badge(label: impl Into<String>, tone: Tone) -> Badge {
    Badge {
        label: self::label(label),
        tone,
    }
}

/// What a button is besides its label.
pub struct Press<'a> {
    pub icon: Option<&'a str>,
    pub look: Look,
    pub enabled: bool,
    pub copies: Option<String>,
}

pub const PLAIN: Press<'static> = Press {
    icon: None,
    look: Look::Plain,
    enabled: true,
    copies: None,
};
pub const PRIMARY: Press<'static> = Press {
    look: Look::Primary,
    ..PLAIN
};
pub const QUIET: Press<'static> = Press {
    look: Look::Quiet,
    ..PLAIN
};
pub const DANGER: Press<'static> = Press {
    look: Look::Danger,
    ..PLAIN
};

impl<'a> Press<'a> {
    pub fn icon(self, icon: &'a str) -> Self {
        Self {
            icon: Some(icon),
            ..self
        }
    }

    pub fn when(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }

    pub fn copies(self, text: &str) -> Self {
        Self {
            copies: Some(text.into()),
            ..self
        }
    }
}

/// One line that a person writes.
pub struct Line<'a> {
    pub label: &'a str,
    pub value: &'a str,
    pub hint: &'a str,
    pub problem: &'a str,
    pub kind: FieldKind,
    pub most: u32,
    pub enabled: bool,
}

pub const LINE: Line<'static> = Line {
    label: "",
    value: "",
    hint: "",
    problem: "",
    kind: FieldKind::Line,
    most: 200,
    enabled: true,
};

/// The parts of a list that differ between lists.
pub struct List<'a> {
    pub label: &'a str,
    pub version: u64,
    pub total: u32,
    pub empty: &'a str,
    pub opens: bool,
    pub menu: Option<&'a str>,
    pub chosen: Option<String>,
    pub show: Option<u32>,
}

impl Page {
    pub fn elements(self) -> Vec<Element> {
        self.elements
    }

    pub fn put(&mut self, id: impl Into<String>, body: Body) {
        let parent = self.parents.last().cloned();
        self.elements.push(Element {
            id: id.into(),
            parent,
            shown_on: ShownOn::EveryWidth,
            body,
        });
    }

    pub fn within(&mut self, id: &str, body: Body, inside: impl FnOnce(&mut Self)) {
        self.put(id, body);
        self.parents.push(id.into());
        inside(self);
        self.parents.pop();
    }

    /// Menus and dialogs belong to the window, wherever they are written.
    fn of_the_window(&mut self, id: &str, body: Body, inside: impl FnOnce(&mut Self)) {
        let parents = std::mem::take(&mut self.parents);
        self.within(id, body, inside);
        self.parents = parents;
    }

    pub fn group(&mut self, id: &str, how: Arrangement, inside: impl FnOnce(&mut Self)) {
        self.named_group(id, "", how, inside);
    }

    pub fn named_group(
        &mut self,
        id: &str,
        label: &str,
        arrangement: Arrangement,
        inside: impl FnOnce(&mut Self),
    ) {
        let group = Group {
            label: if label.is_empty() {
                String::new()
            } else {
                self::label(label)
            },
            arrangement,
            accepts: Drops::default(),
            scrolls: false,
        };
        self.within(id, Body::Group(group), inside);
    }

    pub fn text(&mut self, id: impl Into<String>, role: TextRole, spans: Vec<Span>) {
        self.put(id, Body::Text(Text { role, spans }));
    }

    pub fn heading(&mut self, id: impl Into<String>, level: u8, text: impl Into<String>) {
        self.text(id, TextRole::Heading(level), vec![plain(text)]);
    }

    pub fn words(&mut self, id: impl Into<String>, text: impl Into<String>) {
        self.text(id, TextRole::Paragraph, vec![plain(text)]);
    }

    pub fn note(&mut self, id: impl Into<String>, text: impl Into<String>) {
        self.text(id, TextRole::Caption, vec![quiet(text)]);
    }

    /// Something that a screen reader says when it changes.
    pub fn status(&mut self, id: &str, text: impl Into<String>, tone: Tone) {
        let text = text::cut(&plain(text).text, MAX_NOTE);
        self.put(id, Body::Status(Status { text, tone }));
    }

    pub fn button(&mut self, id: &str, label: impl Into<String>, press: Press) {
        self.button_with(id, label, press, None);
    }

    pub fn button_with(
        &mut self,
        id: &str,
        label: impl Into<String>,
        press: Press,
        badge: Option<Badge>,
    ) {
        self.put(
            id,
            Body::Button(Button {
                label: self::label(label),
                icon: press.icon.map(Into::into),
                look: press.look,
                enabled: press.enabled,
                menu: None,
                copies: press.copies,
                badge,
            }),
        );
    }

    pub fn toggle(&mut self, id: &str, label: &str, on: bool) {
        self.put(
            id,
            Body::Toggle(Toggle {
                label: label.into(),
                on,
                enabled: true,
            }),
        );
    }

    pub fn segments(&mut self, id: &str, label: &str, options: &[(&str, &str)], chosen: &str) {
        let options = options
            .iter()
            .map(|(key, label)| OptionRow {
                key: (*key).into(),
                label: (*label).into(),
                detail: String::new(),
                icon: None,
            })
            .collect();
        self.put(
            id,
            Body::Choice(Choice {
                label: label.into(),
                look: ChoiceLook::Segments,
                options,
                chosen: vec![chosen.into()],
                many: false,
                enabled: true,
            }),
        );
    }

    /// Wallet hears of it while the person writes, so nothing is lost when the
    /// window is loaded again or something else comes in front.
    pub fn field(&mut self, id: &str, line: Line) {
        self.put(
            id,
            Body::Field(Field {
                label: line.label.into(),
                kind: line.kind,
                value: text::cut(&text::clean(line.value), line.most as usize),
                hint: line.hint.into(),
                max_bytes: line.most,
                enabled: line.enabled,
                required: false,
                problem: line.problem.into(),
                tells: Tells::WhileTyping,
            }),
        );
    }

    /// Fields that Enter sends as well as the button under them.
    pub fn form(
        &mut self,
        id: &str,
        label: &str,
        (send, enabled): (&str, bool),
        inside: impl FnOnce(&mut Self),
    ) {
        let form = Form {
            label: label.into(),
            send_label: send.into(),
            enabled,
        };
        self.within(id, Body::Form(form), inside);
    }

    pub fn image(&mut self, id: &str, name: &str, alt: &str, size: Size) {
        let source = Picture::Own(name.into());
        self.put(
            id,
            Body::Image(Image {
                source,
                alt: alt.into(),
                size,
            }),
        );
    }

    pub fn tabs(&mut self, id: &str, label: &str, chosen: &str, inside: impl FnOnce(&mut Self)) {
        let tabs = Tabs {
            label: label.into(),
            chosen: chosen.into(),
        };
        self.within(id, Body::Tabs(tabs), inside);
    }

    pub fn tab(
        &mut self,
        id: &str,
        label: &str,
        badge: Option<Badge>,
        inside: impl FnOnce(&mut Self),
    ) {
        // Without icons all four names fit beside each other on a phone.
        let page = TabPage {
            label: label.into(),
            icon: None,
            badge,
        };
        self.within(id, Body::Page(page), inside);
    }

    /// `confirm` empty: the dialog has only the way out.
    pub fn dialog(
        &mut self,
        id: &str,
        title: impl Into<String>,
        (confirm, enabled): (&str, bool),
        cancel: &str,
        danger: bool,
        inside: impl FnOnce(&mut Self),
    ) {
        let dialog = Dialog {
            title: label(title),
            confirm: confirm.into(),
            cancel: cancel.into(),
            danger,
            enabled,
        };
        self.of_the_window(id, Body::Dialog(dialog), inside);
    }

    pub fn menu(&mut self, id: &str, label: &str, items: &[(&str, &str, &str, bool)]) {
        let items = items
            .iter()
            .map(|(id, label, icon, danger)| MenuItem {
                id: (*id).into(),
                label: (*label).into(),
                icon: Some((*icon).into()),
                enabled: true,
                checked: None,
                danger: *danger,
                copies: None,
                menu: None,
            })
            .collect();
        let menu = Menu {
            label: label.into(),
            items,
        };
        self.of_the_window(id, Body::Menu(menu), |_| {});
    }

    pub fn list(&mut self, id: &str, list: List) {
        let choose = if list.chosen.is_some() {
            Choose::One
        } else {
            Choose::None
        };
        self.put(
            id,
            Body::Rows(Rows {
                label: list.label.into(),
                look: RowsLook::List,
                columns: Vec::new(),
                version: list.version,
                total: list.total,
                choose,
                chosen: list
                    .chosen
                    .into_iter()
                    .filter(|key| !key.is_empty())
                    .collect(),
                sort: None,
                opens: list.opens,
                drags: false,
                accepts: Drops::default(),
                menu: list.menu.map(Into::into),
                empty: list.empty.into(),
                show: list.show,
            }),
        );
    }
}
