//! Questions and answers. The answer comes from the page and from nothing else.
//! It names the books it rests on, and says so when the page does not hold it.

use serde::Deserialize;

pub const FORMAT: &str = "two-shelves/links@1";
/// More books than this in one answer help nobody.
const MOST: usize = 8;

#[derive(Deserialize)]
struct Page {
    format: String,
    on: bool,
    #[serde(default)]
    mine: Vec<Book>,
    #[serde(default)]
    theirs: Vec<Book>,
    #[serde(default)]
    links: Vec<Link>,
}

#[derive(Deserialize)]
struct Book {
    title: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    subjects: Vec<String>,
    #[serde(default)]
    place: Option<String>,
    #[serde(default)]
    year: Option<i32>,
}

#[derive(Deserialize)]
struct Link {
    mine: usize,
    theirs: usize,
    because: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Mine,
    Theirs,
}

pub fn cut(text: &str, most: usize) -> String {
    if text.len() <= most {
        return text.into();
    }
    let end = (0..=most - 3).rev().find(|end| text.is_char_boundary(*end));
    format!("{}…", &text[..end.unwrap_or(0)])
}

/// The words of a text in small letters, without a plural s: "Bees" is "bee".
fn words(text: &str) -> Vec<String> {
    let words = text.split(|letter: char| !letter.is_alphanumeric() && letter != '\'');
    let small = words.filter(|word| !word.is_empty()).map(str::to_lowercase);
    small
        .map(|word| {
            if word.len() > 3 {
                word.trim_end_matches('s').to_string()
            } else {
                word
            }
        })
        .collect()
}

/// Words that say how a person asks, not what they ask about.
const PLAIN: &[&str] = &[
    "a",
    "about",
    "all",
    "an",
    "and",
    "any",
    "are",
    "belong",
    "book",
    "both",
    "by",
    "can",
    "common",
    "connect",
    "connected",
    "do",
    "doe",
    "does",
    "for",
    "friend",
    "from",
    "had",
    "has",
    "have",
    "how",
    "i",
    "in",
    "is",
    "it",
    "link",
    "linked",
    "me",
    "my",
    "next",
    "of",
    "on",
    "or",
    "our",
    "own",
    "read",
    "same",
    "shelf",
    "shelve",
    "should",
    "some",
    "something",
    "tell",
    "that",
    "the",
    "their",
    "them",
    "there",
    "these",
    "they",
    "thi",
    "this",
    "to",
    "together",
    "two",
    "us",
    "we",
    "what",
    "which",
    "who",
    "whose",
    "why",
    "with",
    "would",
    "written",
    "wrote",
    "you",
    "your",
    "borrow",
    "recommend",
    "suggest",
    "lend",
    "share",
];

impl Book {
    /// How many of the wanted words are about this book.
    fn fits(&self, wanted: &[String]) -> usize {
        let place = self.place.as_deref().unwrap_or_default();
        let year = self.year.map(|year| year.to_string()).unwrap_or_default();
        let mut own = words(&format!("{} {} {place} {year}", self.title, self.author));
        own.extend(self.subjects.iter().flat_map(|subject| words(subject)));
        wanted.iter().filter(|word| own.contains(word)).count()
    }

    /// Whether the question names this book by its title.
    fn is_named_in(&self, asked: &[String]) -> bool {
        let title = words(&self.title);
        !title.is_empty() && asked.windows(title.len()).any(|part| part == title)
    }

    /// Whether the title has only words that a question has anyway: “It”, “Next”.
    fn has_plain_title(&self) -> bool {
        let title = words(&self.title);
        title.iter().all(|word| PLAIN.contains(&word.as_str()))
    }

    fn told(&self) -> String {
        let mut told = format!("“{}”", self.title);
        if !self.author.is_empty() {
            told += &format!(" by {}", self.author);
        }
        if let Some(year) = self.year {
            told += &format!(", {year}");
        }
        told
    }
}

