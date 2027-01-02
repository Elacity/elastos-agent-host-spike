//! The name of one numbered copy of a paid item.
//!
//! An access proof carries it where it carries the item, so the app that asks
//! learns which copy its person holds and Home's signature covers the number:
//! `<item>#<number>/<copies>`, and `~<unix second>` after it while the copy is
//! lent to that person. An app made for a plain item compares the whole text
//! and so never opens for a copy.

use std::fmt;
use std::str::FromStr;

/// The chain name of an item whose copies have numbers. It is no real chain: the
/// register behind it is a stand-in for one.
pub const OWNED_COPIES_CHAIN: &str = "owned-copies-test";

/// The most copies that one edition may have.
pub const MAX_COPIES: u32 = 10_000;

/// One numbered copy, as the person holds it now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedCopyName {
    /// The item that every copy of the edition shares.
    pub item: String,
    pub number: u32,
    pub copies: u32,
    /// Set while the copy is lent to this person: the Unix second it goes back.
    pub lent_until: Option<u64>,
}

impl fmt::Display for OwnedCopyName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}#{}/{}", self.item, self.number, self.copies)?;
        self.lent_until
            .map_or(Ok(()), |until| write!(formatter, "~{until}"))
    }
}

/// The text is not the name of a numbered copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotACopy;

impl fmt::Display for NotACopy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the item is not the name of a numbered copy")
    }
}

impl std::error::Error for NotACopy {}

impl FromStr for OwnedCopyName {
    type Err = NotACopy;

    fn from_str(text: &str) -> Result<Self, NotACopy> {
        let (item, copy) = text.split_once('#').ok_or(NotACopy)?;
        let (copy, until) = match copy.split_once('~') {
            Some((copy, until)) => (copy, Some(until.parse().map_err(|_| NotACopy)?)),
            None => (copy, None),
        };
        let (number, copies) = copy.split_once('/').ok_or(NotACopy)?;
        let name = Self {
            item: item.to_string(),
            number: number.parse().map_err(|_| NotACopy)?,
            copies: copies.parse().map_err(|_| NotACopy)?,
            lent_until: until,
        };
        let real = !item.is_empty()
            && (1..=MAX_COPIES).contains(&name.copies)
            && (1..=name.copies).contains(&name.number);
        // One copy has one spelling: no signs, no leading zeros.
        (real && name.to_string() == text)
            .then_some(name)
            .ok_or(NotACopy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_has_one_name_and_reads_back_as_itself() {
        let item = "owned-copies-test:0xab:1";
        for (number, copies, lent_until) in [(1, 1, None), (3, 10, None), (7, 10_000, Some(9))] {
            let name = OwnedCopyName {
                item: item.into(),
                number,
                copies,
                lent_until,
            };
            assert_eq!(name.to_string().parse(), Ok(name));
        }
        let lent: OwnedCopyName = "a#3/10~99".parse().unwrap();
        assert_eq!((lent.number, lent.lent_until), (3, Some(99)));
    }

    #[test]
    fn any_other_text_is_no_copy() {
        let texts = "a a# #1/1 a#1 a#0/1 a#2/1 a#1/0 a#01/1 a#+1/1 a#1/01 a#1/10001 \
                     a#1/1~ a#1/1~x a#1/1~01 a#1/1~1~1 a#1/1#1/1 a#-1/1 a#1/1/1";
        for text in texts.split_whitespace() {
            assert_eq!(text.parse::<OwnedCopyName>(), Err(NotACopy), "{text}");
        }
        assert!("a#1/1".parse::<OwnedCopyName>().is_ok());
        assert!("a#1/1 ".parse::<OwnedCopyName>().is_err());
    }
}
