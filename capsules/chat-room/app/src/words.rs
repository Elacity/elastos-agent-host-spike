//! Chat speaks the language of its person.
//!
//! Its sentences stand in the code in English, and word for word in
//! `words/en/chat-app.json` with the same in German beside it. Before a screen
//! goes out, each text on it is said again. What somebody wrote, a name or an
//! address goes through [`theirs`] and stays as it is, also when it is spelled
//! like a sentence of Chat.

use std::collections::BTreeMap;

use elastos_frame_rules::v3::{
    Badge, Body, Element, Row, Span, MAX_LABEL, MAX_NOTE, MAX_ROW_BUTTONS,
};
use serde_json::{Map, Value};

// Private signs of this program. None of them reaches a screen.
const OPEN: char = '\u{E000}';
const CLOSE: char = '\u{E001}';
const OURS: char = '\u{E002}';

const GERMAN: [&str; 2] = [
    include_str!("../../../../words/en/chat-app.json"),
    include_str!("../../../../words/de/chat-app.json"),
];

/// Words that are no sentence of Chat.
pub fn theirs(words: &str) -> String {
    let words: String = words.chars().filter(|ch| !is_mark(*ch)).collect();
    match words.is_empty() {
        true => words,
        false => format!("{OPEN}{words}{CLOSE}"),
    }
}

/// Words of Chat in a place that mostly has the words of somebody.
pub fn ours(words: &str) -> String {
    format!("{OURS}{words}")
}

/// The name of a file, which stays as it is, and its size.
pub fn named_size(name: &str, size: &str) -> String {
    let bytes = size.strip_suffix(" B");
    let bytes = bytes.is_some_and(|it| !it.is_empty() && it.bytes().all(|it| it.is_ascii_digit()));
    let size = match bytes || is_size(size) {
        true => size.to_string(),
        false => theirs(size),
    };
    let parts = [theirs(name), size];
    let parts: Vec<String> = parts.into_iter().filter(|it| !it.is_empty()).collect();
    parts.join(" · ")
}

pub fn is_ours(words: &str) -> bool {
    words.starts_with(OURS)
}

pub fn is_mark(ch: char) -> bool {
    [OPEN, CLOSE, OURS].contains(&ch)
}

/// At most `max` bytes, with a sign that something is missing.
pub fn cut(words: &str, max: usize) -> String {
    if words.len() <= max {
        return words.into();
    }
    let mut end = max - '…'.len_utf8();
    while !words.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", words[..end].trim_end())
}

#[derive(Debug)]
enum Part {
    Text(String),
    Value(String),
}

/// The sentences of one language. English has none: they stand in the code.
#[derive(Debug, Default)]
pub struct Words {
    whole: BTreeMap<String, String>,
    /// Sentences with values, the longest first.
    open: Vec<(Vec<Part>, String)>,
}

impl Words {
    /// `None` for a language that has no sentences here.
    pub fn of(language: &str) -> Self {
        let mut words = Self::default();
        if language != "de" {
            return words;
        }
        let read = |text| serde_json::from_str::<Map<String, Value>>(text).unwrap_or_default();
        let [english, german] = GERMAN.map(read);
        for (key, sentence) in &english {
            let said = german.get(key).and_then(Value::as_str);
            let (Some(sentence), Some(said)) = (sentence.as_str(), said) else {
                continue;
            };
            let (sentence, said) = (sentence.trim(), said.trim().to_string());
            let parts = parts_of(sentence);
            match parts.iter().any(|part| matches!(part, Part::Value(_))) {
                true => words.open.push((parts, said)),
                false => {
                    words.whole.insert(sentence.into(), said);
                }
            }
        }
        words.open.sort_by_key(|(parts, _)| {
            let letters = parts.iter().map(|part| match part {
                Part::Text(text) => text.len(),
                Part::Value(_) => 0,
            });
            std::cmp::Reverse(letters.sum::<usize>())
        });
        words
    }

    /// This text in the person's language, without the private signs.
    pub fn say(&self, text: &str) -> String {
        // Each piece that is theirs gives its place to a number.
        let mut kept: Vec<&str> = Vec::new();
        let mut open = String::new();
        let mut rest = text;
        while let Some((before, after)) = rest.split_once(OPEN) {
            let (words, next) = after.split_once(CLOSE).unwrap_or((after, ""));
            open.push_str(before);
            open.push_str(&format!("{OPEN}{}{CLOSE}", kept.len()));
            kept.push(words);
            rest = next;
        }
        open.push_str(rest);
        let said = match self.whole.is_empty() {
            true => open,
            false => self.said(&open).unwrap_or(open),
        };
        let mut whole = String::new();
        let mut rest = said.as_str();
        while let Some((before, after)) = rest.split_once(OPEN) {
            let (number, next) = after.split_once(CLOSE).unwrap_or((after, ""));
            whole.push_str(before);
            let words = number.parse::<usize>().ok().and_then(|at| kept.get(at));
            whole.push_str(words.copied().unwrap_or_default());
            rest = next;
        }
        whole.push_str(rest);
        whole
    }

