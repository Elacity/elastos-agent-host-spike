//! What the command line says, in the language of the person. See
//! `elastos_common::words` for how the sentences are kept.
//!
//! The server expands `say!` to a literal, including inside other macros.
//!
//! ```
//! const YES: &str = concat!(elastos_server::say!("cli.yes"), "!");
//! assert_eq!(YES, "yes!");
//! ```
//!
//! A missing sentence fails to compile.
//!
//! ```compile_fail
//! let _ = elastos_server::say!("server.__missing_sentence");
//! ```

use std::fmt::Display;
use std::io::IsTerminal;
use std::sync::OnceLock;

use elastos_common::words::Words;
pub use elastos_common::words::{Language, LANGUAGE_ENV};

/// Each area of `words/`, in English and in German.
const AREAS: &[(&str, &str)] = &[
    (
        include_str!("../../../../words/en/cli.json"),
        include_str!("../../../../words/de/cli.json"),
    ),
    (
        include_str!("../../../../words/en/server.json"),
        include_str!("../../../../words/de/server.json"),
    ),
    (
        include_str!("../../../../words/en/common.json"),
        include_str!("../../../../words/de/common.json"),
    ),
    (
        include_str!("../../../../words/en/core.json"),
        include_str!("../../../../words/de/core.json"),
    ),
    (
        include_str!("../../../../words/en/helpers.json"),
        include_str!("../../../../words/de/helpers.json"),
    ),
];

/// The preferred language that Home speaks in a list such as `fr, de;q=0.8`.
pub(crate) fn asked(list: &str) -> Option<&'static str> {
    let mut best = None;
    let mut weight = 0.0;
    for entry in list.split(',') {
        let mut parts = entry.split(';');
        let Some(language) = Language::named(parts.next()?.trim()) else {
            continue;
        };
        let quality = parts
            .filter_map(|part| part.trim().split_once('='))
            .find(|(key, _)| key.eq_ignore_ascii_case("q"))
            .map_or(1.0, |(_, value)| value.parse::<f32>().unwrap_or_default());
        if quality > weight && quality <= 1.0 {
            weight = quality;
            best = Some(language);
        }
    }
    let language = best?;
    Some(match language {
        Language::English => "en",
        Language::German => "de",
        Language::Mirrored => "ar-XB",
    })
}

/// A page that the Runtime writes itself, in the first language of the browser
/// that Home speaks. Its texts carry `data-say`, like those of the other pages.
pub(crate) fn page(html: &str, languages: Option<&str>) -> String {
    let tag = languages.and_then(asked).unwrap_or("en");
    let read;
    let words = match Language::named(tag) {
        Some(Language::German) => Some(german()),
        Some(other) => {
            read = Words::load(other, AREAS);
            Some(&read)
        }
        None => None,
    };
    let mut made = String::with_capacity(html.len());
    let mut rest = html;
    while let Some((before, marked)) = rest.split_once(" data-say=\"") {
        made.push_str(before);
        let Some((key, after)) = marked.split_once('"') else {
            break;
        };
        let Some((tag, text)) = after.split_once('>') else {
            break;
        };
        let end = text.find('<').unwrap_or(text.len());
        let said = words.and_then(|words| words.told(key));
        made.push_str(tag);
        made.push('>');
        made.push_str(said.unwrap_or(&text[..end]));
        rest = &text[end..];
    }
    made.push_str(rest);
    match tag {
        "en" => made,
        "ar-XB" => made.replacen("<html lang=\"en\">", "<html lang=\"ar-XB\" dir=\"rtl\">", 1),
        other => made.replacen("<html lang=\"en\">", &format!("<html lang=\"{other}\">"), 1),
    }
}

/// An English text that Home made, in this language of [`asked`]. For an app
/// that draws its own screen: Home's page cannot say its texts again.
#[cfg(unix)]
pub(crate) fn again_in(language: &str, text: &str) -> String {
    if language != "de" {
        return text.to_string();
    }
    german().again(text).into_owned()
}

