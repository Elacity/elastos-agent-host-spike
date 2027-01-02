//! The sentences of Home at the command line, in the language of the person.
//!
//! Every sentence lives in the folder `words/` of the repository, once for each
//! language. The code names it: `say!("server.key")` is the English text, for
//! an answer, an error or a stored record, and `tell!("cli.key", name = value)`
//! prints it in the person's language. `Words::again` does the same for an
//! English text that another part of Home made. The pages work the same way
//! (`words/page.js`), so an answer of the server stays English and the page
//! that shows it says it again.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Display;

use serde_json::{Map, Value};

/// A language that Home speaks. The mirrored one is for tests: each English
/// word in Arabic letters, from right to left, so it is always complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    English,
    German,
    Mirrored,
}

/// Names the language of the command line, whatever the system says.
pub const LANGUAGE_ENV: &str = "ELASTOS_LANGUAGE";

impl Language {
    /// `de`, `de-AT` and `de_DE.UTF-8` are all German. `None` for a language
    /// that Home does not speak.
    pub fn named(name: &str) -> Option<Self> {
        let name = name
            .split(['.', '@'])
            .next()
            .unwrap_or_default()
            .replace('_', "-")
            .to_ascii_lowercase();
        if name == "ar-xb" {
            return Some(Self::Mirrored);
        }
        match name.split('-').next().unwrap_or_default() {
            "en" | "c" | "posix" => Some(Self::English),
            "de" => Some(Self::German),
            _ => None,
        }
    }

    /// `ELASTOS_LANGUAGE` always decides. Without it a person at a terminal
    /// gets the language of the system, and a program that reads the output
    /// gets the English that it was written for.
    pub fn wanted(terminal: bool, variable: impl Fn(&str) -> Option<String>) -> Self {
        let set = |name: &str| variable(name).filter(|value| !value.trim().is_empty());
        if let Some(chosen) = set(LANGUAGE_ENV) {
            return Self::named(&chosen).unwrap_or(Self::English);
        }
        if !terminal {
            return Self::English;
        }
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .find_map(set)
            .and_then(|value| Self::named(&value))
            .unwrap_or(Self::English)
    }
}

#[derive(Debug, Clone)]
enum Entry {
    One(String),
    Counted {
        by: String,
        one: String,
        other: String,
    },
}

impl Entry {
    fn read(value: &Value) -> Option<Self> {
        match value {
            Value::String(text) => Some(Self::One(text.clone())),
            Value::Object(forms) => {
                let form = |name: &str| forms.get(name)?.as_str().map(str::to_string);
                Some(Self::Counted {
                    by: form("by")?,
                    one: form("one")?,
                    other: form("other")?,
                })
            }
            _ => None,
        }
    }

    fn form(&self, value: impl Fn(&str) -> Option<String>) -> &str {
        match self {
            Self::One(text) => text,
            Self::Counted { by, one, other } => {
                if value(by).is_some_and(|count| count.trim() == "1") {
                    one
                } else {
                    other
                }
            }
        }
    }

    fn mirrored(&self) -> Self {
        match self {
            Self::One(text) => Self::One(mirrored(text)),
            Self::Counted { by, one, other } => Self::Counted {
                by: by.clone(),
                one: mirrored(one),
                other: mirrored(other),
            },
        }
    }
}

struct Open {
    parts: Vec<Part>,
    theirs: Entry,
    weight: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Text(String),
    Value(String),
}

/// The sentences of one language.
pub struct Words {
    language: Language,
    entries: HashMap<String, Entry>,
    whole: HashMap<String, Entry>,
    open: Vec<Open>,
}

/// The values that hold words of Home: why something failed, what to do next.
/// Any other value is a name, a search or a text that somebody wrote, and it
/// stays as it is, also when it is spelled like a word of Home.
/// The same list is in `words/page.js`.
const WORDS_OF_HOME: &[&str] = &[
    "action",
    "approval_effect",
    "cause",
    "change",
    "detail",
    "err",
    "error",
    "items",
    "kind",
    "message",
    "next",
    "note",
    "notice",
    "problem",
    "reason",
    "record",
    "sentence",
    "state",
    "status",
    "step",
    "summary",
    "was",
    "what",
    "why",
    "word",
];

