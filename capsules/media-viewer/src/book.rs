//! A book is an archive with a list of its chapters. The pictures it shows are
//! its own; an address that points out of it is none.

use crate::comic::picture_type;
use crate::markup::{attribute, blocks, tokens, Block, Token};
use crate::zip::{self, Answer, Item};
use std::collections::BTreeMap;

const DAMAGED: &str = "This book is damaged.";
const EMPTY: &str = "This book has no readable pages.";
const CONTAINER: &str = "META-INF/container.xml";
/// The largest chapter or list, as text.
const MOST_TEXT: usize = 16 * 1024 * 1024;

pub struct Book {
    items: Vec<Item>,
    /// The chapters in the order of reading.
    pub chapters: Vec<String>,
    /// What the book says of each file.
    kinds: BTreeMap<String, String>,
}

/// A link inside the book as a name in its archive, if it stays inside.
pub fn resolve(folder: &str, link: &str) -> Option<String> {
    let link = link.split(['#', '?']).next().unwrap_or_default();
    let scheme = link
        .split(['/', '?'])
        .next()
        .unwrap_or_default()
        .contains(':');
    if link.is_empty() || link.starts_with("//") || scheme {
        return None;
    }
    let link = decoded(link)?;
    if link.contains(['\0', '\\']) {
        return None;
    }
    let whole = match link.strip_prefix('/') {
        Some(link) => link.to_string(),
        None => format!("{folder}{link}"),
    };
    let mut parts = Vec::new();
    for part in whole.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()?),
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn decoded(link: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut rest = link.as_bytes();
    while let Some((first, after)) = rest.split_first() {
        rest = after;
        if *first == b'%' {
            let digits = std::str::from_utf8(after.get(..2)?).ok()?;
            let plain = digits.bytes().all(|it| it.is_ascii_hexdigit());
            bytes.push(u8::from_str_radix(digits, 16).ok().filter(|_| plain)?);
            rest = &after[2..];
        } else {
            bytes.push(*first);
        }
    }
    String::from_utf8(bytes).ok()
}

fn folder_of(name: &str) -> &str {
    name.rfind('/').map_or("", |at| &name[..=at])
}

fn text(bytes: &[u8], items: &[Item], name: &str) -> Answer<String> {
    let item = zip::find(items, name).ok_or(DAMAGED)?;
    let text = zip::read(bytes, item, MOST_TEXT)?;
    String::from_utf8(text).map_err(|_| DAMAGED)
}

impl Book {
    pub fn open(bytes: &[u8]) -> Answer<Self> {
        let items = zip::items(bytes)?;
        let container = text(bytes, &items, CONTAINER)?;
        let package = tokens(&container)
            .find_map(|token| match token {
                Token::Open {
                    name, attributes, ..
                } if name == "rootfile"
                    && attribute(&attributes, "media-type")
                        == Some("application/oebps-package+xml") =>
                {
                    attribute(&attributes, "full-path").and_then(|path| resolve("", path))
                }
                _ => None,
            })
            .ok_or(DAMAGED)?;
        let list = text(bytes, &items, &package)?;
        let folder = folder_of(&package);
        let mut files = BTreeMap::new();
        let mut kinds = BTreeMap::new();
        let mut order = Vec::new();
        for token in tokens(&list) {
            let Token::Open {
                name, attributes, ..
            } = token
            else {
                continue;
            };
            let value = |name: &str| attribute(&attributes, name).unwrap_or_default();
            match name.as_str() {
                "item" => {
                    let path = resolve(folder, value("href")).ok_or(DAMAGED)?;
                    if value("id").is_empty() {
                        return Err(DAMAGED);
                    }
                    kinds.insert(path.clone(), value("media-type").to_owned());
                    files.insert(value("id").to_owned(), path);
                }
                "itemref" => order.push((value("idref").to_owned(), value("linear") != "no")),
                _ => {}
            }
        }
        let mut chapters = Vec::new();
        for (id, in_order) in order {
            let path = files.get(&id).ok_or(DAMAGED)?;
            if in_order {
                chapters.push(path.clone());
            }
        }
        if chapters.is_empty() {
            return Err(EMPTY);
        }
        Ok(Self {
            items,
            chapters,
            kinds,
        })
    }

    /// The blocks of a chapter. A picture has its name in the archive now, or
    /// is its words when Home cannot show it.
    pub fn chapter(&self, bytes: &[u8], at: usize) -> Answer<Vec<Block>> {
        let name = self.chapters.get(at).ok_or(DAMAGED)?;
        let mut blocks = blocks(&text(bytes, &self.items, name)?)?;
        for block in &mut blocks {
            if let Block::Picture(source, words) = block {
                let path = resolve(folder_of(name), source);
                let path = path.filter(|path| self.picture(path).is_some());
                *block = match path {
                    Some(path) => Block::Picture(path, std::mem::take(words)),
                    None => Block::Paragraph(vec![crate::markup::Run {
                        text: match words.trim() {
                            "" => "[Picture]".into(),
                            words => format!("[Picture: {words}]"),
                        },
                        emphasis: true,
                        ..Default::default()
                    }]),
                };
            }
        }
        Ok(blocks)
    }

    /// How large a file of the book is, unpacked; 0 of one that is not there.
    pub fn size_of(&self, name: &str) -> usize {
        zip::find(&self.items, name).map_or(0, |item| item.size)
    }

