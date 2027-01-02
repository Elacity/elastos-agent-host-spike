//! A readers' club: a shelf, a talk, a table of lent books and a small circle.
//!
//! `about.json` says what the club is. This program reads the addresses that
//! people write after `readers.club://`, and it keeps the rules. It is told the
//! name and the size of a thing, never what is in it.

use std::collections::BTreeMap;

use elastos_webspace::{export_webspace, Answer, Count, Thing, WebSpace, Who};

const SHELF_BYTES: u64 = 2 * 1024 * 1024;
const SHELF_THINGS: u32 = 20;
const MESSAGE_BYTES: u64 = 2000;
const LENT_BOOKS: u32 = 3;
const SHELF_ENDINGS: [&str; 7] = [".txt", ".md", ".pdf", ".png", ".jpg", ".jpeg", ".webp"];

#[derive(Default)]
struct Club;

impl WebSpace for Club {
    fn about(&self) -> &'static str {
        include_str!("../about.json")
    }

    /// `lent/Lenz` asks who has the book Lenz. The other addresses are as usual.
    fn name(&self, text: &str, _who: &Who) -> Answer {
        match text.strip_prefix("lent/") {
            Some(book) if !book.contains('=') && !book.ends_with(".json") => Answer::Named {
                place: "lent".into(),
                item: String::new(),
                only: BTreeMap::from([("book".into(), book.into())]),
            },
            _ => elastos_webspace::usual_name(self.about(), text),
        }
    }

    fn add(
        &self,
        place: &str,
        item: &str,
        thing: Thing,
        size: u64,
        _who: &Who,
        count: Count,
    ) -> Answer {
        let no = |why: &str| Answer::No { why: why.into() };
        let ending = item.to_lowercase();
        match place {
            "shelf" if thing == Thing::File && size > SHELF_BYTES => {
                no("This is larger than 2 MB.")
            }
            "shelf"
                if thing == Thing::File && !SHELF_ENDINGS.iter().any(|it| ending.ends_with(it)) =>
            {
                no("The shelf takes texts, pictures and PDF files.")
            }
            "shelf" if count.mine >= SHELF_THINGS => {
                no("You have 20 things on the shelf. Take one out first.")
            }
            "talk" | "circle/talk" if size > MESSAGE_BYTES => no("This message is too long."),
            "lent" if count.mine >= LENT_BOOKS => {
                no("You have three books already. Bring one back first.")
            }
            _ => Answer::Yes,
        }
    }
}

export_webspace!(Club);

#[cfg(test)]
mod tests {
    use super::*;

    fn who() -> Who {
        Who {
            member: "m".into(),
            name: "Ana".into(),
        }
    }

    fn add(place: &str, item: &str, thing: Thing, size: u64, mine: u32) -> bool {
        let count = Count {
            mine,
            all: mine,
            seconds_since_mine: None,
        };
        Club.add(place, item, thing, size, &who(), count) == Answer::Yes
    }

    #[test]
    fn the_rules_are_the_ones_that_about_json_tells() {
        assert!(add("shelf", "Lenz.TXT", Thing::File, SHELF_BYTES, 19));
        assert!(!add("shelf", "Lenz.txt", Thing::File, SHELF_BYTES + 1, 0));
        assert!(!add("shelf", "Lenz.exe", Thing::File, 1, 0));
        assert!(!add("shelf", "Lenz.txt", Thing::File, 1, 20));
        assert!(add("shelf", "Poems", Thing::Folder, 0, 0));
        assert!(add("talk", "", Thing::Message, 2000, 500));
        assert!(!add("talk", "", Thing::Message, 2001, 0));
        assert!(add("lent", "", Thing::Row, 40, 2));
        assert!(!add("lent", "", Thing::Row, 40, 3));
    }

    #[test]
    fn a_book_can_be_asked_for_by_its_name() {
        let Answer::Named { place, only, .. } = Club.name("lent/Lenz", &who()) else {
            panic!("no name");
        };
        assert_eq!((place.as_str(), only["book"].as_str()), ("lent", "Lenz"));
        let Answer::Named { item, .. } = Club.name("lent/000001 Ana.json", &who()) else {
            panic!("no name");
        };
        assert_eq!(item, "000001 Ana.json");
    }
}
