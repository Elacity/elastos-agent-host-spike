//! Text that a person will read, and names that a person gives.

/// Characters that show nothing, or turn the text around them.
fn hides_something(ch: char) -> bool {
    ch.is_control()
        || matches!(ch, '\u{00ad}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}')
        || matches!(ch, '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
}

/// One line of text with at most `max` characters.
pub fn check_words(what: &str, text: &str, max: usize) -> Result<(), String> {
    if text.trim() != text || text.is_empty() {
        return Err(format!("{what} needs a text without spaces around it"));
    }
    if text.chars().count() > max {
        return Err(format!("{what} has at most {max} characters"));
    }
    if text.chars().any(hides_something) {
        return Err(format!("{what} holds a character that cannot be seen"));
    }
    Ok(())
}

/// Text of a program for a person: what cannot be seen is left out, and it ends
/// at `max` characters.
pub fn clean_words(text: &str, max: usize) -> String {
    let shown = text.chars().filter(|ch| !hides_something(*ch));
    shown.take(max).collect::<String>().trim().to_string()
}

/// The name of one thing in a place: one or more names with `/` between them.
/// A name that starts with `_` is Home's own.
pub fn check_item(item: &str) -> Result<(), String> {
    if item.len() > 300 || item.split('/').count() > 6 {
        return Err("this name is too long".into());
    }
    for name in item.split('/') {
        check_words("a name", name, 100)?;
        if name.starts_with(['.', '_']) {
            return Err("a name does not start with a dot or a low line".into());
        }
        if name.contains(['\\', '?', '#', '%', ':']) {
            return Err("a name holds none of \\ ? # % :".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_stays_in_its_place_and_shows_what_it_is() {
        for good in ["Poems.txt", "Poems/Autumn day.txt", "Büchner – Lenz.txt"] {
            assert_eq!(check_item(good), Ok(()), "{good}");
        }
        for bad in [
            "",
            "..",
            "a/../b",
            "/a",
            "a/",
            "a//b",
            " a",
            "_about.txt",
            "Poems/_all.txt",
            ".hidden",
            "a\\b",
            "a?b",
            "elastos://a",
            "photo\u{202e}gpj.exe",
            "a\u{200b}b",
            "a\nb",
        ] {
            assert!(check_item(bad).is_err(), "{bad:?}");
        }
        assert!(check_item(&"a".repeat(101)).is_err());
        assert!(check_item(&["a"; 7].join("/")).is_err());
    }

    #[test]
    fn a_programs_words_cannot_draw_on_the_screen() {
        let words = "Only\n\u{1b}[31mpoems\u{202e} here ";
        assert_eq!(clean_words(words, 200), "Only[31mpoems here");
        assert_eq!(clean_words("abcdef", 3), "abc");
    }
}