impl Page {
    fn read(bytes: &[u8]) -> Option<Self> {
        let page: Self = serde_json::from_slice(bytes).ok()?;
        let whole = |link: &Link| link.mine < page.mine.len() && link.theirs < page.theirs.len();
        (page.format == FORMAT && page.links.iter().all(whole)).then_some(page)
    }

    fn all(&self) -> impl Iterator<Item = (Side, usize, &Book)> {
        let mine = self
            .mine
            .iter()
            .enumerate()
            .map(|(place, book)| (Side::Mine, place, book));
        mine.chain(
            self.theirs
                .iter()
                .enumerate()
                .map(|(place, book)| (Side::Theirs, place, book)),
        )
    }

    fn is_shared(&self, link: &Link) -> bool {
        let (mine, theirs) = (&self.mine[link.mine], &self.theirs[link.theirs]);
        (words(&mine.title), words(&mine.author)) == (words(&theirs.title), words(&theirs.author))
    }

    fn told(&self, link: &Link) -> String {
        let because = link.because.join(" ");
        if self.is_shared(link) {
            return format!("“{}”: {because}", self.mine[link.mine].title);
        }
        format!(
            "Your “{}” and your friend's “{}”: {because}",
            self.mine[link.mine].title, self.theirs[link.theirs].title
        )
    }

    fn both_have(&self) -> Vec<String> {
        let shared: Vec<_> = self
            .links
            .iter()
            .filter(|link| self.is_shared(link))
            .collect();
        if shared.is_empty() {
            return vec!["No open book is on both shelves.".into()];
        }
        let shared = shared
            .iter()
            .take(MOST)
            .map(|link| format!("{}.", self.mine[link.mine].told()));
        std::iter::once("These books are on both shelves:".to_string())
            .chain(shared)
            .collect()
    }

    /// Books of the friend that a link ties to one of mine, and that I do not have.
    fn to_borrow(&self) -> Vec<String> {
        let mut said = vec!["From your friend's shelf, the closest to yours first:".to_string()];
        let mut seen = Vec::new();
        for link in &self.links {
            let have = self
                .links
                .iter()
                .any(|other| other.theirs == link.theirs && self.is_shared(other));
            if have || seen.contains(&link.theirs) || seen.len() == MOST {
                continue;
            }
            seen.push(link.theirs);
            let (book, mine) = (&self.theirs[link.theirs], &self.mine[link.mine]);
            said.push(format!(
                "{}. It goes with your “{}”. {}",
                book.told(),
                mine.title,
                link.because.join(" ")
            ));
        }
        if seen.is_empty() {
            return vec!["No link leads to a book that you do not have.".into()];
        }
        said
    }

    fn links_of(&self, named: &[(Side, usize, &Book)]) -> Vec<String> {
        let is = |side, place| named.iter().any(|(s, p, _)| (*s, *p) == (side, place));
        let title = |side| named.iter().any(|(s, _, _)| *s == side);
        let titles: std::collections::BTreeSet<_> = named
            .iter()
            .map(|(_, _, book)| words(&book.title))
            .collect();
        // Two titles, one of each shelf, ask for the link between them. One title asks for all its links.
        let between = titles.len() > 1 && title(Side::Mine) && title(Side::Theirs);
        let wanted = self.links.iter().filter(|link| {
            let (mine, theirs) = (is(Side::Mine, link.mine), is(Side::Theirs, link.theirs));
            if between {
                mine && theirs
            } else {
                mine || theirs
            }
        });
        let said: Vec<_> = wanted.take(MOST).map(|link| self.told(link)).collect();
        if said.is_empty() {
            return vec!["The page has no link for that.".into()];
        }
        said
    }