/// Thousands of sentences, read once and not for each page.
fn german() -> &'static Words {
    static GERMAN: OnceLock<Words> = OnceLock::new();
    GERMAN.get_or_init(|| Words::load(Language::German, AREAS))
}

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

pub fn language() -> Language {
    words().language()
}

/// The text behind `said!`, `tell!` and `tell_error!`.
pub fn said(key: &str, english: &str, values: &[(&str, &dyn Display)]) -> String {
    words().said(key, english, values)
}

/// The text behind `told!`.
pub fn told(key: &str, english: &'static str) -> &'static str {
    words().told(key).unwrap_or(english)
}

/// An English text that another part of Home made, in the person's language.
pub fn again(text: impl AsRef<str>) -> String {
    words().again(text.as_ref()).into_owned()
}

/// A sentence with its values, in the person's language.
#[macro_export]
macro_rules! said {
    ($key:tt $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::words::said(
            $key,
            $crate::say!($key),
            &[$((stringify!($name), &$value as &dyn ::std::fmt::Display)),*],
        )
    };
}

/// A short text without values, in the person's language: `told!("cli.yes")`.
#[macro_export]
macro_rules! told {
    ($key:tt) => {
        $crate::words::told($key, $crate::say!($key))
    };
}

/// Prints a sentence for the person who gave the command.
#[macro_export]
macro_rules! tell {
    ($($sentence:tt)*) => {
        println!("{}", $crate::said!($($sentence)*))
    };
}

/// The same beside the answer of a command, where errors go.
#[macro_export]
macro_rules! tell_error {
    ($($sentence:tt)*) => {
        eprintln!("{}", $crate::said!($($sentence)*))
    };
}

/// The words of the argument reader itself. Those without a value stand inside
/// its help; the others are whole lines of it.
const OF_THE_READER: &[&str] = &[
    say!("cli.usage_heading"),
    say!("cli.commands_heading"),
    say!("cli.options_heading"),
    say!("cli.arguments_heading"),
    say!("cli.print_help"),
    say!("cli.print_help_more"),
    say!("cli.print_help_less"),
    say!("cli.print_version"),
    say!("cli.print_help_of_command"),
    say!("cli.default_value"),
    say!("cli.possible_values"),
    say!("cli.more_information"),
    say!("cli.unrecognized_subcommand"),
    say!("cli.unexpected_argument"),
    say!("cli.required_arguments"),
    say!("cli.invalid_value"),
    say!("cli.value_required"),
    say!("cli.used_multiple_times"),
    say!("cli.cannot_be_used_with"),
    say!("cli.requires_a_subcommand"),
];

/// The help of a command, in the person's language.
pub fn command_in_language(command: clap::Command) -> clap::Command {
    if language() == Language::English {
        return command;
    }
    translated(command)
}

fn translated(command: clap::Command) -> clap::Command {
    let about = command.get_about().map(|text| again(text.to_string()));
    let long_about = command.get_long_about().map(|text| again(text.to_string()));
    let mut command = command.mut_args(|arg| {
        let help = arg.get_help().map(|text| again(text.to_string()));
        let long_help = arg.get_long_help().map(|text| again(text.to_string()));
        let mut arg = arg;
        if let Some(help) = help {
            arg = arg.help(help);
        }
        if let Some(long_help) = long_help {
            arg = arg.long_help(long_help);
        }
        arg
    });
    if let Some(about) = about {
        command = command.about(about);
    }
    if let Some(long_about) = long_about {
        command = command.long_about(long_about);
    }
    command.mut_subcommands(translated)
}

/// What the argument reader itself printed, in the person's language.
pub fn reader_in_language(text: &str) -> String {
    reader_with(text, |line| again(line))
}

fn reader_with(text: &str, again: impl Fn(&str) -> String) -> String {
    let mut lines = text.split('\n').map(str::to_string).collect::<Vec<_>>();
    for line in &mut lines {
        if let Some(refused) = line.strip_prefix("error: ") {
            *line = format!("{}: {}", again(say!("cli.error")), again(refused));
        } else {
            let whole = again(line);
            if whole != *line {
                *line = whole;
                continue;
            }
        }
        for part in OF_THE_READER.iter().filter(|part| !part.contains('{')) {
            // Only where the reader puts it: at the start of the line, or
            // behind the space that ends the column of names.
            if let Some(at) = line.find(part) {
                let before = &line[..at];
                if before.trim().is_empty() || before.ends_with("  ") || part.starts_with('[') {
                    *line = format!("{before}{}{}", again(part), &line[at + part.len()..]);
                }
            }
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn german() -> Words {
        Words::load(Language::German, AREAS)
    }

    #[test]
    fn every_area_is_there_in_german_and_a_program_gets_english() {
        let words = german();
        assert_eq!(words.again(say!("cli.yes")), "ja");
        assert_eq!(words.again("Usage:"), "Aufruf:");
        // The tests read the output, so they are such a program.
        assert_eq!(language(), Language::English);
        assert_eq!(
            said!("cli.did_did", did = "did:key:z6Mk"),
            "ID:             did:key:z6Mk"
        );
        assert_eq!(told!("cli.yes"), "yes");
        assert_eq!(again("Anything."), "Anything.");
    }

    #[test]
    fn a_list_of_languages_gives_the_first_that_home_speaks() {
        assert_eq!(asked("fr, de-AT;q=0.8, en;q=0.5"), Some("de"));
        assert_eq!(asked("ar-XB"), Some("ar-XB"));
        assert_eq!(asked("fr;q=1, *"), None);
    }

    #[test]
    fn a_language_with_zero_weight_is_excluded_and_the_best_match_wins() {
        assert_eq!(asked("de;q=0, en;q=1"), Some("en"));
        assert_eq!(asked("en;q=0.3, de-AT;q=0.9"), Some("de"));
        assert_eq!(asked("de, en"), Some("de"));
        assert_eq!(asked("de;q=0"), None);
    }

    #[test]
    fn german_includes_the_words_of_helpers() {
        assert_eq!(
            german().told("helpers.home_could_not_read_the_shared_file"),
            Some("Home konnte die geteilte Datei nicht lesen")
        );
    }

    #[test]
    fn a_page_of_the_runtime_follows_the_browser() {
        let html = "<html lang=\"en\"><p data-say=\"server.this_is_an_elastos_home\">This is an ElastOS Home. No public website is available here.</p><i>x</i></html>";
        let english = "<html lang=\"en\"><p>This is an ElastOS Home. No public website is available here.</p><i>x</i></html>";
        assert_eq!(page(html, None), english);
        assert_eq!(page(html, Some("fr, en")), english);
        assert_eq!(
            page(html, Some("de-DE,de;q=0.9")),
            "<html lang=\"de\"><p>Das ist ein ElastOS-Home. Hier gibt es keine öffentliche Website.</p><i>x</i></html>"
        );
        assert!(page(html, Some("ar-XB")).starts_with("<html lang=\"ar-XB\" dir=\"rtl\"><p>"));
    }

    #[test]
    fn the_help_speaks_german_and_keeps_the_names() {
        let words = german();
        let help = "Usage: elastos [OPTIONS] [COMMAND]\n\nOptions:\n  -h, --help  Print help\n";
        let german = reader_with(help, |line| words.again(line).into_owned());
        assert_eq!(
            german,
            "Aufruf: elastos [OPTIONS] [COMMAND]\n\nOptionen:\n  -h, --help  Hilfe anzeigen\n"
        );
        let refused = reader_with("error: unrecognized subcommand 'hom'", |line| {
            words.again(line).into_owned()
        });
        assert_eq!(refused, "Fehler: Den Befehl „hom“ gibt es nicht");
    }
}