    /// A picture of the book and its kind. The kind is what the book says; the
    /// name decides only when the book says nothing.
    pub fn picture(&self, path: &str) -> Option<(&Item, &'static str)> {
        let item = zip::find(&self.items, path)?;
        let said = self.kinds.get(path).map_or("", String::as_str);
        let kind = match said {
            "" => picture_type(path)?,
            "image/png" => "image/png",
            "image/jpeg" | "image/jpg" => "image/jpeg",
            "image/webp" => "image/webp",
            "image/gif" => "image/gif",
            _ => return None,
        };
        Some((item, kind))
    }
}

#[cfg(test)]
pub mod fixture {
    use crate::zip::fixture::zip;

    pub fn book(files: &[(&str, &[u8])]) -> Vec<u8> {
        let container = br#"<container><rootfiles><rootfile full-path="OPS/package.opf"
            media-type="application/oebps-package+xml"/></rootfiles></container>"#;
        let package = br#"<opf:package><opf:manifest>
            <opf:item id="one" href="text/one.xhtml" media-type="application/xhtml+xml"/>
            <opf:item id="two" href="text/two%20b.xhtml" media-type="application/xhtml+xml"/>
            <opf:item id="note" href="text/note.xhtml" media-type="application/xhtml+xml"/>
            <opf:item id="tree" href="images/tree.png" media-type="image/png"/>
            <opf:item id="plan" href="images/plan.svg" media-type="image/svg+xml"/>
            </opf:manifest><opf:spine><opf:itemref idref="one"/><opf:itemref idref="note" linear="no"/>
            <opf:itemref idref="two"/></opf:spine></opf:package>"#;
        let mut all: Vec<(&str, &[u8])> = vec![
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container),
            ("OPS/package.opf", package),
        ];
        all.extend(files);
        zip(&all, true)
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::book;
    use super::*;
    use crate::zip::fixture::zip;

    #[test]
    fn a_book_has_its_chapters_in_the_order_of_reading() {
        let one = b"<html><body><h1>One</h1><p><img src='../images/tree.png' alt='A tree'/></p>\
            <img src='../images/plan.svg' alt='A plan'/><img src='https://x/y.png'/></body></html>";
        let files: [(&str, &[u8]); 5] = [
            ("OPS/text/one.xhtml", one),
            ("OPS/text/two b.xhtml", b"<p>Two</p>"),
            ("OPS/text/note.xhtml", b"<p>Note</p>"),
            ("OPS/images/tree.png", b"png"),
            ("OPS/images/plan.svg", b"<svg/>"),
        ];
        let bytes = book(&files);
        let book = Book::open(&bytes).unwrap();
        assert_eq!(
            book.chapters,
            ["OPS/text/one.xhtml", "OPS/text/two b.xhtml"]
        );
        let blocks = book.chapter(&bytes, 0).unwrap();
        assert_eq!(blocks.len(), 4);
        assert_eq!(
            blocks[1],
            Block::Picture("OPS/images/tree.png".into(), "A tree".into())
        );
        let words = |block: &Block| match block {
            Block::Paragraph(runs) => runs[0].text.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(words(&blocks[2]), "[Picture: A plan]");
        assert_eq!(words(&blocks[3]), "[Picture]");
        let (item, kind) = book.picture("OPS/images/tree.png").unwrap();
        assert_eq!(
            (zip::read(&bytes, item, 99).unwrap(), kind),
            (b"png".to_vec(), "image/png")
        );
        assert_eq!(words(&book.chapter(&bytes, 1).unwrap()[0]), "Two");
        assert!(book.chapter(&bytes, 2).is_err());
    }

    #[test]
    fn a_link_stays_in_the_book() {
        for (folder, link, expected) in [
            ("a/b/", "c.png", Some("a/b/c.png")),
            ("a/b/", "../c.png#x", Some("a/c.png")),
            ("a/b/", "/c.png?x", Some("c.png")),
            ("a/b/", "./%C3%BC.png", Some("a/b/ü.png")),
            ("a/", "../../c.png", None),
            ("", "../c.png", None),
            ("a/", "https://x/c.png", None),
            ("a/", "//x/c.png", None),
            ("a/", "data:image/png;x", None),
            ("a/", "%2e%2e/%2e%2e/c.png", None),
            ("a/", "%5c.png", None),
            ("a/", "%zz", None),
            ("a/", "%", None),
            ("a/", "", None),
            ("a/", "#x", None),
        ] {
            assert_eq!(resolve(folder, link).as_deref(), expected, "{link}");
        }
    }

    #[test]
    fn a_book_that_makes_no_sense_is_damaged() {
        let missing: [(&str, &[u8]); 1] = [("OPS/text/one.xhtml", b"<p>One</p>")];
        let bytes = book(&missing);
        let opened = Book::open(&bytes).unwrap();
        assert!(opened.chapter(&bytes, 0).is_ok());
        assert_eq!(opened.chapter(&bytes, 1), Err(DAMAGED));
        assert_eq!(Book::open(&zip(&[("a", b"x")], true)).err(), Some(DAMAGED));
        let container = br#"<rootfile full-path="p" media-type="application/oebps-package+xml"/>"#;
        for (package, expected) in [
            (&b"<spine><itemref idref='gone'/></spine>"[..], DAMAGED),
            (b"<item id='a' href='../../x'/>", DAMAGED),
            (b"<item href='x'/>", DAMAGED),
            (
                b"<item id='a' href='x'/><itemref idref='a' linear='no'/>",
                EMPTY,
            ),
            (b"", EMPTY),
            (b"\xff\xfe", DAMAGED),
        ] {
            let files: [(&str, &[u8]); 2] = [(CONTAINER, container), ("p", package)];
            assert_eq!(Book::open(&zip(&files, true)).err(), Some(expected));
        }
    }
}
