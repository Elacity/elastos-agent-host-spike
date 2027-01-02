//! What Library says when Home did not do something.

use elastos_capsule_os::v3::words::NEEDS_PRESS;
use elastos_capsule_os::v3::{Refused, Why};

/// Words of Home's workshop. A sentence with one of them says nothing to the
/// person who reads it.
const WORKSHOP: [&str; 19] = [
    "schema",
    "projection",
    "provider",
    "adapter",
    "capability",
    "capabilities",
    "affordance",
    "runtime",
    "hostcall",
    "object",
    "objects",
    "unauthorized",
    "forbidden",
    "json",
    "uri",
    "token",
    "internet",
    "network",
    "carrier",
];

const PLAIN: &str = "Library could not do this. Try again.";

/// Home's own reason in a sentence, or a plain one in its place.
pub fn reason(refused: &Refused) -> String {
    match refused.why {
        Why::Conflict if says_what_changed(&refused.said) => sentence(&refused.said),
        Why::Conflict => "This changed in the meantime. Try again.".into(),
        Why::NotFound if !tells(&refused.said) => "It is no longer there.".into(),
        Why::Timeout => "Home did not answer in time. Try again.".into(),
        _ if tells(&refused.said) => sentence(&refused.said),
        _ => PLAIN.into(),
    }
}

/// Whether Home says what it was, and not only that something changed.
fn says_what_changed(said: &str) -> bool {
    said.contains("name is there already") || said.contains("came to its new place")
}

/// Whether a person can read it.
fn tells(said: &str) -> bool {
    let mut words = said
        .split(|letter: char| !letter.is_alphanumeric())
        .filter(|word| !word.is_empty());
    let workshop = |word: &str| {
        let small = word.to_lowercase();
        WORKSHOP.contains(&&*small)
            || word == "DID"
            || word.len() == 3 && word.starts_with(['4', '5']) && word.parse::<u16>().is_ok()
    };
    !said.trim().is_empty() && !said.contains("://") && !said.contains('_') && !words.any(workshop)
}

fn sentence(said: &str) -> String {
    let said = crate::names::cut(said.trim(), 400);
    let mut letters = said.chars();
    let first = letters.next().map(char::to_uppercase);
    let whole: String = first.into_iter().flatten().chain(letters).collect();
    match whole.ends_with(['.', '!', '?', '…']) {
        true => whole,
        false => whole + ".",
    }
}

/// The person answered Home's own question with no.
pub fn person_said_no(refused: &Refused) -> bool {
    refused.why == Why::Denied && refused.said.contains("said no")
}

/// The press is used or too old, so the person has to press once more.
pub fn wants_a_press(refused: &Refused) -> bool {
    refused.why == Why::Denied && refused.said.contains(NEEDS_PRESS)
}

/// The disk of this Home has no room for the file. Home keeps what the app
/// gave it, so the same file goes again once the person has made some.
pub fn no_room(refused: &Refused) -> bool {
    let full = [
        "disk of this Home is full",
        "Is the disk full?",
        "not enough free",
    ];
    full.iter().any(|words| refused.said.contains(words))
}

/// What Home answers when it is asked to empty a Trash that holds nothing.
pub const TRASH_IS_EMPTY: &str = "Trash is empty.";

/// This Home does not have the operation at all.
pub fn unknown_operation(refused: &Refused) -> bool {
    refused.why == Why::NotFound && refused.said.contains("no operation named")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_is_a_sentence_and_never_a_word_from_the_workshop() {
        let said = |why, said: &str| reason(&Refused::new(why, said));
        let place = "Something else came to its new place in the meantime. Try again.";
        assert_eq!(said(Why::Conflict, place), place);
        assert_eq!(
            said(Why::Invalid, "empty files can't be shared"),
            "Empty files can't be shared."
        );
        assert_eq!(
            said(Why::Denied, "This folder is locked!"),
            "This folder is locked!"
        );
        assert_eq!(
            said(Why::NotFound, "library object is gone"),
            "It is no longer there."
        );
        assert_eq!(
            said(Why::NotFound, "This file was deleted."),
            "This file was deleted."
        );
        assert_eq!(
            said(Why::Conflict, "rev:1 is not rev:2"),
            "This changed in the meantime. Try again."
        );
        let taken = "Something with this name is there already.";
        assert_eq!(said(Why::Conflict, taken), taken);
        for hidden in [
            "",
            "object provider unavailable",
            "request failed: 503",
            "localhost://Users/me/x",
            "the DID is wrong",
            "engine_failed",
            "no network",
        ] {
            assert_eq!(said(Why::Internal, hidden), PLAIN, "{hidden}");
        }
        assert_eq!(said(Why::Internal, "Home did not find 500 files"), PLAIN);
        assert_eq!(
            said(Why::Unavailable, "Home did not finish"),
            "Home did not finish."
        );
    }

    #[test]
    fn a_no_a_used_press_and_a_missing_operation_are_told_apart() {
        assert!(person_said_no(&Refused::denied("the person said no")));
        assert!(!person_said_no(&Refused::invalid("the person said no")));
        assert!(wants_a_press(&Refused::denied(NEEDS_PRESS)));
        assert!(no_room(&Refused::invalid(
            "The disk of this Home is full. Make room on it, then try again."
        )));
        assert!(!no_room(&Refused::invalid("This file is too large.")));
        assert!(!wants_a_press(&Refused::denied("the person said no")));
        assert!(unknown_operation(&Refused::not_found(
            "library has no operation named keep"
        )));
        assert!(!unknown_operation(&Refused::not_found("this file is gone")));
    }
}
