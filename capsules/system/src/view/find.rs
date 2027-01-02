//! The words of a section, for a search, and the marks on what was found.

use super::*;

/// The words of a section as a person reads them, without what only waits.
pub fn words_of(app: &System, section: Section) -> String {
    let mut page = Paper::new();
    app.section(&mut page, section);
    let mut words = String::new();
    let spans = |words: &mut String, spans: &[Span]| {
        for span in spans {
            words.push_str(&span.text);
        }
        words.push('\n');
    };
    for element in page.done() {
        let label = match &element.body {
            Body::Group(group) => &group.label,
            Body::Button(button) => &button.label,
            Body::Toggle(toggle) => &toggle.label,
            Body::Field(field) => &field.label,
            Body::Slider(slider) => &slider.label,
            Body::Badge(badge) => &badge.label,
            Body::FileButton(button) => &button.label,
            Body::Choice(choice) => {
                for option in &choice.options {
                    words += &format!("{} {}\n", option.label, option.detail);
                }
                &choice.label
            }
            Body::Text(text) => {
                spans(&mut words, &text.spans);
                continue;
            }
            Body::Rows(rows) => &rows.label,
            Body::Progress(progress) => &progress.label,
            // Every section says "One moment…" while Home is asked.
            Body::Status(_) if element.id.ends_with(".wait") || element.id.ends_with(".busy") => {
                continue
            }
            Body::Status(status) => &status.text,
            _ => continue,
        };
        words.push_str(label);
        words.push('\n');
    }
    words
}

/// What the person looks for stands out in the section in front.
pub(super) fn mark_found(screen: &mut [Element], find: &str) {
    if find.is_empty() {
        return;
    }
    let find = find.to_lowercase();
    for element in screen {
        let Body::Text(text) = &mut element.body else {
            continue;
        };
        let spans = std::mem::take(&mut text.spans);
        text.spans = spans
            .into_iter()
            .flat_map(|span| marked(span, &find))
            .collect();
    }
}

fn marked(span: Span, find: &str) -> Vec<Span> {
    let lower = span.text.to_lowercase();
    let same = lower.len() == span.text.len() && span.when.is_none();
    let at = lower.find(find).filter(|_| same);
    let Some((at, end)) = at.map(|at| (at, at + find.len())) else {
        return vec![span];
    };
    if !span.text.is_char_boundary(at) || !span.text.is_char_boundary(end) {
        return vec![span];
    }
    let piece = |text: &str, strong: bool| Span {
        text: text.into(),
        style: span.style.with(Style::STRONG, strong),
        ..span.clone()
    };
    let (before, word, after) = (&span.text[..at], &span.text[at..end], &span.text[end..]);
    [(before, false), (word, true), (after, false)]
        .into_iter()
        .filter(|(text, _)| !text.is_empty())
        .map(|(text, strong)| piece(text, strong))
        .collect()
}