impl Words {
    /// `areas` holds the English file and the German file of each area.
    pub fn load(language: Language, areas: &[(&str, &str)]) -> Self {
        let mut words = Self {
            language,
            entries: HashMap::new(),
            whole: HashMap::new(),
            open: Vec::new(),
        };
        if language == Language::English {
            return words;
        }
        let read =
            |text: &str| serde_json::from_str::<Map<String, Value>>(text).unwrap_or_default();
        for (english, german) in areas {
            let german = read(german);
            for (key, english) in read(english) {
                let Some(english) = Entry::read(&english) else {
                    continue;
                };
                let theirs = match language {
                    Language::Mirrored => english.mirrored(),
                    _ => german
                        .get(&key)
                        .and_then(Entry::read)
                        .unwrap_or_else(|| english.clone()),
                };
                match &english {
                    Entry::One(text) => words.learn(text, &theirs),
                    Entry::Counted { one, other, .. } => {
                        words.learn(one, &theirs);
                        words.learn(other, &theirs);
                    }
                }
                words.entries.insert(key, theirs);
            }
        }
        words
            .open
            .sort_by_key(|open| std::cmp::Reverse(open.weight));
        words
    }

    fn learn(&mut self, english: &str, theirs: &Entry) {
        let english = english.trim();
        let parts = parts(english);
        let weight = parts
            .iter()
            .map(|part| match part {
                Part::Text(text) => text.chars().filter(|sign| sign.is_alphabetic()).count(),
                Part::Value(_) => 0,
            })
            .sum::<usize>();
        let open = parts.iter().any(|part| matches!(part, Part::Value(_)));
        // Two letters between two names are no sentence that can be known again.
        if weight < if open { 6 } else { 2 } {
            return;
        }
        if open {
            self.open.push(Open {
                parts,
                theirs: theirs.clone(),
                weight,
            });
        } else {
            self.whole
                .entry(english.to_string())
                .or_insert_with(|| theirs.clone());
        }
    }

    pub fn language(&self) -> Language {
        self.language
    }

    /// The sentence `key` with its values. `english` is its English text.
    pub fn said(&self, key: &str, english: &str, values: &[(&str, &dyn Display)]) -> String {
        let value = |name: &str| {
            values
                .iter()
                .find(|(known, _)| *known == name)
                .map(|(_, value)| value.to_string())
        };
        match self.entries.get(key) {
            Some(entry) => filled(entry.form(value), value),
            None => filled(english, value),
        }
    }

    /// A sentence without values. `None` where the English text stays.
    pub fn told(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(|entry| entry.form(|_| None))
    }

    /// An English text that another part of Home made, in the language of the
    /// person. A text that Home does not know stays as it is.
    pub fn again<'a>(&self, text: &'a str) -> Cow<'a, str> {
        if self.language == Language::English {
            return Cow::Borrowed(text);
        }
        self.again_within(text, 0)
            .map_or(Cow::Borrowed(text), Cow::Owned)
    }

    fn again_within(&self, text: &str, depth: usize) -> Option<String> {
        let core = text.trim();
        if core.is_empty() || depth > 4 {
            return None;
        }
        let around = |made: &str| text.replacen(core, made, 1);
        if let Some(entry) = self.whole.get(core) {
            return Some(around(entry.form(|_| None).trim()));
        }
        // Each line, each sentence and each part of "what failed: why" for itself.
        if core.contains('\n') {
            return self.each(text, "\n", depth);
        }
        for open in &self.open {
            let Some(found) = matched(&open.parts, core) else {
                continue;
            };
            let value = |name: &str| {
                let (_, value) = found.iter().find(|(known, _)| known == name)?;
                let again = WORDS_OF_HOME
                    .contains(&name)
                    .then(|| self.again_within(value, depth + 1));
                Some(again.flatten().unwrap_or_else(|| value.clone()))
            };
            return Some(around(filled(open.theirs.form(value), value).trim()));
        }
        self.each(text, ". ", depth)
            .or_else(|| self.each(text, ": ", depth))
    }

    fn each(&self, text: &str, between: &str, depth: usize) -> Option<String> {
        if !text.contains(between) {
            return None;
        }
        let mut known = false;
        let stop = between.trim_end().trim_end_matches(':');
        let count = text.matches(between).count();
        let parts = text
            .split(between)
            .enumerate()
            .map(|(index, part)| {
                // The stop belongs to the sentence before it.
                let whole = if index < count {
                    format!("{part}{stop}")
                } else {
                    part.to_string()
                };
                match self.again_within(&whole, depth + 1) {
                    Some(made) => {
                        known = true;
                        made
                    }
                    None => whole,
                }
            })
            .collect::<Vec<_>>();
        known.then(|| parts.join(&between[stop.len()..]))
    }
}

