//! The notes of a release as plain lines.

use super::*;

/// One line of the release notes without its marks, and whether it is a
/// heading.
pub fn note_line(note: &str) -> Option<(bool, String)> {
    let note = line(note, MAX_NOTE);
    let marks = note.chars().take_while(|ch| *ch == '#').count();
    let heading = (1..=6).contains(&marks) && note[marks..].starts_with(' ') || note == "#";
    let rest = match heading {
        true => &note[marks..],
        false => note
            .strip_prefix("- ")
            .or(note.strip_prefix("* "))
            .unwrap_or(&note),
    };
    let text = without_marks(rest.trim());
    let nothing = matches!(text.as_str(), "" | "-" | "*" | "#");
    (!nothing).then_some((heading, text))
}

/// Links keep their words, and the signs for bold, slanted and code go away.
fn without_marks(text: &str) -> String {
    let text = text.replace("**", "").replace("__", "").replace('`', "");
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(start) = rest.find('[') {
        let link = rest[start..].split_once("](").and_then(|(words, after)| {
            let words = &words[1..];
            let mut deep = 1;
            let end = after.char_indices().find(|(_, ch)| {
                match ch {
                    '(' => deep += 1,
                    ')' => deep -= 1,
                    _ => {}
                }
                deep == 0
            })?;
            (!words.contains(']')).then(|| (words.to_string(), &after[end.0 + 1..]))
        });
        match link {
            Some((words, after)) => {
                out.push_str(&rest[..start]);
                out.push_str(&words);
                rest = after;
            }
            None => {
                out.push_str(&rest[..=start]);
                rest = &rest[start + 1..];
            }
        }
    }
    out.push_str(rest);
    single_marks(&out)
}

/// `*word*` and `_word_` lose their signs; `a * b` and `snake_case` keep them.
fn single_marks(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let wordy = |at: Option<&char>| at.is_some_and(|ch| ch.is_alphanumeric());
    let mut drop = vec![false; chars.len()];
    for mark in ['*', '_'] {
        let mut open = None;
        for (at, ch) in chars.iter().enumerate() {
            if *ch != mark {
                continue;
            }
            let (before, after) = (at.checked_sub(1).map(|at| &chars[at]), chars.get(at + 1));
            let starts = !wordy(before) && after.is_some_and(|ch| !ch.is_whitespace());
            let ends = !wordy(after) && before.is_some_and(|ch| !ch.is_whitespace());
            match open {
                Some(start) if ends && at > start + 1 => {
                    (drop[start], drop[at]) = (true, true);
                    open = None;
                }
                None if starts => open = Some(at),
                _ => {}
            }
        }
    }
    let kept = chars.iter().zip(&drop).filter(|(_, drop)| !**drop);
    kept.map(|(ch, _)| *ch).collect()
}
