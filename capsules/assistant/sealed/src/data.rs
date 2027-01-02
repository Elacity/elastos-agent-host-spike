//! Small helpers for the saved record. It is JSON that today's page writes as
//! well, so a field this app does not know stays exactly as it was.

use serde_json::{Map, Value};

pub type Fields = Map<String, Value>;

/// Milliseconds since 1970. Home tells it with its answers; until then the app
/// does not know the time and writes none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Now(pub Option<u64>);

impl Now {
    pub fn stamp(self, fields: &mut Fields, key: &str) {
        if let Some(at) = self.0 {
            fields.insert(key.into(), at.into());
        }
    }
}

pub fn words<'a>(fields: &'a Fields, key: &str) -> &'a str {
    fields.get(key).and_then(Value::as_str).unwrap_or_default()
}

pub fn yes(fields: &Fields, key: &str) -> bool {
    fields.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// A number that JavaScript wrote, which may be a fraction.
pub fn number(value: Option<&Value>) -> u64 {
    let Some(value) = value else { return 0 };
    value
        .as_u64()
        .or_else(|| value.as_f64().filter(|at| *at >= 0.0).map(|at| at as u64))
        .unwrap_or(0)
}

pub fn parse(raw: &str) -> Result<Value, String> {
    serde_json::from_str(raw).map_err(|error| error.to_string())
}

pub fn text_of(value: &Value) -> String {
    // A `Value` has text keys only, so writing it cannot fail.
    serde_json::to_string(value).unwrap_or_default()
}

/// The same content, whatever the order of the keys. Two records are nearly
/// always the same letters, so the long way is rare.
pub fn same(a: &str, b: &str) -> bool {
    a == b || matches!((parse(a), parse(b)), (Ok(a), Ok(b)) if a == b)
}

/// The first `max` letters.
pub fn cut(text: &str, max: usize) -> &str {
    match text.char_indices().nth(max) {
        Some((at, _)) => &text[..at],
        None => text,
    }
}

/// The first `max` bytes, never half a letter.
pub fn cut_bytes(text: &str, max: usize) -> &str {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Whether the field has no room for one letter more. Home's page cuts what does
/// not fit, on a whole letter of up to four bytes, so the end of such a text may
/// be missing.
pub fn is_full(text: &str, room: usize) -> bool {
    text.len() + 4 > room
}

/// One line of at most `max` bytes for a label or a title. Control characters
/// become spaces, and an empty one becomes `instead`.
pub fn label(text: &str, max: usize, instead: &str) -> String {
    let line: Vec<&str> = text
        .split(|ch: char| ch.is_control() || ch.is_whitespace())
        .filter(|word| !word.is_empty())
        .collect();
    let line = line.join(" ");
    if line.is_empty() {
        return instead.to_string();
    }
    if line.len() <= max {
        return line;
    }
    format!("{}…", cut_bytes(&line, max - '…'.len_utf8()).trim_end())
}

/// Text as a screen takes it: a new line and a tab are the only control
/// characters.
pub fn plain(text: &str) -> String {
    let odd = |ch: char| ch.is_control() && ch != '\n' && ch != '\t';
    if !text.contains(odd) {
        return text.to_string();
    }
    text.replace("\r\n", "\n").replace(odd, "")
}

/// Whether `text` has these small letters, whatever the size of its own. Eight
/// MiB are looked through while a person types, so the common case makes no
/// copy of them.
pub fn has(text: &str, small: &str) -> bool {
    let Some((first, rest)) = small.as_bytes().split_first() else {
        return true;
    };
    if !small.is_ascii() {
        return text.to_lowercase().contains(small);
    }
    let text = text.as_bytes();
    (0..text.len().saturating_sub(rest.len())).any(|at| {
        text[at].eq_ignore_ascii_case(first)
            && text[at + 1..at + 1 + rest.len()].eq_ignore_ascii_case(rest)
    })
}

/// An address that Home opens for a person, by the rule Home itself has. Home
/// refuses a whole screen that names another one.
pub fn is_web_address(link: &str) -> bool {
    let rest = link
        .strip_prefix("https://")
        .or_else(|| link.strip_prefix("http://"));
    let host = rest
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .unwrap_or_default();
    let odd = |ch: char| ch.is_whitespace() || ch.is_control();
    link.len() <= 2_048 && !host.is_empty() && !host.contains('@') && !link.contains(odd)
}

/// A short name for a content, as today's page makes it (FNV-1a, 32 bits). It
/// tells two texts apart and protects nothing.
pub fn mark(text: impl IntoIterator<Item = u32>) -> String {
    let hash = text.into_iter().fold(2_166_136_261_u32, |hash, unit| {
        (hash ^ unit).wrapping_mul(16_777_619)
    });
    format!("{hash:08x}")
}

pub fn content_mark(text: &str) -> String {
    mark(text.encode_utf16().map(u32::from))
}

/// `encodeURIComponent`.
pub fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `24,000`: a number that a person reads.
pub fn count(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (place, digit) in digits.chars().enumerate() {
        if place > 0 && (digits.len() - place).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// `1.4 GB`, `320 KB`, `12 bytes`.
pub fn size(bytes: u64) -> String {
    let units = [(1_000_000_000, "GB"), (1_000_000, "MB"), (1_000, "KB")];
    match units.into_iter().find(|(unit, _)| bytes >= *unit) {
        Some((unit, name)) if unit >= 1_000_000_000 => {
            format!("{}.{} {name}", bytes / unit, bytes % unit * 10 / unit)
        }
        Some((unit, name)) => format!("{} {name}", bytes / unit),
        None if bytes == 1 => "1 byte".into(),
        None => format!("{bytes} bytes"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_cut_at_letters_and_never_empty() {
        assert_eq!(cut("grüße", 3), "grü");
        assert_eq!(cut_bytes("grüße", 3), "gr");
        assert_eq!(label(" a\n\tb\u{7} ", 200, "x"), "a b");
        assert_eq!(label("\n \t", 200, "New chat"), "New chat");
        let long = label(&"é".repeat(300), 200, "x");
        assert!(long.len() <= 200 && long.ends_with('…'), "{long}");
        assert_eq!(plain("a\r\nb\u{0}\tc\r"), "a\nb\tc");
    }

    #[test]
    fn sizes_and_names_are_those_of_todays_page() {
        assert_eq!(
            [count(7), count(24_000), count(1_234_567)],
            ["7", "24,000", "1,234,567"]
        );
        assert_eq!(size(1), "1 byte");
        assert_eq!(size(999), "999 bytes");
        assert_eq!(size(24_000), "24 KB");
        assert_eq!(size(4_650_000_000), "4.6 GB");
        // From agent-context.js `contentHash` in node.
        assert_eq!(content_mark(""), "811c9dc5");
        assert_eq!(content_mark("hello"), "4f9f2cab");
        assert_eq!(content_mark("grüße 🙂"), "c32331b7");
        assert_eq!(
            escaped(r#"["session","a b/é"]"#),
            "%5B%22session%22%2C%22a%20b%2F%C3%A9%22%5D"
        );
    }

    #[test]
    fn words_are_found_whatever_their_size() {
        assert!(has("Der Plan für MORGEN", "morgen"));
        assert!(has("GRÜSSE und Öl", "öl"));
        assert!(has("ab", "ab") && has("x", ""));
        assert!(!has("ab", "abc") && !has("", "a"));
    }

    #[test]
    fn the_same_record_in_another_order_is_the_same() {
        assert!(same(r#"{"a":1,"b":[2]}"#, r#"{ "b":[2], "a":1 }"#));
        assert!(!same(r#"{"a":1}"#, r#"{"a":2}"#));
        assert!(!same("{", "["));
    }
}