/// `{name}` is a value; `{{name}}` belongs to whoever fills it in later.
fn parts(text: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut plain = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let (before, from) = rest.split_at(open);
        plain.push_str(before);
        let doubled = from.starts_with("{{");
        let name = from[1..]
            .split_once('}')
            .map(|(name, _)| name)
            .filter(|name| {
                !doubled
                    && name
                        .chars()
                        .next()
                        .is_some_and(|sign| sign.is_ascii_alphabetic() || sign == '_')
                    && name
                        .chars()
                        .all(|sign| sign.is_ascii_alphanumeric() || sign == '_')
            });
        match name {
            Some(name) => {
                if !plain.is_empty() {
                    parts.push(Part::Text(std::mem::take(&mut plain)));
                }
                parts.push(Part::Value(name.to_string()));
                rest = &from[name.len() + 2..];
            }
            None => {
                let taken = if doubled { 2 } else { 1 };
                plain.push_str(&from[..taken]);
                rest = &from[taken..];
            }
        }
    }
    plain.push_str(rest);
    if !plain.is_empty() {
        parts.push(Part::Text(plain));
    }
    parts
}

fn filled(text: &str, value: impl Fn(&str) -> Option<String>) -> String {
    parts(text)
        .into_iter()
        .map(|part| match part {
            Part::Text(text) => text,
            Part::Value(name) => value(&name).unwrap_or_else(|| format!("{{{name}}}")),
        })
        .collect()
}

/// The values of `text` when it is this sentence.
fn matched(parts: &[Part], text: &str) -> Option<Vec<(String, String)>> {
    let mut found: Vec<(String, String)> = Vec::new();
    let mut rest = text;
    let mut waiting: Option<&str> = None;
    for (index, part) in parts.iter().enumerate() {
        match part {
            Part::Value(name) => {
                // Two values side by side cannot be told apart.
                if waiting.replace(name).is_some() {
                    return None;
                }
            }
            Part::Text(wanted) => {
                let at = match waiting {
                    None => rest.starts_with(wanted.as_str()).then_some(0)?,
                    // The last text stands at the end.
                    Some(_) if index + 1 == parts.len() => rest
                        .ends_with(wanted.as_str())
                        .then(|| rest.len() - wanted.len())?,
                    Some(_) => rest.find(wanted.as_str())?,
                };
                if let Some(name) = waiting.take() {
                    found.push((name.to_string(), rest[..at].to_string()));
                }
                rest = &rest[at + wanted.len()..];
            }
        }
    }
    match waiting {
        Some(name) => found.push((name.to_string(), rest.to_string())),
        None if !rest.is_empty() => return None,
        None => {}
    }
    Some(found)
}

