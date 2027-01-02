//! How names, numbers and sizes are written for a person.

use elastos_capsule_os::v3::words::{MAX_LABEL, MAX_NOTE};

/// Text that a screen takes: control characters other than a new line and a
/// tab are shown as a mark.
pub fn readable(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let shown = |ch: char| match ch.is_control() && ch != '\n' && ch != '\t' {
        true => '\u{fffd}',
        false => ch,
    };
    text.chars().map(shown).collect()
}

pub fn one_line(text: &str) -> String {
    readable(text).replace(['\n', '\t'], " ")
}

/// A name that fits a label of `most` bytes. The end of a long name says more
/// than its middle.
pub fn short(name: &str, most: usize) -> String {
    let name = one_line(name);
    if name.len() <= most {
        return name;
    }
    let half = (most - '…'.len_utf8()) / 2;
    let start = &name[..name.floor_char_boundary(half)];
    let end = &name[name.ceil_char_boundary(name.len() - half)..];
    format!("{start}…{end}")
}

/// The name of a row. A name may be long, or nothing but spaces.
pub fn named(name: &str) -> String {
    let name = short(name, MAX_NOTE);
    match name.trim().is_empty() {
        true => "(no name)".into(),
        false => name,
    }
}

/// What a status or a short text says, up to the length that Home takes.
pub fn note(text: &str) -> String {
    let text = readable(text);
    text[..text.floor_char_boundary(MAX_NOTE)].to_string()
}

/// A label with a name in it, whatever the length of the name.
pub fn label(before: &str, name: &str, after: &str) -> String {
    let most = MAX_LABEL.saturating_sub(before.len() + after.len()).max(8);
    let name = short(name, most);
    match name.trim().is_empty() {
        true => format!("{before}?{after}"),
        false => format!("{before}{name}{after}"),
    }
}

/// `12,345`
pub fn number(count: u64) -> String {
    let digits = count.to_string();
    let mut said = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            said.push(',');
        }
        said.push(digit);
    }
    said
}

pub fn count(count: u64, one: &str, many: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        _ => format!("{} {many}", number(count)),
    }
}

pub fn items(of: u64) -> String {
    count(of, "item", "items")
}

/// Decimal sizes, as Library writes them.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let value = bytes as f64;
    let in_unit = |unit: usize| value / 1000f64.powi(unit as i32);
    let mut unit = 0;
    while unit < UNITS.len() - 1
        && match unit {
            0 => value >= 1000.0,
            _ => (in_unit(unit) * 10.0).round() >= 10_000.0,
        }
    {
        unit += 1;
    }
    match unit {
        0 => format!("{bytes} B"),
        3 => format!("{:.2} GB", in_unit(3)),
        _ => format!("{:.1} {}", in_unit(unit), UNITS[unit]),
    }
}

/// How much of `text` fits into `most` bytes, up to the end of a line if it can.
pub fn one_block(text: &str, most: usize) -> usize {
    let most = text.floor_char_boundary(most);
    if most == text.len() {
        return most;
    }
    text[..most].rfind('\n').map_or(most, |end| end + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_numbers_read_as_in_library() {
        for (bytes, said) in [
            (0, "0 B"),
            (999, "999 B"),
            (1000, "1.0 KB"),
            (2048, "2.0 KB"),
            (999_949, "999.9 KB"),
            (999_950, "1.0 MB"),
            (2_000_000_000, "2.00 GB"),
        ] {
            assert_eq!(size(bytes), said);
        }
        assert_eq!(number(0), "0");
        assert_eq!(number(1_234_567), "1,234,567");
        assert_eq!(items(1), "1 item");
        assert_eq!(items(5_000), "5,000 items");
    }

    #[test]
    fn a_long_or_empty_name_still_makes_a_label() {
        let long = "é".repeat(4_000);
        let said = label("Open “", &long, "”");
        assert!(said.len() <= MAX_LABEL, "{}", said.len());
        assert!(said.starts_with("Open “é") && said.ends_with("é”"));
        assert_eq!(label("", " ", ""), "?");
        assert_eq!(one_line("a\r\nb\u{7}"), "a b\u{fffd}");
    }

    #[test]
    fn a_block_of_text_ends_with_a_line_when_it_can() {
        assert_eq!(one_block("ab\ncd", 4), 3);
        assert_eq!(one_block("abcd", 3), 3);
        assert_eq!(one_block("éé", 3), 2);
        assert_eq!(one_block("ab", 9), 2);
    }
}
