//! A comic is an archive of numbered pictures. The order of the archive is not
//! the reading order: page 2 comes before page 10.

use crate::zip::{self, Answer, Item};
use std::cmp::Ordering;

const NO_PAGES: &str = "This comic has no pages.";

/// The kinds of picture that Home shows, by the ending of the name.
pub fn picture_type(name: &str) -> Option<&'static str> {
    let ending = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ending.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => return None,
    })
}

/// A run of digits or of anything else, from the front of a name.
fn run(name: &str) -> (&str, &str) {
    let digits = name.starts_with(|it: char| it.is_ascii_digit());
    let end = name.find(|it: char| it.is_ascii_digit() != digits);
    name.split_at(end.unwrap_or(name.len()))
}

/// Numbers by their value, however many digits they have; other text without
/// its case. Case and leading zeros decide only between equals.
pub fn by_number(left: &str, right: &str) -> Ordering {
    let (mut one, mut two) = (left, right);
    while !one.is_empty() && !two.is_empty() {
        let ((a, rest_a), (b, rest_b)) = (run(one), run(two));
        let is_number = |it: &str| it.starts_with(|it: char| it.is_ascii_digit());
        let order = match is_number(a) && is_number(b) {
            true => {
                let (a, b) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
                a.len().cmp(&b.len()).then_with(|| a.cmp(b))
            }
            false => a.to_lowercase().cmp(&b.to_lowercase()),
        };
        if order != Ordering::Equal {
            return order;
        }
        (one, two) = (rest_a, rest_b);
    }
    one.len().cmp(&two.len()).then_with(|| left.cmp(right))
}

fn is_hidden(name: &str) -> bool {
    name.starts_with("__MACOSX/") || name.split('/').any(|part| part.starts_with('.'))
}

/// The pages in the order a person reads them.
pub fn pages(bytes: &[u8]) -> Answer<Vec<Item>> {
    let mut pages = zip::items(bytes)?;
    pages.retain(|item| {
        !item.is_folder() && !is_hidden(&item.name) && picture_type(&item.name).is_some()
    });
    pages.sort_by(|left, right| by_number(&left.name, &right.name));
    (!pages.is_empty()).then_some(pages).ok_or(NO_PAGES)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zip::fixture::zip;

    #[test]
    fn pages_are_in_the_order_of_their_numbers() {
        let files = [
            "book/p10.png",
            "book/p2.PNG",
            "book/P3.jpg",
            "book/p1.webp",
            "book/cover.gif",
            "book/notes.txt",
            "book/.hidden.png",
            "__MACOSX/book/p1.png",
            "book/",
            "book/p99999999999999999999999.png",
            "book/p100000000000000000000000.png",
        ];
        let files: Vec<_> = files.iter().map(|name| (*name, b"x".as_slice())).collect();
        let pages = pages(&zip(&files, false)).unwrap();
        let names: Vec<_> = pages.iter().map(|it| it.name.as_str()).collect();
        let expected = [
            "book/cover.gif",
            "book/p1.webp",
            "book/p2.PNG",
            "book/P3.jpg",
            "book/p10.png",
            "book/p99999999999999999999999.png",
            "book/p100000000000000000000000.png",
        ];
        assert_eq!(names, expected);
        assert_eq!(super::pages(&zip(&[("a.txt", b"x")], false)), Err(NO_PAGES));
    }

    #[test]
    fn the_order_is_one_order() {
        let names = [
            "a1", "a01", "A1", "a2", "a10", "a", "b", "1", "01", "10", "2a", "", "a1b",
        ];
        for one in names {
            assert_eq!(by_number(one, one), Ordering::Equal);
            for two in names {
                assert_eq!(
                    by_number(one, two),
                    by_number(two, one).reverse(),
                    "{one} {two}"
                );
                for three in names {
                    if by_number(one, two).is_le() && by_number(two, three).is_le() {
                        assert!(by_number(one, three).is_le(), "{one} {two} {three}");
                    }
                }
            }
        }
    }
}
