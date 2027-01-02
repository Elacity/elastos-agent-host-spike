//! Common Threads, a module of its own maker. It gets two lists of books and
//! gives back the links between them, each with its reasons.
//!
//! It imports nothing: it has no files, no clock and no way to call Home or
//! anybody else. Each call starts with fresh memory, so it keeps nothing. It is
//! not told whose lists they are.
//!
//! ```text
//! in   {"format":"common-threads/in@1","mine":[book, ..],"theirs":[book, ..]}
//! book {"id","title", and if known "author","subjects":[..],"place","year","mentions":[titles]}
//! out  {"format":"common-threads/out@1","links":[{"mine":id,"theirs":id,"kind","strength":1..100,"because":[..]}]}
//! no   {"format":"common-threads/out@1","refused":"why"}
//! ```
//!
//! The strongest links come first, and the same lists always give the same bytes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const FORMAT_IN: &str = "common-threads/in@1";
pub const FORMAT_OUT: &str = "common-threads/out@1";
/// More links than this help nobody.
pub const MOST_LINKS: usize = 24;
/// The most books in one list.
pub const MOST_BOOKS: usize = 200;
/// A link that has only weaker reasons than this is left out.
const WEAKEST: u32 = 20;

#[derive(Deserialize)]
struct Book {
    id: String,
    title: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    subjects: Vec<String>,
    #[serde(default)]
    place: Option<String>,
    #[serde(default)]
    year: Option<i32>,
    #[serde(default)]
    mentions: Vec<String>,
}

#[derive(Deserialize)]
struct Lists {
    format: String,
    mine: Vec<Book>,
    theirs: Vec<Book>,
}

#[derive(Serialize)]
struct Link<'a> {
    mine: &'a str,
    theirs: &'a str,
    kind: &'static str,
    strength: u32,
    because: Vec<String>,
}

#[derive(Serialize)]
struct Answer<'a> {
    format: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    links: Option<Vec<Link<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refused: Option<&'a str>,
}

/// The number of a text. Equal texts have equal numbers, so that comparing two
/// books costs little.
type Name = usize;

#[derive(Default)]
struct Names(BTreeMap<String, Name>);

impl Names {
    /// "The Salt-Road" and "the salt road" are the same. None for a text without
    /// a letter or a digit: two books of unknown authors are not of one author.
    fn of(&mut self, text: &str) -> Option<Name> {
        let words = text.split(|letter: char| !letter.is_alphanumeric());
        let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
        let text = words.join(" ").to_lowercase();
        let next = self.0.len();
        (!text.is_empty()).then(|| *self.0.entry(text).or_insert(next))
    }
}

/// A book with its names as numbers.
struct Card<'a> {
    book: &'a Book,
    title: Option<Name>,
    author: Option<Name>,
    place: Option<Name>,
    /// Each subject once, with the word of this book for it.
    subjects: BTreeMap<Name, &'a str>,
    mentions: Vec<Name>,
}

fn cards<'a>(books: &'a [Book], names: &mut Names) -> Vec<Card<'a>> {
    let mut made = Vec::with_capacity(books.len());
    for book in books {
        let mut subjects = BTreeMap::new();
        for word in &book.subjects {
            if let Some(name) = names.of(word) {
                subjects.entry(name).or_insert(word.as_str());
            }
        }
        made.push(Card {
            book,
            title: names.of(&book.title),
            author: names.of(&book.author),
            place: book.place.as_deref().and_then(|place| names.of(place)),
            subjects,
            mentions: book.mentions.iter().filter_map(|it| names.of(it)).collect(),
        });
    }
    made
}