fn mirrored(text: &str) -> String {
    const LETTERS: [char; 26] = [
        'ا', 'ب', 'ث', 'د', 'ي', 'ف', 'غ', 'ه', 'ئ', 'ج', 'ك', 'ل', 'م', 'ن', 'و', 'پ', 'ق', 'ر',
        'س', 'ت', 'ع', 'ڤ', 'ؤ', 'خ', 'ى', 'ز',
    ];
    let word = |word: &str| {
        let letters = word
            .bytes()
            .map(|byte| LETTERS[usize::from(byte.to_ascii_lowercase() - b'a')])
            .collect::<Vec<_>>();
        let mut made = letters.iter().collect::<String>();
        if letters.len() > 4 {
            made.push('ـ');
            made.extend(letters.last());
        }
        made
    };
    let mut made = String::new();
    // A command in backticks and an address stay as they are typed.
    let mut command = false;
    for part in parts(text) {
        let text = match part {
            Part::Value(name) => {
                made.push_str(&format!("{{{name}}}"));
                continue;
            }
            Part::Text(text) => text,
        };
        for piece in text.split_inclusive(char::is_whitespace) {
            let address = piece.contains("://");
            let mut open = String::new();
            for sign in piece.chars() {
                command ^= sign == '`';
                let typed = command || address;
                if sign.is_ascii_alphabetic() && !typed {
                    open.push(sign);
                    continue;
                }
                made.push_str(&word(&std::mem::take(&mut open)));
                made.push(match sign {
                    '?' if !typed => '؟',
                    ',' if !typed => '،',
                    ';' if !typed => '؛',
                    other => other,
                });
            }
            made.push_str(&word(&open));
        }
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENGLISH: &str = r#"{
        "a.gone": "This file is gone.",
        "a.again": "Try again.",
        "a.open": "Could not open {name}: {error}",
        "a.waits": "{count} files wait.",
        "a.for": "{person} asks for {thing}.",
        "a.run": "Run `elastos setup --with {name}`, or open elastos://home/a?b first."
    }"#;
    const GERMAN: &str = r#"{
        "a.gone": "Diese Datei gibt es nicht mehr.",
        "a.again": "Versuche es noch einmal.",
        "a.open": "{name} lässt sich nicht öffnen: {error}",
        "a.waits": {"by": "count", "one": "{count} Datei wartet.", "other": "{count} Dateien warten."},
        "a.for": "Um {thing} bittet {person}."
    }"#;

    fn german() -> Words {
        Words::load(Language::German, &[(ENGLISH, GERMAN)])
    }

    #[test]
    fn the_language_of_the_person_decides_and_a_program_gets_english() {
        let system = |name: &str| (name == "LANG").then(|| "de_DE.UTF-8".to_string());
        assert_eq!(Language::wanted(true, system), Language::German);
        assert_eq!(Language::wanted(false, system), Language::English);
        let chosen = |name: &str| match name {
            "ELASTOS_LANGUAGE" => Some("de".to_string()),
            "LC_ALL" => Some("C".to_string()),
            _ => None,
        };
        assert_eq!(Language::wanted(false, chosen), Language::German);
        let other = |name: &str| match name {
            "LC_ALL" => Some("C".to_string()),
            "LANG" => Some("de_DE.UTF-8".to_string()),
            _ => None,
        };
        assert_eq!(Language::wanted(true, other), Language::English);
        assert_eq!(Language::named("fr_FR"), None);
        assert_eq!(Language::named("ar-XB"), Some(Language::Mirrored));
    }

    #[test]
    fn a_sentence_has_the_order_and_the_plural_of_its_language() {
        let words = german();
        let said = |key: &str, english: &str, values: &[(&str, &dyn Display)]| {
            words.said(key, english, values)
        };
        assert_eq!(
            said("a.for", "", &[("person", &"Ada"), ("thing", &"Tee")]),
            "Um Tee bittet Ada."
        );
        assert_eq!(said("a.waits", "", &[("count", &1)]), "1 Datei wartet.");
        assert_eq!(said("a.waits", "", &[("count", &21)]), "21 Dateien warten.");
        // Without a translation the English text stays.
        assert_eq!(said("a.new", "New {name}.", &[("name", &"X")]), "New X.");
        let english = Words::load(Language::English, &[(ENGLISH, GERMAN)]);
        assert_eq!(
            english.said(
                "a.for",
                "{person} asks for {thing}.",
                &[("person", &"Ada"), ("thing", &"Tee")]
            ),
            "Ada asks for Tee."
        );
    }

    #[test]
    fn an_english_text_is_said_again_and_an_unknown_one_stays() {
        let words = german();
        assert_eq!(
            words.again("This file is gone. Try again."),
            "Diese Datei gibt es nicht mehr. Versuche es noch einmal."
        );
        assert_eq!(
            words.again("  Could not open a.txt: This file is gone.\n"),
            "  a.txt lässt sich nicht öffnen: Diese Datei gibt es nicht mehr.\n"
        );
        assert_eq!(
            words.again("os error 2: This file is gone."),
            "os error 2: Diese Datei gibt es nicht mehr."
        );
        assert_eq!(words.again("1 files wait."), "1 Datei wartet.");
        // A name stays as it is, also when it is spelled like a sentence of Home.
        assert_eq!(
            words.again("Could not open Try again.: Try again."),
            "Try again. lässt sich nicht öffnen: Versuche es noch einmal."
        );
        assert_eq!(words.again("some diagnostic text"), "some diagnostic text");
        assert_eq!(words.again(""), "");
    }

    #[test]
    fn the_mirrored_language_is_complete_and_keeps_the_values() {
        let words = Words::load(Language::Mirrored, &[(ENGLISH, "{}")]);
        let said = words.said("a.open", "", &[("name", &"a.txt"), ("error", &"x")]);
        assert!(said.contains("a.txt"), "{said}");
        assert!(!said.replace("a.txt", "").replace('x', "").is_ascii());
        assert!(!words.again("Try again.").contains("Try"));
        // What a person types stays as it is typed.
        let said = words.said("a.run", "", &[("name", &"kubo")]);
        assert!(said.contains("`elastos setup --with kubo`"), "{said}");
        assert!(said.contains(" elastos://home/a?b "), "{said}");
        assert!(!said.contains("first"), "{said}");
    }

    #[test]
    fn braces_that_belong_to_somebody_else_stay() {
        assert_eq!(
            filled("{{wallet}} and {name}", |_| Some("X".into())),
            "{{wallet}} and X"
        );
        assert_eq!(filled("a { b", |_| None), "a { b");
    }
}
