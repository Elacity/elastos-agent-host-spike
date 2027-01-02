//! What happens to a name before it is shown.

use elastos_capsule_os::v3::{MomentLook, Span, Style};

/// Marks that turn the direction of the words after them. A name shows them as
/// a sign, as in every question of Home, so it cannot turn the words around it.
const MARKS: [char; 12] = [
    '\u{061c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}',
    '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
];
/// A name in a label leaves room for the words around it.
const NAME_BYTES: usize = 140;

fn safe(ch: char) -> char {
    match ch {
        ch if ch.is_control() => ' ',
        ch if MARKS.contains(&ch) => '\u{fffd}',
        ch => ch,
    }
}

/// Words from outside, as they may stand on a screen: no control characters, no
/// marks, and not longer than a label holds.
pub fn clean(text: &str) -> String {
    let mut out = String::new();
    for ch in text.trim().chars().map(safe) {
        if out.len() + ch.len_utf8() > NAME_BYTES {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

/// A text that somebody else chose, for Home's page: it stays as it is in every
/// language, and the marks go. Such a text has no marks of its own any more.
pub fn theirs(text: &str) -> String {
    match clean(text).as_str() {
        "" => String::new(),
        text => format!("\u{2068}{text}\u{2069}"),
    }
}

/// Words of Home, whole: the last ones can be those that count, such as the end
/// of an ID to compare. Home itself keeps them under a thousand signs.
pub fn told(text: &str) -> String {
    text.chars().map(safe).take(1000).collect()
}

/// A text for a field that takes so many bytes.
pub fn fits(text: &str, bytes: usize) -> String {
    let mut out: String = text.chars().filter(|ch| !ch.is_control()).collect();
    while out.len() > bytes {
        out.pop();
    }
    out
}

pub fn strong(text: impl Into<String>) -> Span {
    Span {
        style: Style::STRONG,
        ..Span::plain(text)
    }
}

/// Words, and a day after them that Home writes in the person's own way.
pub fn day(before: &str, at_ms: u64) -> Span {
    Span {
        when: Some(elastos_capsule_os::v3::words::Moment {
            at_ms,
            look: MomentLook::Day,
        }),
        ..Span::plain(before)
    }
}