/// "salt", "salt and trade", "salt, trade and ships".
fn listed(words: &[&str]) -> String {
    match words {
        [] => String::new(),
        [one] => (*one).to_string(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// Why these two books belong together, the strongest reason first. None when
/// there is not enough to say. `held` says how many books have each subject.
fn link<'a>(mine: &Card<'a>, theirs: &Card<'a>, held: &BTreeMap<Name, u32>) -> Option<Link<'a>> {
    let same = |left: Option<Name>, right| left.is_some() && left == right;
    let same_author = same(mine.author, theirs.author);
    // The strength, the kind and the words of each reason.
    let mut reasons: Vec<(u32, &'static str, String)> = Vec::new();
    if same_author && same(mine.title, theirs.title) {
        reasons.push((100, "same-book", "This book is on both shelves.".into()));
    } else {
        for (one, other) in [(mine, theirs), (theirs, mine)] {
            if other
                .title
                .is_some_and(|title| one.mentions.contains(&title))
            {
                let (one, other) = (&one.book.title, &other.book.title);
                reasons.push((
                    60,
                    "mention",
                    format!("“{one}” names “{other}” in its pages."),
                ));
            }
        }
        if same_author {
            reasons.push((
                50,
                "same-author",
                format!("Both are by {}.", mine.book.author),
            ));
        }
        let both = mine
            .subjects
            .iter()
            .filter(|(name, _)| theirs.subjects.contains_key(name));
        let both: Vec<(&Name, &&str)> = both.collect();
        if !both.is_empty() {
            // A subject that many books have says little about two of them.
            let holders = |name: &Name| held.get(name).copied().unwrap_or(2).max(2);
            let strength: u32 = both.iter().map(|(name, _)| 30 / (holders(name) - 1)).sum();
            let words: Vec<&str> = both.iter().map(|(_, word)| **word).collect();
            let rare = both.iter().filter(|(name, _)| holders(name) == 2);
            let rare: Vec<&str> = rare.map(|(_, word)| **word).collect();
            let mut said = format!("Both are about {}.", listed(&words));
            if rare.len() == words.len() {
                said += " No other book on the two shelves is.";
            } else if !rare.is_empty() {
                said += &format!(
                    " No other book on the two shelves is about {}.",
                    listed(&rare)
                );
            }
            reasons.push((strength.min(45), "same-subject", said));
        }
        if let (true, Some(place)) = (same(mine.place, theirs.place), &mine.book.place) {
            reasons.push((25, "same-place", format!("Both take place in {place}.")));
        }
        if let (false, Some(one), Some(other)) =
            (reasons.is_empty(), mine.book.year, theirs.book.year)
        {
            if one.abs_diff(other) <= 5 {
                let years = if one == other {
                    format!("in {one}")
                } else {
                    format!("in {one} and {other}")
                };
                reasons.push((
                    5,
                    "same-time",
                    format!("They came out close together, {years}."),
                ));
            }
        }
    }
    // The sort keeps the order of equals, so the answer is always the same.
    reasons.sort_by_key(|(strength, _, _)| std::cmp::Reverse(*strength));
    let strength = reasons
        .iter()
        .map(|(strength, _, _)| strength)
        .sum::<u32>()
        .min(100);
    let (_, kind, _) = reasons.first().filter(|_| strength >= WEAKEST)?;
    Some(Link {
        mine: &mine.book.id,
        theirs: &theirs.book.id,
        kind,
        strength,
        because: reasons.into_iter().map(|(_, _, words)| words).collect(),
    })
}

fn find(lists: &Lists) -> Vec<Link<'_>> {
    let mut names = Names::default();
    let (mine, theirs) = (
        cards(&lists.mine, &mut names),
        cards(&lists.theirs, &mut names),
    );
    let mut held = BTreeMap::new();
    for name in mine
        .iter()
        .chain(&theirs)
        .flat_map(|card| card.subjects.keys())
    {
        *held.entry(*name).or_insert(0u32) += 1;
    }
    let mut links = Vec::new();
    for one in &mine {
        links.extend(theirs.iter().filter_map(|other| link(one, other, &held)));
    }
    links.sort_by_key(|link| std::cmp::Reverse(link.strength));
    links.truncate(MOST_LINKS);
    links
}

/// The whole module: bytes in, bytes out.
pub fn answer(input: &[u8]) -> Vec<u8> {
    let refuse = |why| Answer {
        format: FORMAT_OUT,
        links: None,
        refused: Some(why),
    };
    let lists: Result<Lists, _> = serde_json::from_slice(input);
    let answer = match &lists {
        Err(_) => refuse("this is not two lists of books"),
        Ok(lists) if lists.format != FORMAT_IN => refuse("this is another format"),
        Ok(lists) if lists.mine.len().max(lists.theirs.len()) > MOST_BOOKS => {
            refuse("a list has more than 200 books")
        }
        Ok(lists) => Answer {
            format: FORMAT_OUT,
            links: Some(find(lists)),
            refused: None,
        },
    };
    serde_json::to_vec(&answer).unwrap_or_default()
}

/// How ElastOS calls a part: room for the input, then the input in place. The
/// result holds the answer's address in its high half and its length in its low half.
#[cfg(target_arch = "wasm32")]
mod door {
    #[no_mangle]
    pub extern "C" fn alloc(len: u32) -> *mut u8 {
        Box::leak(vec![0; len as usize].into_boxed_slice()).as_mut_ptr()
    }

    /// # Safety
    /// `input` comes from `alloc(len)`.
    #[no_mangle]
    pub unsafe extern "C" fn run(input: *const u8, len: u32) -> u64 {
        let answer = super::answer(std::slice::from_raw_parts(input, len as usize)).leak();
        (answer.as_ptr() as u64) << 32 | answer.len() as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn ask(mine: Value, theirs: Value) -> Value {
        let input = json!({"format": FORMAT_IN, "mine": mine, "theirs": theirs});
        serde_json::from_slice(&answer(input.to_string().as_bytes())).unwrap()
    }

    fn book(id: &str, title: &str, author: &str, subjects: &[&str]) -> Value {
        json!({"id": id, "title": title, "author": author, "subjects": subjects})
    }

    #[test]
    fn a_book_on_both_shelves_is_one_link_and_the_way_it_is_written_does_not_matter() {
        let said = ask(
            json!([book("1", "The Salt Road", "Ines Okafor", &["salt"])]),
            json!([book("9", "the SALT-road", "Ines  Okafor", &["salt"])]),
        );
        let link = json!({"mine": "1", "theirs": "9", "kind": "same-book", "strength": 100,
            "because": ["This book is on both shelves."]});
        assert_eq!(said, json!({"format": FORMAT_OUT, "links": [link]}));
    }

    #[test]
    fn a_link_names_all_its_reasons_and_the_strongest_gives_the_kind() {
        let mut one = book("1", "The Salt Road", "Ines Okafor", &["salt", "Trade"]);
        let mut other = book("2", "Harbour Sums", "Ines Okafor", &["trade", "salt"]);
        (one["place"], one["year"]) = (json!("Port Amity"), json!(1931));
        (other["place"], other["year"]) = (json!("port amity"), json!(1934));
        other["mentions"] = json!(["The salt road"]);
        let said = ask(json!([one]), json!([other]));
        let link = &said["links"][0];
        assert_eq!(link["kind"], "mention");
        assert_eq!(
            link["because"],
            json!([
                "“Harbour Sums” names “The Salt Road” in its pages.",
                "Both are by Ines Okafor.",
                "Both are about salt and Trade. No other book on the two shelves is.",
                "Both take place in Port Amity.",
                "They came out close together, in 1931 and 1934."
            ])
        );
    }

    #[test]
    fn a_rare_subject_is_named_beside_a_common_one() {
        let one = book("1", "One", "Ada", &["sea", "salt"]);
        let theirs = json!([
            book("2", "Two", "Ben", &["salt", "sea"]),
            book("3", "Three", "Cy", &["sea"])
        ]);
        let said = ask(json!([one]), theirs);
        let words = "Both are about sea and salt. No other book on the two shelves is about salt.";
        assert_eq!(
            said["links"],
            json!([{"mine": "1", "theirs": "2", "kind": "same-subject", "strength": 45, "because": [words]}])
        );
    }

    #[test]
    fn a_subject_that_every_book_has_links_nothing() {
        let shelf = |from: u32| {
            let books = (from..from + 4).map(|n| {
                book(
                    &n.to_string(),
                    &format!("Book {n}"),
                    &format!("Writer {n}"),
                    &["life"],
                )
            });
            books.collect::<Vec<_>>()
        };
        assert_eq!(ask(json!(shelf(0)), json!(shelf(10)))["links"], json!([]));
    }

    #[test]
    fn what_is_not_known_is_never_a_reason() {
        let said = ask(
            json!([book("1", "One", "", &[""])]),
            json!([book("2", "Two", "?", &["-"])]),
        );
        assert_eq!(said["links"], json!([]));
    }

    #[test]
    fn the_strongest_links_come_first_and_there_are_at_most_24() {
        let many = |start: u32| {
            (start..start + 40).map(|n| book(&n.to_string(), &format!("T{n}"), "One Writer", &[]))
        };
        let mut mine: Vec<_> = many(0).collect();
        mine.push(book("same", "T100", "One Writer", &[]));
        let theirs: Vec<_> = many(100).collect();
        let said = ask(json!(mine), json!(theirs));
        let links = said["links"].as_array().unwrap();
        assert_eq!(links.len(), MOST_LINKS);
        assert_eq!(
            (&links[0]["mine"], &links[0]["kind"]),
            (&json!("same"), &json!("same-book"))
        );
        assert_eq!(
            said,
            ask(json!(mine), json!(theirs)),
            "the same lists give the same answer"
        );
    }

    #[test]
    fn anything_else_is_refused_in_words() {
        let refused = |input: &str| {
            let said: Value = serde_json::from_slice(&answer(input.as_bytes())).unwrap();
            assert!(said.get("links").is_none(), "{said}");
            said["refused"].as_str().unwrap().to_string()
        };
        assert_eq!(refused("hello"), "this is not two lists of books");
        assert_eq!(
            refused(r#"{"format":"other@1","mine":[],"theirs":[]}"#),
            "this is another format"
        );
        let books: Vec<_> = (0..=MOST_BOOKS)
            .map(|n| book(&n.to_string(), "T", "A", &[]))
            .collect();
        let long = json!({"format": FORMAT_IN, "mine": books, "theirs": []});
        assert_eq!(refused(&long.to_string()), "a list has more than 200 books");
    }
}
