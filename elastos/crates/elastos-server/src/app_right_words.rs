//! What an app asks for and what it may do, in the words of Home.
//!
//! The question over an app and the page "Who may do what" say the same about
//! the same right, because both ask here. Inbox shows the request by its
//! address. A name that an app or a person chose is a part of its own, so a
//! page can set it apart from Home's words.

use elastos_common::localhost::service_name;
use serde::Serialize;

use crate::app_answers::{place_in, Place};
use crate::principal_did::{
    covers, is_the_question, MESSAGING_CHOOSE, MESSAGING_NEXT_EVENT, MESSAGING_SEND,
    MESSAGING_SHOWN,
};

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub(crate) enum Part {
    Words(String),
    Outside { name: String },
}

fn words(text: &str) -> Part {
    Part::Words(text.into())
}

fn outside(name: &str) -> Part {
    Part::Outside { name: name.into() }
}

/// One right, as the Runtime names it.
#[derive(Clone, Copy)]
pub(crate) struct Right<'a> {
    pub(crate) resource: &'a str,
    pub(crate) action: &'a str,
    /// What Home found about it in the app's own folder. See `AskingApp`.
    pub(crate) own_place: &'a str,
    /// The name of the folder of the person it is about.
    pub(crate) folder: &'a str,
}

enum About {
    ItsOwnFolder,
    /// What an app of the same name saved in version 2.0.2.
    OldFiles,
    WhoIAm,
    WritingAsMe,
    ReadingMessages,
    TellingItWasShown,
    WhoIsMeant,
    Talks,
    Place(Place),
    AllFiles,
    Other,
}

impl Right<'_> {
    fn about(&self) -> About {
        let whole = |rest: &str| matches!(rest, "" | "/" | "/*");
        let theirs = self
            .resource
            .strip_prefix("localhost://Users/")
            .and_then(|rest| rest.strip_prefix(self.folder));
        if self.own_place == crate::old_app_files::PLACE {
            About::OldFiles
        } else if !self.own_place.is_empty() {
            About::ItsOwnFolder
        } else if is_the_question(self.resource) {
            About::WhoIAm
        } else if self.resource == MESSAGING_SEND {
            About::WritingAsMe
        } else if self.resource == MESSAGING_NEXT_EVENT {
            About::ReadingMessages
        } else if self.resource == MESSAGING_SHOWN {
            About::TellingItWasShown
        } else if self.resource == MESSAGING_CHOOSE {
            About::WhoIsMeant
        } else if covers(self.resource, crate::provider_resource::ASSISTANT_WORKSPACE) {
            About::Talks
        } else if let Some(place) = place_in(self.resource, self.folder) {
            About::Place(place)
        } else if service_name(self.resource) == Some("object")
            || !self.folder.is_empty() && theirs.is_some_and(whole)
        {
            About::AllFiles
        } else {
            About::Other
        }
    }
}

/// One whole sentence of Home, with each name in its place as a part of its
/// own. A page can then say the sentence in another language.
pub(crate) fn sentence(text: &str, names: &[(&str, &str)]) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('{') {
        let Some((name, after)) = after.split_once('}') else {
            break;
        };
        let Some((_, value)) = names.iter().find(|(known, _)| *known == name) else {
            break;
        };
        if !before.is_empty() {
            parts.push(words(before));
        }
        parts.push(outside(value));
        rest = after;
    }
    if !rest.is_empty() {
        parts.push(words(rest));
    }
    parts
}

