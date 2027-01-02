//! What Home asks a WebSpace's program, and what it can answer.
//!
//! The program is told names, sizes and counts. It is never given a file, a
//! message or a row. It says which place a text names, and yes or no to what a
//! member wants to do. Home checks the member's key before and after that, so a
//! yes gives nobody more than their key does.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{About, Kind};

/// Largest answer that Home reads.
const MAX_ANSWER_BYTES: usize = 16 * 1024;

/// What a member's key allows in the places it names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum May {
    Read,
    /// Put something in.
    Add,
    /// Take out what somebody else put in.
    Remove,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Thing {
    File,
    Folder,
    Message,
    Row,
}

/// The member who asks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Who {
    /// The same for this member every time, and another one in each WebSpace.
    pub member: String,
    /// The name on their key.
    pub name: String,
}

/// How much is in the place already.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Count {
    /// Things that this member put in.
    pub mine: u32,
    pub all: u32,
    /// Since this member put something in here.
    pub seconds_since_mine: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    /// Which place is meant by `text`, the part after `name://`?
    Name { text: String, who: Who },
    /// May this member put this in?
    Add {
        place: String,
        /// Empty for a message and a row, which get their name from Home.
        item: String,
        thing: Thing,
        size: u64,
        who: Who,
        count: Count,
    },
    /// May this member take out what somebody else put in? Home asks only when
    /// their key allows it. Taking out one's own thing is never asked.
    TakeOut {
        place: String,
        /// Empty for a message and a row, as when they were put in.
        item: String,
        who: Who,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Answer {
    /// The text names this place, or a thing in it, or only some of its rows.
    /// An empty `place` is the WebSpace itself.
    Named {
        place: String,
        #[serde(default)]
        item: String,
        /// Column and value, for a table.
        #[serde(default)]
        only: BTreeMap<String, String>,
    },
    Yes,
    No {
        why: String,
    },
}

impl Answer {
    /// Home's side: what a program said, or what is wrong with it.
    pub fn read(said: &[u8]) -> Result<Self, &'static str> {
        if said.len() > MAX_ANSWER_BYTES {
            return Err("said too much");
        }
        serde_json::from_slice(said).map_err(|_| "gave an answer that means nothing")
    }
}

/// A WebSpace. Each question comes to a fresh program, so it remembers nothing.
pub trait WebSpace: Default {
    /// The description, as `about.json` has it.
    fn about(&self) -> &'static str;

    /// Which place a text names. As it is, a text names a place and a thing in
    /// it by the names of the description, and `table/column=value` names the
    /// rows with that value.
    fn name(&self, text: &str, _who: &Who) -> Answer {
        usual_name(self.about(), text)
    }

    /// Whether a member may put something in.
    fn add(
        &self,
        _place: &str,
        _item: &str,
        _thing: Thing,
        _size: u64,
        _who: &Who,
        _count: Count,
    ) -> Answer {
        Answer::Yes
    }

    /// Whether a member may take out what somebody else put in.
    fn take_out(&self, _place: &str, _item: &str, _who: &Who) -> Answer {
        Answer::Yes
    }
}

/// What a text names by the names in the description `about`.
pub fn usual_name(about: &str, text: &str) -> Answer {
    let about = match About::read(about.as_bytes()) {
        Ok(about) => about,
        Err(why) => return Answer::No { why },
    };
    let named = |place: &str, item: &str, only| Answer::Named {
        place: place.to_string(),
        item: item.to_string(),
        only,
    };
    if text.is_empty() {
        return named("", "", BTreeMap::new());
    }
    let Some((place, rest)) = about.split(text) else {
        return Answer::No {
            why: "There is no such place here.".into(),
        };
    };
    let address = text[..text.len() - rest.len()].trim_end_matches('/');
    if let (Kind::Table, Some((column, value))) = (place.kind, rest.split_once('=')) {
        let only = BTreeMap::from([(column.to_string(), value.to_string())]);
        return named(address, "", only);
    }
    named(address, rest, BTreeMap::new())
}