    fn about(&self, wanted: &[String]) -> Vec<String> {
        let mut found: Vec<_> = self
            .all()
            .map(|(side, _, book)| (book.fits(wanted), side, book))
            .collect();
        let most = found.iter().map(|(fits, _, _)| *fits).max().unwrap_or(0);
        found.retain(|(fits, _, _)| *fits == most && most > 0);
        let mut said = Vec::new();
        for (side, who) in [
            (Side::Mine, "On your shelf"),
            (Side::Theirs, "On your friend's shelf"),
        ] {
            let books: Vec<_> = found
                .iter()
                .filter(|(_, own, _)| *own == side)
                .map(|(_, _, book)| book.told())
                .collect();
            if !books.is_empty() {
                said.push(format!(
                    "{who}: {}.",
                    books[..books.len().min(MOST)].join("; ")
                ));
            }
        }
        said
    }
}

/// The lines of the answer.
pub fn answer(page: &[u8], question: &str) -> Vec<String> {
    let Some(page) = Page::read(page) else {
        return vec!["The file is not a page that I can read.".into()];
    };
    if !page.on {
        return vec!["In Two Shelves, “Compare with a friend” or “Let a helper read the links” is off, so there is nothing for me to read.".into()];
    }
    if page.mine.is_empty() && page.theirs.is_empty() {
        return vec!["Two Shelves gives me no books to read now. Its screen says why.".into()];
    }
    let asked = words(question);
    let says = |any: &[&str]| asked.iter().any(|word| any.contains(&word.as_str()));
    let (plain, named): (Vec<_>, Vec<_>) = page
        .all()
        .filter(|(_, _, book)| book.is_named_in(&asked))
        .partition(|(_, _, book)| book.has_plain_title());
    let topic: Vec<String> = asked
        .iter()
        .filter(|word| !PLAIN.contains(&word.as_str()))
        .cloned()
        .collect();
    if !named.is_empty() {
        return page.links_of(&named);
    }
    if topic.is_empty() {
        if says(&["borrow", "recommend", "suggest", "next", "lend"])
            || (says(&["should"]) && says(&["read"]))
        {
            return page.to_borrow();
        }
        if says(&["both", "same", "common", "share"]) {
            return page.both_have();
        }
        if says(&[
            "link",
            "linked",
            "connect",
            "connected",
            "together",
            "why",
            "how",
        ]) {
            let links: Vec<_> = page
                .links
                .iter()
                .take(MOST)
                .map(|link| page.told(link))
                .collect();
            return if links.is_empty() {
                vec!["The page has no links.".into()]
            } else {
                links
            };
        }
        // The question asks for nothing else, so it can only mean that title.
        if !plain.is_empty() {
            return page.links_of(&plain);
        }
    }
    let said = page.about(&topic);
    if said.is_empty() {
        return vec!["The page says nothing about that. I read only the open books of the two shelves and their links.".into()];
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(question: &str) -> String {
        answer(include_bytes!("../samples/links.json"), question).join("\n")
    }

    #[test]
    fn what_both_have() {
        let said =
            "These books are on both shelves:\n“A Clock for the Lighthouse” by Maren Osei, 1968.";
        assert_eq!(ask("What do we both have?"), said);
        assert_eq!(ask("Which books are the same?"), said);
    }

    #[test]
    fn what_to_borrow_comes_from_the_links_and_is_never_a_book_i_have() {
        let said = ask("What should I borrow next?");
        let lines: Vec<_> = said.lines().collect();
        assert!(lines[1].starts_with("“The Ledger of Ambermouth” by Yusuf Carrow, 1933. It goes with your “The Salt Road"), "{said}");
        assert!(!said.contains("“A Clock for the Lighthouse” by"), "{said}");
        assert_eq!(ask("what should I read"), said);
    }

    #[test]
    fn why_two_books_belong_together() {
        let said = ask("Why does The Salt Road of Ambermouth go with The Ledger of Ambermouth?");
        assert_eq!(said.lines().count(), 1, "{said}");
        assert!(
            said.contains(
                "“The Ledger of Ambermouth” names “The Salt Road of Ambermouth” in its pages."
            ),
            "{said}"
        );
        assert_eq!(
            ask("Why does Soup in Nine Winters belong to The Ledger of Ambermouth?"),
            "The page has no link for that."
        );
        let said = ask("Tell me about Letters to a Beekeeper");
        assert!(said.contains("Bees of the High Valley"), "{said}");
    }

    #[test]
    fn who_has_a_subject_an_author_a_place_or_a_year() {
        let bees = "On your shelf: “Letters to a Beekeeper” by Paolo Grenwick, 1977.\n\
                    On your friend's shelf: “Bees of the High Valley” by Signe Aldous, 1979.";
        assert_eq!(ask("Who has something about bees?"), bees);
        assert_eq!(
            ask("walking"),
            "On your friend's shelf: “Walking the Paper Coast” by Lio Marchetti, 1999."
        );
        assert!(ask("Is there a book by Okafor-Lind?").contains("The Map That Forgot"));
        assert!(ask("Which book is about Cape Ferrow?").contains("A Clock for the Lighthouse"));
        assert!(ask("anything from 1971?").contains("Tides Without a Table"));
    }

    #[test]
    fn what_the_page_does_not_say_is_not_made_up() {
        for question in [
            "Who has a book about dragons?",
            "What is my friend's address?",
            "How to Leave a Job",
            "?",
        ] {
            assert!(
                ask(question).starts_with("The page says nothing about that."),
                "{question}: {}",
                ask(question)
            );
        }
    }

    /// The sample page with one more book of the person, tied to the last of the friend.
    #[test]
    fn a_title_of_plain_words_does_not_take_the_place_of_the_question() {
        for title in [
            "Us",
            "You",
            "It",
            "Next",
            "Book",
            "Something",
            "What We Read",
        ] {
            let mut page: serde_json::Value =
                serde_json::from_slice(include_bytes!("../samples/links.json")).unwrap();
            let mine = page["mine"].as_array_mut().unwrap();
            mine.push(serde_json::json!({"title": title}));
            let link =
                serde_json::json!({"mine": mine.len() - 1, "theirs": 5, "because": ["A test."]});
            page["links"].as_array_mut().unwrap().push(link);
            let page = page.to_string();
            let ask_too = |question: &str| answer(page.as_bytes(), question).join("\n");
            for question in [
                "What do we both have?",
                "Which book do you both have?",
                "What should I borrow?",
                "What should I read next?",
                "Who has something about bees?",
                "Is there a book by Okafor-Lind?",
                "Why does it belong to The Ledger of Ambermouth?",
            ] {
                assert_eq!(ask_too(question), ask(question), "{title}: {question}");
            }
            if title != "Next" {
                let link =
                    format!("Your “{title}” and your friend's “Walking the Paper Coast”: A test.");
                assert_eq!(ask_too(&format!("Tell me about {title}")), link);
            }
        }
    }

    #[test]
    fn a_page_that_is_off_or_broken_gives_no_book() {
        let off = answer(
            br#"{"format":"two-shelves/links@1","on":false,"mine":[{"title":"Left Over"}]}"#,
            "left over",
        );
        assert_eq!(
            off,
            ["In Two Shelves, “Compare with a friend” or “Let a helper read the links” is off, so there is nothing for me to read."]
        );
        for question in ["What should I borrow?", "What do we both have?", "bees"] {
            assert_eq!(
                answer(br#"{"format":"two-shelves/links@1","on":true}"#, question),
                ["Two Shelves gives me no books to read now. Its screen says why."]
            );
        }
        let link = r#"{"mine":4,"theirs":0,"because":[]}"#;
        let wrong = format!(r#"{{"format":"two-shelves/links@1","on":true,"links":[{link}]}}"#);
        for page in [
            "notes",
            r#"{"format":"two-shelves/links@2","on":true}"#,
            &wrong,
        ] {
            assert_eq!(
                answer(page.as_bytes(), "why"),
                ["The file is not a page that I can read."]
            );
        }
    }
}
