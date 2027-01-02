//! Books, and the file that the owner's shelf is kept in.

use serde::{Deserialize, Serialize};

pub const FORMAT: &str = "two-shelves/shelf@1";
/// The most books on a shelf. The module takes no more.
pub const MOST_BOOKS: usize = 200;
/// The largest file this app reads or writes. The helper reads as much.
pub const MOST_BYTES: usize = 128 * 1024;
const MOST_WORDS: usize = 6;

fn nothing<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// What another person, the module and the helper may see of a book. It has no
/// field that says how many books are private, or that there are any.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenBook {
    pub title: String,
    #[serde(default, skip_serializing_if = "nothing")]
    pub author: String,
    #[serde(default, skip_serializing_if = "nothing")]
    pub subjects: Vec<String>,
    #[serde(default, skip_serializing_if = "nothing")]
    pub place: Option<String>,
    #[serde(default, skip_serializing_if = "nothing")]
    pub year: Option<i32>,
    /// Titles of other books that this one names.
    #[serde(default, skip_serializing_if = "nothing")]
    pub mentions: Vec<String>,
}

/// A book of the owner, as the file has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedBook {
    title: String,
    #[serde(default, skip_serializing_if = "nothing")]
    author: String,
    #[serde(default, skip_serializing_if = "nothing")]
    subjects: Vec<String>,
    #[serde(default, skip_serializing_if = "nothing")]
    place: Option<String>,
    #[serde(default, skip_serializing_if = "nothing")]
    year: Option<i32>,
    #[serde(default, skip_serializing_if = "nothing")]
    mentions: Vec<String>,
    /// Whether a friend may see it. A book without a word about it is private.
    #[serde(default)]
    open: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Book {
    pub about: OpenBook,
    pub open: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shelf {
    pub books: Vec<Book>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    format: String,
    books: Vec<SavedBook>,
}

/// A text from a file or from another person that this app shows and passes on.
/// It is short, has no control characters, and none that turn the reading
/// direction around, which could make one text look like another.
pub fn is_plain(text: &str, most: usize) -> bool {
    let turns = |letter| matches!(letter, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    text.len() <= most
        && !text
            .chars()
            .any(|letter| letter.is_control() || turns(letter))
}

/// Whether a book is one that this app takes, whoever wrote it.
pub fn check(book: &OpenBook) -> Result<(), String> {
    let words = |list: &[String], most| {
        list.len() <= MOST_WORDS
            && list
                .iter()
                .all(|word| !word.is_empty() && is_plain(word, most))
    };
    let place = book.place.as_deref().unwrap_or("none");
    if book.title.trim().is_empty() || !is_plain(&book.title, 160) {
        return Err("a book needs a title of at most 160 letters".into());
    }
    let fits = is_plain(&book.author, 100)
        && words(&book.subjects, 40)
        && words(&book.mentions, 160)
        && !place.is_empty()
        && is_plain(place, 60)
        && book.year.is_none_or(|year| (-3000..=3000).contains(&year));
    fits.then_some(())
        .ok_or_else(|| "one of the books has more in it than fits".into())
}

pub fn check_all(books: &[OpenBook]) -> Result<(), String> {
    if books.len() > MOST_BOOKS {
        return Err(format!("a shelf holds at most {MOST_BOOKS} books"));
    }
    books.iter().try_for_each(check)
}

impl Shelf {
    /// The shelf in a file. A file that is anything else is refused, and the app
    /// then never writes over it.
    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        let saved: Saved =
            serde_json::from_slice(bytes).map_err(|_| "it is not a shelf of this app")?;
        if saved.format != FORMAT {
            return Err("it is a shelf of another version of this app".into());
        }
        let mut books = Vec::with_capacity(saved.books.len());
        for SavedBook {
            title,
            author,
            subjects,
            place,
            year,
            mentions,
            open,
        } in saved.books
        {
            books.push(Book {
                about: OpenBook {
                    title,
                    author,
                    subjects,
                    place,
                    year,
                    mentions,
                },
                open,
            });
        }
        let shelf = Self { books };
        check_all(
            &shelf
                .books
                .iter()
                .map(|book| book.about.clone())
                .collect::<Vec<_>>(),
        )?;
        Ok(shelf)
    }

    /// One book on each line, so that a person can read the file too.
    pub fn write(&self) -> Result<String, String> {
        let mut lines = Vec::with_capacity(self.books.len());
        for Book { about, open } in self.books.clone() {
            let OpenBook {
                title,
                author,
                subjects,
                place,
                year,
                mentions,
            } = about;
            let saved = SavedBook {
                title,
                author,
                subjects,
                place,
                year,
                mentions,
                open,
            };
            lines.push(serde_json::to_string(&saved).map_err(|error| error.to_string())?);
        }
        let text = format!(
            "{{\"format\":\"{FORMAT}\",\"books\":[\n{}\n]}}\n",
            lines.join(",\n")
        );
        if text.len() > MOST_BYTES {
            return Err("the shelf is full".into());
        }
        Ok(text)
    }

    /// What leaves this computer when the owner says so, and nothing else.
    pub fn open_books(&self) -> Vec<OpenBook> {
        let open = self.books.iter().filter(|book| book.open);
        open.map(|book| book.about.clone()).collect()
    }

    /// Put a book on the shelf, private: "title; author; subjects; year; place".
    /// Only the title is needed.
    pub fn add(&mut self, typed: &str) -> Result<String, String> {
        let mut parts = typed.split(';').map(str::trim);
        let mut next = || parts.next().unwrap_or_default().to_string();
        let (title, author, subjects, year, place) = (next(), next(), next(), next(), next());
        let year = match year.as_str() {
            "" => None,
            year => Some(
                year.parse()
                    .map_err(|_| format!("“{year}” is not a year"))?,
            ),
        };
        let subjects = subjects
            .split(',')
            .map(str::trim)
            .filter(|word| !word.is_empty());
        let about = OpenBook {
            title,
            author,
            subjects: subjects.map(String::from).collect(),
            place: (!place.is_empty()).then_some(place),
            year,
            mentions: Vec::new(),
        };
        check(&about)?;
        if self.books.len() == MOST_BOOKS {
            return Err("the shelf is full".into());
        }
        let title = about.title.clone();
        self.books.push(Book { about, open: false });
        Ok(title)
    }

    /// Open a private book for the friend, or make an open one private again.
    /// Says what the book is now.
    pub fn turn(&mut self, title: &str) -> Result<(String, bool), String> {
        let wanted = title.trim().to_lowercase();
        let mut found = self
            .books
            .iter_mut()
            .filter(|book| book.about.title.to_lowercase() == wanted);
        let book = found.next().ok_or("no book on your shelf has that title")?;
        if found.next().is_some() {
            return Err("two of your books have that title".into());
        }
        book.open = !book.open;
        Ok((book.about.title.clone(), book.open))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_book_is_private_until_its_owner_opens_it() {
        let mut shelf = Shelf::default();
        shelf
            .add("The Salt Road; Ines Okafor-Lind; salt, trade; 1931; Ambermouth")
            .unwrap();
        shelf.add("Only a Title").unwrap();
        assert!(shelf.open_books().is_empty());
        assert_eq!(
            shelf.turn("the salt road "),
            Ok(("The Salt Road".into(), true))
        );
        let open = shelf.open_books();
        assert_eq!(open.len(), 1);
        assert_eq!(
            (open[0].year, open[0].place.as_deref()),
            (Some(1931), Some("Ambermouth"))
        );
        assert_eq!(open[0].subjects, ["salt", "trade"]);
        assert_eq!(
            shelf.turn("The Salt Road"),
            Ok(("The Salt Road".into(), false))
        );
        assert!(shelf.open_books().is_empty());
        assert!(shelf.turn("Another").is_err());
    }

    #[test]
    fn a_file_comes_back_as_it_was_and_a_book_that_says_nothing_is_private() {
        let shelf = Shelf::read(include_bytes!("../samples/mine.json")).unwrap();
        assert_eq!((shelf.books.len(), shelf.open_books().len()), (7, 6));
        assert_eq!(Shelf::read(shelf.write().unwrap().as_bytes()), Ok(shelf));
        let quiet = format!(r#"{{"format":"{FORMAT}","books":[{{"title":"One"}}]}}"#);
        assert!(!Shelf::read(quiet.as_bytes()).unwrap().books[0].open);
    }

    #[test]
    fn a_file_with_anything_this_version_does_not_know_is_not_a_shelf() {
        for text in [
            "",
            "my notes",
            r#"{"format":"two-shelves/shelf@2","books":[]}"#,
            r#"{"format":"two-shelves/shelf@1","books":[],"more":1}"#,
            r#"{"format":"two-shelves/shelf@1","books":[{"title":"One","lent_to":"Ada"}]}"#,
            r#"{"format":"two-shelves/shelf@1","books":[{"title":" "}]}"#,
        ] {
            assert!(Shelf::read(text.as_bytes()).is_err(), "{text}");
        }
    }

    #[test]
    fn a_book_that_does_not_fit_is_refused() {
        let mut shelf = Shelf::default();
        for typed in [
            "",
            " ; Ada",
            "One; Ada; sea; soon",
            "a\u{202e}b",
            &"a".repeat(161),
            "One;Ada;1,2,3,4,5,6,7",
        ] {
            assert!(shelf.add(typed).is_err(), "{typed}");
        }
        assert!(shelf.books.is_empty());
    }
}
