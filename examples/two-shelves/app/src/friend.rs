//! The friend: what travels between the two computers, and what is kept here.

use serde::{Deserialize, Serialize};

use crate::shelf::{check_all, OpenBook};

/// Every message of this app begins with this, so another app's message is seen
/// as one and left alone.
const FAMILY: &str = "two-shelves/message@";
const FORMAT: &str = "two-shelves/message@1";
const KEPT: &str = "two-shelves/friend@1";
/// The most that one message to a person holds.
pub const MOST_MESSAGE: usize = 32 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Letter {
    /// The sender's open books, all of them.
    Shelf(Vec<OpenBook>),
    /// The sender asks that their shelf is forgotten.
    TakenBack,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sent {
    format: String,
    /// None: the shelf is taken back.
    #[serde(skip_serializing_if = "Option::is_none")]
    books: Option<Vec<OpenBook>>,
}

impl Letter {
    pub fn write(self) -> Result<String, String> {
        let books = match self {
            Self::Shelf(books) => Some(books),
            Self::TakenBack => None,
        };
        let sent = Sent {
            format: FORMAT.into(),
            books,
        };
        let text = serde_json::to_string(&sent).map_err(|error| error.to_string())?;
        if text.len() > MOST_MESSAGE {
            return Err("your open books are too many for one message; make some private".into());
        }
        Ok(text)
    }

    /// None: the message is not one of this app.
    pub fn read(text: &str) -> Option<Result<Self, String>> {
        #[derive(Deserialize)]
        struct First {
            format: String,
        }
        let first: First = serde_json::from_str(text).ok()?;
        if !first.format.starts_with(FAMILY) {
            return None;
        }
        Some(Self::read_own(text, &first.format))
    }

    fn read_own(text: &str, format: &str) -> Result<Self, String> {
        if format != FORMAT {
            return Err("it comes from another version of this app".into());
        }
        let sent: Sent = serde_json::from_str(text).map_err(|_| "it could not be read")?;
        let Some(books) = sent.books else {
            return Ok(Self::TakenBack);
        };
        check_all(&books)?;
        Ok(Self::Shelf(books))
    }
}

/// The one friend, as this computer keeps them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Friend {
    pub id: String,
    /// Their open books, once they came.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub books: Option<Vec<OpenBook>>,
    /// Whether your shelf went to them and was not taken back.
    #[serde(default)]
    pub has_mine: bool,
}

impl Friend {
    pub fn new(id: &str) -> Self {
        Self {
            id: id.into(),
            books: None,
            has_mine: false,
        }
    }

    /// The end of the ID, enough to tell two friends apart on a screen.
    pub fn short(&self) -> String {
        short(&self.id)
    }
}

pub fn short(id: &str) -> String {
    let letters: Vec<char> = id
        .chars()
        .filter(|letter| letter.is_ascii_alphanumeric())
        .collect();
    letters[letters.len().saturating_sub(6)..].iter().collect()
}

/// Whether this can be a person's ID, as the People app shows it.
pub fn is_id(text: &str) -> bool {
    let rest = text.strip_prefix("did:").unwrap_or_default();
    let known = |letter: char| letter.is_ascii_alphanumeric() || ":._-%".contains(letter);
    text.len() <= 240 && rest.contains(':') && !rest.ends_with(':') && rest.chars().all(known)
}

/// The switch, the friend and the helper's permission, in a file of their own.
/// All of it is off and empty when there is no such file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Kept {
    pub compare: bool,
    pub helper: bool,
    pub friend: Option<Friend>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeptFile {
    format: String,
    #[serde(default)]
    compare: bool,
    #[serde(default)]
    helper: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    friend: Option<Friend>,
}

