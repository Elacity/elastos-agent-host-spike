//! The page for a helper: one file with the open books and the links. A helper
//! reads this file and nothing else. It is on while the person compares and lets a
//! helper read, also when there are no links to give.

use serde::{Deserialize, Serialize};

use crate::links::Link;
use crate::shelf::{OpenBook, MOST_BYTES};

pub const FORMAT: &str = "two-shelves/links@1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    format: String,
    pub on: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mine: Vec<OpenBook>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub theirs: Vec<OpenBook>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Link>,
}

impl Page {
    pub fn off() -> Self {
        let (mine, theirs, links) = Default::default();
        Self {
            format: FORMAT.into(),
            on: false,
            mine,
            theirs,
            links,
        }
    }

    pub fn on(mine: Vec<OpenBook>, theirs: Vec<OpenBook>, links: Vec<Link>) -> Self {
        Self {
            format: FORMAT.into(),
            on: true,
            mine,
            theirs,
            links,
        }
    }

    /// A helper may read, and there is nothing to give it now. The screen of
    /// this app says why.
    pub fn without_books() -> Self {
        Self::on(Vec::new(), Vec::new(), Vec::new())
    }

    /// Refuses a page that a helper could not read whole.
    pub fn write(&self) -> Result<String, String> {
        let text = serde_json::to_string(self).map_err(|error| error.to_string())?;
        if text.len() > MOST_BYTES {
            return Err("The open books and their links are too long for one page, so a helper gets none of them.".into());
        }
        Ok(text)
    }

    /// Whether a file was written by this app, in any version, so that the app
    /// may write over it.
    pub fn is_one(bytes: &[u8]) -> bool {
        #[derive(Deserialize)]
        struct First {
            format: String,
        }
        let first: Result<First, _> = serde_json::from_slice(bytes);
        first.is_ok_and(|first| first.format.starts_with("two-shelves/links@"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_that_is_off_holds_no_book() {
        let page = Page::off().write().unwrap();
        assert_eq!(page, r#"{"format":"two-shelves/links@1","on":false}"#);
        assert!(Page::is_one(page.as_bytes()));
        assert!(!Page::is_one(b"my own notes") && !Page::is_one(br#"{"format":"other"}"#));
    }
}