/// The sentence for `cake.jpg`, `your Cooking folder` or `cake.jpg in your
/// Cooking folder`.
fn about_place(place: &Place, app: &str, [file, folder, both]: [&'static str; 3]) -> Vec<Part> {
    let text = match &place.file {
        Some(_) if place.folder.is_empty() => file,
        Some(_) => both,
        None => folder,
    };
    let names = [
        ("app", app),
        ("file", place.file.as_deref().unwrap_or_default()),
        ("folder", place.folder.as_str()),
    ];
    sentence(text, &names)
}

/// The question for the person, as one sentence and what a yes means. `None`
/// for a right that has a sentence of its own in Inbox.
pub(crate) fn question(app: &str, right: &Right<'_>) -> Option<(Vec<Part>, &'static str)> {
    let ask = |text: &str| sentence(text, &[("app", app)]);
    let action = right.action;
    Some(match (right.about(), action) {
        (About::WhoIsMeant, _) => (
            ask(say!("rights.app_asks_whom_you_mean")),
            say!("server.the_app_learns_the_name_of_the_person_you"),
        ),
        (About::TellingItWasShown, _) => (
            ask(say!("rights.let_app_tell_senders_when_you_were_shown")),
            say!("server.without_this_they_hear_only_that_it_arrived"),
        ),
        (About::ItsOwnFolder, "read" | "write" | "delete") => (
            ask(say!("rights.let_app_keep_its_own_files")),
            say!("server.they_stay_in_a_folder_of_its_own_this_opens"),
        ),
        (About::OldFiles, "read") => (
            ask(say!("rights.let_app_read_and_keep_the_files_that_an_app")),
            crate::old_app_files::YOURS,
        ),
        (About::Place(place), "read") => (
            about_place(
                &place,
                app,
                [
                    say!("rights.let_app_open_file"),
                    say!("rights.let_app_open_your_folder_folder"),
                    say!("rights.let_app_open_file_in_your_folder_folder"),
                ],
            ),
            match place.file {
                Some(_) => say!("server.it_can_read_this_one_file_this_opens_nothing"),
                None => say!("server.it_can_see_and_read_what_is_there_this_opens"),
            },
        ),
        (About::Place(place), "write") => match place.file {
            Some(_) => (
                about_place(
                    &place,
                    app,
                    [
                        say!("rights.let_app_change_file"),
                        say!("rights.let_app_save_in_your_folder_folder"),
                        say!("rights.let_app_change_file_in_your_folder_folder"),
                    ],
                ),
                say!("server.it_can_change_this_one_file_this_opens"),
            ),
            None => (
                about_place(
                    &place,
                    app,
                    [say!("rights.let_app_save_in_your_folder_folder"); 3],
                ),
                say!("server.it_can_add_and_change_files_there_this_opens"),
            ),
        },
        (About::Place(place), "delete") => (
            about_place(
                &place,
                app,
                [
                    say!("rights.let_app_delete_in_file"),
                    say!("rights.let_app_delete_in_your_folder_folder"),
                    say!("rights.let_app_delete_in_file_in_your_folder_folder"),
                ],
            ),
            say!("server.it_can_delete_what_is_there_this_opens"),
        ),
        (About::AllFiles, "read") => (
            ask(say!("rights.let_app_open_all_your_files")),
            say!("server.that_is_everything_in_your_library"),
        ),
        (About::AllFiles, "write") => (
            ask(say!("rights.let_app_change_all_your_files")),
            say!("server.it_can_add_and_change_files_everywhere_in"),
        ),
        _ => return None,
    })
}

/// What an app that has this right does with it.
pub(crate) fn says(right: &Right<'_>) -> Vec<Part> {
    let plain = |text: &str| vec![words(text)];
    match (right.about(), right.action) {
        (About::ItsOwnFolder, _) => plain(say!("server.keeps_its_own_files")),
        (About::WhoIAm, _) => plain(say!("server.knows_your_public_identity")),
        (About::WritingAsMe, _) => plain(say!("server.sends_messages_to_your_contacts_as_you")),
        (About::ReadingMessages, _) => {
            plain(say!("server.reads_the_messages_that_your_contacts_send_to"))
        }
        (About::TellingItWasShown, _) => plain(say!(
            "server.tells_senders_when_you_were_shown_their_message"
        )),
        (About::WhoIsMeant, _) => plain(say!("server.asks_you_to_choose_a_contact")),
        (About::Talks, "read") => plain(say!("server.reads_your_conversations_with_assistant")),
        (About::Talks, _) => plain(say!("server.changes_your_conversations_with_assistant")),
        (About::Place(place), "read") => about_place(
            &place,
            "",
            [
                say!("rights.opens_file"),
                say!("rights.opens_your_folder_folder"),
                say!("rights.opens_file_in_your_folder_folder"),
            ],
        ),
        (About::Place(place), "write") => about_place(
            &place,
            "",
            [
                say!("rights.changes_file"),
                say!("rights.saves_in_your_folder_folder"),
                say!("rights.changes_file_in_your_folder_folder"),
            ],
        ),
        (About::Place(place), "delete") => about_place(
            &place,
            "",
            [
                say!("rights.deletes_in_file"),
                say!("rights.deletes_in_your_folder_folder"),
                say!("rights.deletes_in_file_in_your_folder_folder"),
            ],
        ),
        (About::AllFiles, "read") => plain(say!("server.opens_all_your_files")),
        (About::AllFiles, "write") => plain(say!("server.changes_all_your_files")),
        (_, action) => {
            let text = match action {
                "read" => say!("rights.reads_resource"),
                "write" => say!("rights.changes_resource"),
                "delete" => say!("rights.deletes_resource"),
                "buy" => say!("rights.buys_with_resource"),
                _ => say!("rights.uses_resource"),
            };
            sentence(text, &[("resource", right.resource)])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINE: &str = "0123456789abcdef";

    fn right<'a>(resource: &'a str, action: &'a str) -> Right<'a> {
        Right {
            resource,
            action,
            own_place: "",
            folder: MINE,
        }
    }

    fn text(parts: &[Part]) -> String {
        parts
            .iter()
            .map(|part| match part {
                Part::Words(text) => text.clone(),
                Part::Outside { name } => format!("<{name}>"),
            })
            .collect()
    }

    #[test]
    fn each_right_has_one_question_and_one_sentence() {
        for (place, action, asks, does) in [
            (
                "Cooking/*",
                "write",
                "Let <recipes> save in your <Cooking> folder?",
                "Saves in your <Cooking> folder.",
            ),
            (
                "Pictures/Cakes/*",
                "read",
                "Let <recipes> open your <Pictures/Cakes> folder?",
                "Opens your <Pictures/Cakes> folder.",
            ),
            (
                "Pictures/cake.jpg",
                "read",
                "Let <recipes> open <cake.jpg> in your <Pictures> folder?",
                "Opens <cake.jpg> in your <Pictures> folder.",
            ),
            (
                "list.txt",
                "write",
                "Let <recipes> change <list.txt>?",
                "Changes <list.txt>.",
            ),
            (
                "*",
                "read",
                "Let <recipes> open all your files?",
                "Opens all your files.",
            ),
        ] {
            let resource = format!("localhost://Users/{MINE}/{place}");
            let right = right(&resource, action);
            let (title, note) = question("recipes", &right).unwrap();
            assert_eq!(text(&title), asks);
            assert!(!note.is_empty());
            assert_eq!(text(&says(&right)), does);
        }
        let library = right("localhost://object/*", "write");
        assert_eq!(text(&says(&library)), "Changes all your files.");
    }

    /// A folder of somebody else, a hidden folder and a service are named by
    /// their address, never as something of this person's.
    #[test]
    fn what_home_does_not_know_is_named_by_its_address() {
        for resource in [
            "localhost://Users/fedcba9876543210/Cooking/*",
            "localhost://Users/0123456789abcdef0/Cooking/*",
            "localhost://Users/0123456789abcdef/.Trash/*",
            "elastos://acme/orders",
        ] {
            let right = right(resource, "read");
            assert_eq!(text(&says(&right)), format!("Reads <{resource}>."));
            assert!(question("recipes", &right).is_none(), "{resource}");
        }
    }

    #[test]
    fn an_apps_own_folder_is_nothing_of_the_persons() {
        let own = Right {
            own_place: "its own folder",
            ..right(
                "localhost://Users/0123456789abcdef/.AppData/recipes.x/*",
                "write",
            )
        };
        assert_eq!(text(&says(&own)), "Keeps its own files.");
        let (title, _) = question("recipes", &own).unwrap();
        assert_eq!(text(&title), "Let <recipes> keep its own files?");
        // Home's own question about 2.0.2 is another one, and says what to look at.
        let old = Right {
            own_place: crate::old_app_files::PLACE,
            ..right(
                "localhost://Users/0123456789abcdef/.AppData/recipes/*",
                "read",
            )
        };
        let (title, note) = question("recipes", &old).unwrap();
        assert!(text(&title).contains("version 2.0.2"), "{}", text(&title));
        assert_eq!(note, crate::old_app_files::YOURS);
    }
}
