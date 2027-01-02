//! What Home CLI says, in the language of the person. The code and the answers
//! of the Runtime are English; each line is said again where it is written.
//! See docs/WORDS.md.

#[path = "../../../elastos/crates/elastos-common/src/words.rs"]
mod home;

use home::{Language, Words};
use std::fmt::Display;
use std::io::IsTerminal;
use std::sync::OnceLock;

/// The English file and the German file of each area.
const AREAS: &[(&str, &str)] = &[
    (
        include_str!("../../../words/en/terminal.json"),
        include_str!("../../../words/de/terminal.json"),
    ),
    (
        include_str!("../../../words/en/terminal-help.json"),
        include_str!("../../../words/de/terminal-help.json"),
    ),
    (
        include_str!("../../../words/en/server.json"),
        include_str!("../../../words/de/server.json"),
    ),
];

fn words() -> &'static Words {
    static WORDS: OnceLock<Words> = OnceLock::new();
    WORDS.get_or_init(|| {
        let terminal = std::io::stdout().is_terminal();
        Words::load(
            Language::wanted(terminal, |name| std::env::var(name).ok()),
            AREAS,
        )
    })
}

/// The text behind `said!` and `tell!`.
pub(crate) fn said(key: &str, english: &str, values: &[(&str, &dyn Display)]) -> String {
    words().said(key, english, values)
}

/// The text behind `told!`.
pub(crate) fn told(key: &str, english: &'static str) -> &'static str {
    words().told(key).unwrap_or(english)
}

/// An English line in the person's language. A name stays as it is.
pub(crate) fn again(text: &str) -> String {
    if words().language() == Language::English {
        return text.to_string();
    }
    words().again(text).into_owned()
}

/// A sentence with its values, in the person's language.
macro_rules! said {
    ($key:tt $(, $name:ident = $value:expr)* $(,)?) => {
        crate::words::said(
            $key,
            say!($key),
            &[$((stringify!($name), &$value as &dyn ::std::fmt::Display)),*],
        )
    };
}

/// A short text without values, in the person's language.
macro_rules! told {
    ($key:tt) => {
        crate::words::told($key, say!($key))
    };
}

/// Prints a sentence for the person at the terminal.
macro_rules! tell {
    ($($sentence:tt)*) => {
        println!("{}", said!($($sentence)*))
    };
}