/// The program's side of one question. [`export_webspace!`](crate::export_webspace)
/// calls it.
pub fn answer<S: WebSpace>(question: &[u8]) -> Vec<u8> {
    let space = S::default();
    let answer = match serde_json::from_slice(question) {
        Ok(Ask::Name { text, who }) => space.name(&text, &who),
        Ok(Ask::Add {
            place,
            item,
            thing,
            size,
            who,
            count,
        }) => space.add(&place, &item, thing, size, &who, count),
        Ok(Ask::TakeOut { place, item, who }) => space.take_out(&place, &item, &who),
        // A newer Home can ask something that this program does not know.
        Err(_) => Answer::No {
            why: "This WebSpace does not know that question.".into(),
        },
    };
    serde_json::to_vec(&answer).unwrap_or_default()
}

/// Make `$space` the program of this WebSpace: a WebAssembly module that imports
/// nothing. `$space` has [`WebSpace`] and `Default`.
#[macro_export]
macro_rules! export_webspace {
    ($space:ty) => {
        /// Room for a question, `len` bytes.
        #[no_mangle]
        pub extern "C" fn alloc(len: u32) -> *mut u8 {
            Box::leak(vec![0; len as usize].into_boxed_slice()).as_mut_ptr()
        }

        /// Called once with the question in place. The result holds the address
        /// of the answer in its high half and its length in its low half.
        ///
        /// # Safety
        /// `question` comes from `alloc(len)`.
        #[no_mangle]
        pub unsafe extern "C" fn run(question: *const u8, len: u32) -> u64 {
            let question = std::slice::from_raw_parts(question, len as usize);
            let answer = $crate::answer::<$space>(question).leak();
            (answer.as_ptr() as u64) << 32 | answer.len() as u64
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Club;

    impl WebSpace for Club {
        fn about(&self) -> &'static str {
            r#"{"schema":"elastos.webspace/v1","name":"readers.club","title":"Club","places":[
                {"name":"shelf","kind":"folder","title":"Shelf"},
                {"name":"lent","kind":"table","title":"Lent",
                 "columns":[{"name":"book","kind":"text"}]}]}"#
        }
        fn add(&self, _: &str, _: &str, _: Thing, size: u64, _: &Who, _: Count) -> Answer {
            match size {
                0..=9 => Answer::Yes,
                _ => Answer::No { why: "big".into() },
            }
        }
    }

    fn who() -> Who {
        Who {
            member: "m1".into(),
            name: "Ana".into(),
        }
    }

    fn asked(ask: &Ask) -> Answer {
        Answer::read(&answer::<Club>(&serde_json::to_vec(ask).unwrap())).unwrap()
    }

    fn named(text: &str) -> Answer {
        asked(&Ask::Name {
            text: text.into(),
            who: who(),
        })
    }

    #[test]
    fn a_text_names_a_place_a_thing_or_some_rows() {
        let is = |place: &str, item: &str, only: &[(&str, &str)]| Answer::Named {
            place: place.into(),
            item: item.into(),
            only: only
                .iter()
                .map(|(column, value)| (column.to_string(), value.to_string()))
                .collect(),
        };
        assert_eq!(named(""), is("", "", &[]));
        assert_eq!(named("shelf"), is("shelf", "", &[]));
        assert_eq!(named("shelf/P/a=b.txt"), is("shelf", "P/a=b.txt", &[]));
        assert_eq!(named("lent/book=Lenz"), is("lent", "", &[("book", "Lenz")]));
        assert!(matches!(named("cellar"), Answer::No { .. }));
    }

    #[test]
    fn a_rule_says_yes_or_no_and_an_unknown_question_gets_a_no() {
        let add = |size| {
            asked(&Ask::Add {
                place: "shelf".into(),
                item: "a.txt".into(),
                thing: Thing::File,
                size,
                who: who(),
                count: Count::default(),
            })
        };
        assert_eq!(add(9), Answer::Yes);
        assert_eq!(add(10), Answer::No { why: "big".into() });
        let unknown = answer::<Club>(br#"{"dance":{}}"#);
        assert!(matches!(Answer::read(&unknown), Ok(Answer::No { .. })));
        assert!(Answer::read(b"\"maybe\"").is_err());
        let long = Answer::No {
            why: "x".repeat(MAX_ANSWER_BYTES),
        };
        let long = serde_json::to_vec(&long).unwrap();
        assert_eq!(Answer::read(&long), Err("said too much"));
    }
}