impl Kept {
    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        let file: KeptFile =
            serde_json::from_slice(bytes).map_err(|_| "it is not a file of this app")?;
        if file.format != KEPT {
            return Err("it is a file of another version of this app".into());
        }
        if let Some(friend) = &file.friend {
            if !is_id(&friend.id) {
                return Err("it names a friend without an ID".into());
            }
            check_all(friend.books.as_deref().unwrap_or_default())?;
        }
        Ok(Self {
            compare: file.compare,
            helper: file.helper,
            friend: file.friend,
        })
    }

    pub fn write(&self) -> Result<String, String> {
        let Self {
            compare,
            helper,
            friend,
        } = self.clone();
        let file = KeptFile {
            format: KEPT.into(),
            compare,
            helper,
            friend,
        };
        serde_json::to_string(&file).map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shelf::Shelf;

    #[test]
    fn a_message_holds_the_open_books_and_no_trace_of_the_private_ones() {
        let shelf = Shelf::read(include_bytes!("../samples/mine.json")).unwrap();
        let text = Letter::Shelf(shelf.open_books()).write().unwrap();
        assert!(
            !text.contains("How to Leave a Job") && !text.contains("open"),
            "{text}"
        );
        assert_eq!(
            Letter::read(&text),
            Some(Ok(Letter::Shelf(shelf.open_books())))
        );
        let back = Letter::TakenBack.write().unwrap();
        assert_eq!(Letter::read(&back), Some(Ok(Letter::TakenBack)));
    }

    #[test]
    fn a_message_of_another_app_is_left_alone_and_a_bad_one_of_this_app_is_refused() {
        for text in ["hello", "{}", r#"{"format":"chess/move@1"}"#, "[1]"] {
            assert_eq!(Letter::read(text), None, "{text}");
        }
        let many = vec![
            OpenBook {
                title: "T".into(),
                ..Default::default()
            };
            201
        ];
        let many = serde_json::to_string(&many).unwrap();
        for text in [
            r#"{"format":"two-shelves/message@2","books":[]}"#.to_string(),
            r#"{"format":"two-shelves/message@1","books":[{"title":""}]}"#.into(),
            r#"{"format":"two-shelves/message@1","books":[{"title":"a\u0007b"}]}"#.into(),
            r#"{"format":"two-shelves/message@1","books":[],"run":"this"}"#.into(),
            format!(r#"{{"format":"two-shelves/message@1","books":{many}}}"#),
        ] {
            assert!(matches!(Letter::read(&text), Some(Err(_))), "{text:.80}");
        }
    }

    #[test]
    fn a_shelf_that_is_too_long_for_a_message_is_not_cut_but_refused() {
        let book = OpenBook {
            title: "T".repeat(160),
            author: "A".repeat(100),
            ..Default::default()
        };
        assert!(Letter::Shelf(vec![book.clone(); 100]).write().is_ok());
        assert!(Letter::Shelf(vec![book; 130]).write().is_err());
    }

    #[test]
    fn everything_is_off_until_a_file_says_otherwise() {
        assert_eq!(
            Kept::default(),
            Kept {
                compare: false,
                helper: false,
                friend: None
            }
        );
        let quiet = Kept::read(br#"{"format":"two-shelves/friend@1"}"#).unwrap();
        assert_eq!(quiet, Kept::default());
        let friend = Friend {
            id: "did:key:z6MkhaXg".into(),
            books: Some(vec![]),
            has_mine: true,
        };
        let kept = Kept {
            compare: true,
            helper: true,
            friend: Some(friend),
        };
        assert_eq!(Kept::read(kept.write().unwrap().as_bytes()), Ok(kept));
        assert!(
            Kept::read(br#"{"format":"two-shelves/friend@1","friend":{"id":"Tomas"}}"#).is_err()
        );
    }

    #[test]
    fn an_id_is_told_from_a_name() {
        assert!(is_id(
            "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK"
        ));
        for text in [
            "",
            "Tomas",
            "did:",
            "did:key:",
            "did:key",
            "did:key:a b",
            "https://a.b",
        ] {
            assert!(!is_id(text), "{text}");
        }
        assert_eq!(short("did:key:z6MkhaXgta2doK"), "ta2doK");
    }
}