    /// What `whom` said, in the quotation marks of this language.
    pub fn quoted(&self, whom: &str, words: &str) -> String {
        let [whom, words] = [whom, words].map(|half| self.say(half));
        match self.whole.is_empty() {
            true => theirs(&format!("{whom}: “{words}”\n")),
            false => theirs(&format!("{whom}: „{words}“\n")),
        }
    }

    /// `None` when no part of this text is a sentence of Chat.
    fn said(&self, text: &str) -> Option<String> {
        let core = text.trim();
        let around = |made: &str| text.replacen(core, made, 1);
        if let Some(said) = self.one(core) {
            return Some(around(&said));
        }
        // Several sentences, or several facts in one line: the longest start
        // that is a sentence, then the rest.
        for between in ["\n", " · ", ". "] {
            let stop = if between == ". " { "." } else { "" };
            let places: Vec<usize> = core.match_indices(between).map(|(at, _)| at).collect();
            let known = places.iter().rev().find_map(|at| {
                let said = self.one(&core[..at + stop.len()])?;
                Some((*at, said))
            });
            let first = places.first().map(|at| (*at, None));
            let Some((at, said)) = known.map(|(at, said)| (at, Some(said))).or(first) else {
                continue;
            };
            let (start, rest) = core.split_at(at + stop.len());
            let (between, rest) = rest.split_at(between.len() - stop.len());
            let last = self.said(rest);
            if said.is_some() || last.is_some() {
                let said = said.unwrap_or_else(|| start.into());
                let last = last.unwrap_or_else(|| rest.into());
                return Some(around(&format!("{said}{between}{last}")));
            }
        }
        None
    }

    /// Exactly one sentence, with its values.
    fn one(&self, text: &str) -> Option<String> {
        if let Some(said) = self.whole.get(text) {
            return Some(said.clone());
        }
        if is_size(text) {
            return Some(text.replace('.', ","));
        }
        self.open.iter().find_map(|(parts, said)| {
            let values = matched(parts, text)?;
            let said_too = values.into_iter().map(|(name, value)| {
                // A value is a name, a number or a time, or again a sentence.
                let value = match is_value(value) {
                    true => value.to_string(),
                    false => self.one(value)?,
                };
                Some((name, value))
            });
            Some(filled(said, &said_too.collect::<Option<Vec<_>>>()?))
        })
    }

    /// Every text of a screen. A label that got longer than Home takes is cut.
    pub fn say_screen(&self, elements: &mut [Element]) {
        for element in elements {
            let label = |text: &mut String| *text = cut(&self.say(text), MAX_LABEL);
            let note = |text: &mut String| *text = cut(&self.say(text), MAX_NOTE);
            match &mut element.body {
                Body::Group(it) => label(&mut it.label),
                Body::Split(it) => [&mut it.side_label, &mut it.main_label]
                    .into_iter()
                    .for_each(label),
                Body::Form(it) => [&mut it.label, &mut it.send_label]
                    .into_iter()
                    .for_each(label),
                Body::Text(it) => self.say_spans(&mut it.spans),
                Body::Image(it) => note(&mut it.alt),
                Body::Badge(it) => label(&mut it.label),
                Body::Button(it) => {
                    label(&mut it.label);
                    it.badge.iter_mut().for_each(|it| label(&mut it.label));
                }
                Body::Toggle(it) => label(&mut it.label),
                Body::Choice(it) => {
                    label(&mut it.label);
                    it.options.iter_mut().for_each(|it| label(&mut it.label));
                }
                Body::Field(it) => {
                    label(&mut it.label);
                    note(&mut it.hint);
                    note(&mut it.problem);
                }
                Body::Tabs(it) => label(&mut it.label),
                Body::Page(it) => {
                    label(&mut it.label);
                    it.badge.iter_mut().for_each(|it| label(&mut it.label));
                }
                Body::Menu(it) => {
                    label(&mut it.label);
                    it.items.iter_mut().for_each(|it| label(&mut it.label));
                }
                Body::Dialog(it) => [&mut it.title, &mut it.confirm, &mut it.cancel]
                    .into_iter()
                    .for_each(label),
                Body::Rows(it) => {
                    label(&mut it.label);
                    note(&mut it.empty);
                }
                Body::Progress(it) => label(&mut it.label),
                Body::Status(it) => note(&mut it.text),
                Body::FileButton(it) => label(&mut it.label),
                // Chat has none of these.
                Body::Rule | Body::Editor(_) | Body::Slider(_) | Body::Surface(_) => {}
            }
        }
    }

    fn say_spans(&self, spans: &mut [Span]) {
        for span in spans {
            span.text = self.say(&span.text);
        }
    }

    pub fn say_rows(&self, rows: &mut [Row]) {
        let label = |text: &mut String| *text = cut(&self.say(text), MAX_LABEL);
        for row in rows {
            row.cells.iter_mut().for_each(|cell| self.say_spans(cell));
            row.picture_alt = cut(&self.say(&row.picture_alt), MAX_NOTE);
            let badges = row.badges.iter_mut().map(|Badge { label, .. }| label);
            badges.for_each(label);
            row.buttons.truncate(MAX_ROW_BUTTONS);
            row.buttons.iter_mut().for_each(|it| label(&mut it.label));
        }
    }
}

