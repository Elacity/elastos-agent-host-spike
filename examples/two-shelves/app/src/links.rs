//! The words between this app and the module that finds links. The module is
//! another maker's, so its answer is checked like anything from outside.

use serde::{Deserialize, Serialize};

use crate::shelf::{is_plain, OpenBook};

const TO_MODULE: &str = "common-threads/in@1";
const FROM_MODULE: &str = "common-threads/out@1";
const MOST_LINKS: usize = 24;
const MOST_REASONS: usize = 6;
const MOST_REASON: usize = 900;

/// One link: a book of each shelf, by its place in the list, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub mine: usize,
    pub theirs: usize,
    pub because: Vec<String>,
}

/// What the module gets: the open books, each with its place in the list as its
/// name. Not whose they are, and not that there are others.
pub fn question(mine: &[OpenBook], theirs: &[OpenBook]) -> Result<Vec<u8>, String> {
    #[derive(Serialize)]
    struct Named<'a> {
        id: String,
        #[serde(flatten)]
        book: &'a OpenBook,
    }
    #[derive(Serialize)]
    struct Question<'a> {
        format: &'a str,
        mine: Vec<Named<'a>>,
        theirs: Vec<Named<'a>>,
    }
    fn named(books: &[OpenBook]) -> Vec<Named<'_>> {
        let books = books.iter().enumerate();
        books
            .map(|(place, book)| Named {
                id: place.to_string(),
                book,
            })
            .collect()
    }
    let question = Question {
        format: TO_MODULE,
        mine: named(mine),
        theirs: named(theirs),
    };
    serde_json::to_vec(&question).map_err(|error| error.to_string())
}

/// The links in the module's answer. One wrong thing refuses the whole answer:
/// the person sees links of these two shelves or none.
pub fn answer(bytes: &[u8], mine: usize, theirs: usize) -> Result<Vec<Link>, String> {
    #[derive(Deserialize)]
    struct Found {
        mine: String,
        theirs: String,
        because: Vec<String>,
    }
    #[derive(Deserialize)]
    struct Answer {
        format: String,
        links: Option<Vec<Found>>,
        refused: Option<String>,
    }
    let odd =
        || String::from("the module gave an answer that does not fit, so none of it is shown");
    let answer: Answer = serde_json::from_slice(bytes).map_err(|_| odd())?;
    if answer.format != FROM_MODULE {
        return Err(odd());
    }
    if let Some(why) = answer.refused {
        let why = if is_plain(&why, 200) { why } else { odd() };
        return Err(format!("the module found nothing: {why}"));
    }
    let found = answer.links.ok_or_else(odd)?;
    let place = |id: &str, books: usize| {
        let place = id.parse::<usize>().ok().filter(|place| *place < books);
        place.filter(|place| place.to_string() == id)
    };
    let mut links: Vec<Link> = Vec::with_capacity(found.len());
    for Found {
        mine: left,
        theirs: right,
        because,
    } in found
    {
        let (Some(left), Some(right)) = (place(&left, mine), place(&right, theirs)) else {
            return Err(odd());
        };
        let twice = links
            .iter()
            .any(|link| (link.mine, link.theirs) == (left, right));
        let reasons = 1..=MOST_REASONS;
        let plain = |text: &String| !text.is_empty() && is_plain(text, MOST_REASON);
        if twice || !reasons.contains(&because.len()) || !because.iter().all(plain) {
            return Err(odd());
        }
        links.push(Link {
            mine: left,
            theirs: right,
            because,
        });
    }
    if links.len() > MOST_LINKS {
        return Err(odd());
    }
    Ok(links)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(links: &str) -> Result<Vec<Link>, String> {
        answer(
            format!(r#"{{"format":"common-threads/out@1","links":{links}}}"#).as_bytes(),
            2,
            2,
        )
    }

    #[test]
    fn links_of_these_two_shelves_are_taken() {
        let links = said(
            r#"[{"mine":"0","theirs":"1","kind":"mention","strength":60,"because":["One.","Two."]}]"#,
        );
        let because = vec!["One.".into(), "Two.".into()];
        assert_eq!(
            links,
            Ok(vec![Link {
                mine: 0,
                theirs: 1,
                because
            }])
        );
        assert_eq!(said("[]"), Ok(vec![]));
    }

    #[test]
    fn one_wrong_thing_refuses_the_whole_answer() {
        let good = r#"{"mine":"0","theirs":"0","because":["One."]}"#;
        for bad in [
            r#"{"mine":"2","theirs":"0","because":["One."]}"#,
            r#"{"mine":"+1","theirs":"0","because":["One."]}"#,
            r#"{"mine":"How to Leave a Job","theirs":"0","because":["One."]}"#,
            r#"{"mine":"1","theirs":"0","because":[]}"#,
            r#"{"mine":"1","theirs":"0","because":[""]}"#,
            r#"{"mine":"1","theirs":"0","because":["a\u001b[2Jb"]}"#,
            good,
        ] {
            let said = said(&format!("[{good},{bad}]"));
            assert!(said.unwrap_err().contains("none of it is shown"), "{bad}");
        }
        assert!(answer(b"\xff", 2, 2).is_err());
        assert!(answer(br#"{"format":"other@1","links":[]}"#, 2, 2).is_err());
        let refused = answer(
            br#"{"format":"common-threads/out@1","refused":"too long"}"#,
            2,
            2,
        );
        assert_eq!(refused.unwrap_err(), "the module found nothing: too long");
    }

    #[test]
    fn the_module_is_told_the_books_and_no_person() {
        let book = OpenBook {
            title: "One".into(),
            author: "Ada".into(),
            ..Default::default()
        };
        let books = [book];
        let asked = question(&books, &books).unwrap();
        let one = r#"[{"id":"0","title":"One","author":"Ada"}]"#;
        let whole = format!(r#"{{"format":"common-threads/in@1","mine":{one},"theirs":{one}}}"#);
        assert_eq!(String::from_utf8(asked).unwrap(), whole);
    }
}
