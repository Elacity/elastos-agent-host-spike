//! A screen on its way: elements in their order, each inside another one.

use crate::data;
use crate::home::*;
use crate::markdown::Piece;

#[derive(Default)]
pub struct Sheet {
    pub elements: Vec<Element>,
    /// About how many bytes of Home's limit the texts take.
    pub weight: usize,
    inside: Vec<String>,
}

/// A name of at most 200 bytes that is never empty.
pub fn name(text: &str) -> String {
    data::label(text, MAX_LABEL, "…")
}

pub fn note(text: &str) -> String {
    data::cut_bytes(&data::plain(text), MAX_NOTE).to_string()
}

pub fn spans(line: &[Piece]) -> Vec<Span> {
    let span = |piece: &Piece| {
        let look = piece.look;
        let style = Style::default()
            .with(Style::STRONG, look.strong)
            .with(Style::EMPHASIS, look.emphasis)
            .with(Style::CODE, look.code || look.formula)
            .with(Style::STRIKE, look.strike)
            .with(Style::QUIET, look.quiet);
        let link = piece.link.clone().filter(|link| check_link(link).is_ok());
        Span {
            text: data::plain(&piece.text),
            style,
            link,
            when: None,
        }
    };
    line.iter().map(span).collect()
}

pub fn quiet(text: impl Into<String>) -> Span {
    Span {
        text: text.into(),
        style: Style::QUIET,
        ..Span::default()
    }
}

pub fn when(at_ms: u64, look: MomentLook) -> Span {
    Span {
        when: (at_ms > 0).then_some(Moment { at_ms, look }),
        ..Span::default()
    }
}

pub fn button(label: &str) -> Button {
    Button {
        label: name(label),
        icon: None,
        look: Look::Plain,
        enabled: true,
        menu: None,
        copies: None,
        badge: None,
    }
}

pub fn item(id: &str, label: &str, icon: &str) -> MenuItem {
    MenuItem {
        id: id.into(),
        label: name(label),
        icon: Some(icon.into()),
        enabled: true,
        checked: None,
        danger: false,
        copies: None,
        menu: None,
    }
}

pub fn field(label: &str, kind: FieldKind, value: &str, max_bytes: usize) -> Field {
    Field {
        label: name(label),
        kind,
        value: value.into(),
        hint: String::new(),
        max_bytes: max_bytes as u32,
        enabled: true,
        required: false,
        problem: String::new(),
        tells: Tells::WhileTyping,
    }
}

impl Sheet {
    pub fn put(&mut self, id: impl Into<String>, body: Body) {
        let parent = self.inside.last().cloned();
        let id = id.into();
        self.weight += 128;
        if let Body::Text(text) = &body {
            self.weight += text
                .spans
                .iter()
                .map(|span| span.text.len() + 64)
                .sum::<usize>();
        }
        self.elements.push(Element {
            id,
            parent,
            shown_on: ShownOn::EveryWidth,
            body,
        });
    }

    pub fn within(&mut self, id: &str, body: Body, fill: impl FnOnce(&mut Self)) {
        self.put(id, body);
        self.inside.push(id.into());
        fill(self);
        self.inside.pop();
    }

    /// Something of the window itself, wherever the sheet is now.
    pub fn apart(&mut self, fill: impl FnOnce(&mut Self)) {
        let inside = std::mem::take(&mut self.inside);
        fill(self);
        self.inside = inside;
    }

    pub fn group(&mut self, id: &str, arrangement: Arrangement, fill: impl FnOnce(&mut Self)) {
        self.named(id, arrangement, "", fill);
    }

    pub fn named(
        &mut self,
        id: &str,
        arrangement: Arrangement,
        label: &str,
        fill: impl FnOnce(&mut Self),
    ) {
        let label = if label.is_empty() {
            String::new()
        } else {
            name(label)
        };
        let group = Group {
            label,
            arrangement,
            accepts: Drops::default(),
            scrolls: false,
        };
        self.within(id, Body::Group(group), fill);
    }

    pub fn menu(&mut self, id: &str, label: &str, items: Vec<MenuItem>) {
        let menu = Menu {
            label: name(label),
            items,
        };
        self.apart(|sheet| sheet.put(id, Body::Menu(menu)));
    }

    pub fn heading(&mut self, id: &str, level: u8, text: &str) {
        let spans = vec![Span::plain(name(text))];
        self.put(
            id,
            Body::Text(Text {
                role: TextRole::Heading(level),
                spans,
            }),
        );
    }

    pub fn text(&mut self, id: &str, role: TextRole, text: &str) {
        if !text.trim().is_empty() {
            let spans = vec![Span::plain(data::plain(text))];
            self.put(id, Body::Text(Text { role, spans }));
        }
    }

    pub fn button(&mut self, id: &str, label: &str, icon: &str) {
        let icon = (!icon.is_empty()).then(|| icon.to_string());
        self.put(
            id,
            Body::Button(Button {
                icon,
                ..button(label)
            }),
        );
    }

    pub fn button_with(&mut self, id: &str, label: &str, icon: &str, look: Look, enabled: bool) {
        let icon = (!icon.is_empty()).then(|| icon.to_string());
        self.put(
            id,
            Body::Button(Button {
                icon,
                look,
                enabled,
                ..button(label)
            }),
        );
    }

    pub fn status(&mut self, id: &str, text: &str, tone: Tone) {
        let text = note(text);
        self.put(id, Body::Status(Status { text, tone }));
    }
}