/// `{name}` is a value.
fn parts_of(sentence: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut rest = sentence;
    while let Some((before, (name, after))) = rest
        .split_once('{')
        .and_then(|(before, after)| Some((before, after.split_once('}')?)))
    {
        if !before.is_empty() {
            parts.push(Part::Text(before.into()));
        }
        parts.push(Part::Value(name.into()));
        rest = after;
    }
    if !rest.is_empty() {
        parts.push(Part::Text(rest.into()));
    }
    parts
}

/// The values of `text` when it is this sentence.
fn matched<'a>(parts: &'a [Part], text: &'a str) -> Option<Vec<(&'a str, &'a str)>> {
    let mut found = Vec::new();
    let mut rest = text;
    let mut waits: Option<&str> = None;
    for (at, part) in parts.iter().enumerate() {
        match part {
            Part::Value(name) => waits = Some(name),
            Part::Text(wanted) => {
                let last = at + 1 == parts.len();
                let start = match waits {
                    None => rest.starts_with(wanted.as_str()).then_some(0)?,
                    // The last text stands at the end.
                    Some(_) if last => rest.strip_suffix(wanted.as_str())?.len(),
                    Some(_) => rest.find(wanted.as_str())?,
                };
                found.extend(waits.take().map(|name| (name, &rest[..start])));
                rest = &rest[start + wanted.len()..];
            }
        }
    }
    match waits {
        Some(name) => found.push((name, rest)),
        None if !rest.is_empty() => return None,
        None => {}
    }
    Some(found)
}

/// "3.6 MB", as `format_bytes` writes it.
fn is_size(text: &str) -> bool {
    let Some((number, unit)) = text.split_once(' ') else {
        return false;
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    ["KB", "MB", "GB", "TB"].contains(&unit)
        && number
            .split_once('.')
            .is_some_and(|(whole, rest)| digits(whole) && digits(rest))
}

fn is_value(value: &str) -> bool {
    let inside = value.strip_prefix(OPEN);
    let inside = inside.and_then(|it| it.strip_suffix(CLOSE));
    let sign = |ch: char| ch.is_ascii_digit() || matches!(ch, ':' | '+' | ',');
    inside.is_some_and(|inside| !inside.contains(OPEN))
        || (!value.is_empty() && value.chars().all(sign))
}

fn filled(sentence: &str, values: &[(&str, String)]) -> String {
    let parts = parts_of(sentence).into_iter();
    let parts = parts.map(|part| match part {
        Part::Text(text) => text,
        Part::Value(name) => {
            let value = values.iter().find(|(known, _)| *known == name);
            value.map_or(String::new(), |(_, value)| value.clone())
        }
    });
    parts.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sentence_is_said_again_and_the_words_of_others_stay() {
        let german = Words::of("de");
        assert_eq!(german.say("Send"), "Senden");
        assert_eq!(german.say(&theirs("Send")), "Send");
        let whom = format!("Answer to {}", theirs("Copy the text"));
        assert_eq!(german.say(&whom), "Antwort an Copy the text");
        assert_eq!(german.say("3 unread"), "3 ungelesen");
        assert_eq!(german.say("not a sentence"), "not a sentence");
        assert_eq!(german.say(" Send\n"), " Senden\n");
        let two = "Delivery unconfirmed. Check the connection of the computer that runs Home.";
        assert!(german
            .say(two)
            .starts_with("Ob die Nachricht ankam, ist nicht bestätigt. Prüfe"));
        // English is what stands in the code, without the signs.
        for language in ["en", "fr", ""] {
            assert_eq!(Words::of(language).say(&whom), "Answer to Copy the text");
        }
        // Nobody can write the signs themselves.
        assert_eq!(theirs("a\u{E001}b\u{E000}"), theirs("ab"));
        let cut_off = cut(&theirs(&"é".repeat(200)), 100);
        assert!(!german.say(&cut_off).contains(is_mark));
    }

    #[test]
    fn every_sentence_has_its_german() {
        let [english, german] =
            GERMAN.map(|text| serde_json::from_str::<Map<String, Value>>(text).unwrap());
        assert!(english.len() > 150);
        let words = Words::of("de");
        for (key, sentence) in &english {
            let said = german[key].as_str().unwrap();
            let values = |text: &str| {
                let parts = parts_of(text).into_iter();
                let mut names: Vec<String> = parts
                    .filter_map(|part| match part {
                        Part::Value(name) => Some(name),
                        Part::Text(_) => None,
                    })
                    .collect();
                names.sort();
                names
            };
            let sentence = sentence.as_str().unwrap();
            assert_eq!(values(sentence), values(said), "{key}");
            if values(sentence).is_empty() {
                assert_eq!(words.say(sentence), said, "{key}");
            }
        }
    }
}
