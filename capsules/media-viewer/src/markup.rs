//! The words of a chapter. A book is a file that somebody else wrote, so its
//! markup never reaches Home: it is read once into headings, paragraphs, lists
//! and pictures, and everything else is left out. A tag that is not known
//! loses its box and keeps its words.

use elastos_capsule_os::v3::words::check_link;

/// One step through a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    Open {
        name: String,
        attributes: Vec<(String, String)>,
        closed: bool,
    },
    Close(String),
    Text(String),
}

/// Reads XML and the HTML that books carry in its place. It never fails: what
/// makes no sense is text.
pub struct Tokens<'a> {
    rest: &'a str,
    /// The end of an element whose content is no markup, such as `</style`.
    raw: Option<String>,
}

pub fn tokens(text: &str) -> Tokens<'_> {
    Tokens {
        rest: text.strip_prefix('\u{feff}').unwrap_or(text),
        raw: None,
    }
}

impl Tokens<'_> {
    /// Steps over everything up to `end` and `end` itself.
    fn skip(&mut self, start: &str, end: &str) {
        let after = &self.rest[start.len()..];
        let at = after.find(end).map(|at| at + end.len());
        self.rest = &after[at.unwrap_or(after.len())..];
    }

    fn tag(&mut self) -> Option<Token> {
        let inner = &self.rest[1..];
        let (closes, inner) = match inner.strip_prefix('/') {
            Some(inner) => (true, inner),
            None => (false, inner),
        };
        if !inner.starts_with(|it: char| it.is_ascii_alphabetic() || it == '_') {
            return None;
        }
        let name_end = inner.find(|it: char| it.is_whitespace() || matches!(it, '/' | '>'))?;
        // `opf:item` and `item` are the same here.
        let name = inner[..name_end].rsplit(':').next().unwrap_or_default();
        let name = name.to_ascii_lowercase();
        let mut rest = &inner[name_end..];
        let mut attributes = Vec::new();
        let mut closed = false;
        loop {
            rest = rest.trim_start();
            if let Some(after) = rest.strip_prefix('>') {
                self.rest = after;
                break;
            }
            if let Some(after) = rest.strip_prefix('/') {
                (closed, rest) = (true, after);
                continue;
            }
            closed = false;
            let end = rest.find(|it: char| it.is_whitespace() || matches!(it, '=' | '/' | '>'))?;
            let key = &rest[..end.max(1).min(rest.len())];
            rest = rest[key.len()..].trim_start();
            let mut value = String::new();
            if let Some(after) = rest.strip_prefix('=') {
                let after = after.trim_start();
                let quote = after.chars().next()?;
                let (raw, more) = match quote {
                    '"' | '\'' => after[1..].split_once(quote)?,
                    _ => after.split_at(after.find(|it: char| it.is_whitespace() || it == '>')?),
                };
                value = plain(raw);
                rest = more;
            }
            attributes.push((key.to_ascii_lowercase(), value));
        }
        if closes {
            return Some(Token::Close(name));
        }
        if !closed && matches!(name.as_str(), "script" | "style" | "xmp" | "textarea") {
            self.raw = Some(format!("</{name}"));
        }
        Some(Token::Open {
            name,
            attributes,
            closed,
        })
    }
}

impl Iterator for Tokens<'_> {
    type Item = Token;

    fn next(&mut self) -> Option<Token> {
        if let Some(end) = self.raw.take() {
            let mut places = self.rest.as_bytes().windows(end.len());
            let at = places.position(|it| it.eq_ignore_ascii_case(end.as_bytes()));
            self.rest = &self.rest[at.unwrap_or(self.rest.len())..];
        }
        loop {
            if self.rest.is_empty() {
                return None;
            }
            if self.rest.starts_with("<!--") {
                self.skip("<!--", "-->");
            } else if let Some(after) = self.rest.strip_prefix("<![CDATA[") {
                let (text, rest) = after.split_once("]]>").unwrap_or((after, ""));
                self.rest = rest;
                return Some(Token::Text(text.into()));
            } else if self.rest.starts_with("<?") {
                self.skip("<?", "?>");
            } else if self.rest.starts_with("<!") {
                self.skip("<!", ">");
            } else if self.rest.starts_with('<') {
                if let Some(token) = self.tag() {
                    return Some(token);
                }
                self.rest = &self.rest[1..];
                return Some(Token::Text("<".into()));
            } else {
                let end = self.rest.find('<').unwrap_or(self.rest.len());
                let (text, rest) = self.rest.split_at(end);
                self.rest = rest;
                return Some(Token::Text(plain(text)));
            }
        }
    }
}

const NAMED: &[(&str, char)] = &[
    ("amp", '&'),
    ("lt", '<'),
    ("gt", '>'),
    ("quot", '"'),
    ("apos", '\''),
    ("nbsp", '\u{a0}'),
    ("ndash", '–'),
    ("mdash", '—'),
    ("hellip", '…'),
    ("lsquo", '‘'),
    ("rsquo", '’'),
    ("sbquo", '‚'),
    ("ldquo", '“'),
    ("rdquo", '”'),
    ("bdquo", '„'),
    ("laquo", '«'),
    ("raquo", '»'),
    ("copy", '©'),
    ("reg", '®'),
    ("trade", '™'),
    ("deg", '°'),
    ("middot", '·'),
    ("bull", '•'),
    ("sect", '§'),
    ("para", '¶'),
    ("times", '×'),
    ("divide", '÷'),
    ("euro", '€'),
    ("pound", '£'),
    ("yen", '¥'),
    ("cent", '¢'),
    ("frac12", '½'),
    ("frac14", '¼'),
    ("frac34", '¾'),
    ("iexcl", '¡'),
    ("iquest", '¿'),
    ("dagger", '†'),
    ("Dagger", '‡'),
    ("shy", '\u{ad}'),
    ("ensp", '\u{2002}'),
    ("emsp", '\u{2003}'),
    ("thinsp", '\u{2009}'),
    ("zwnj", '\u{200c}'),
    ("zwj", '\u{200d}'),
    ("agrave", 'à'),
    ("aacute", 'á'),
    ("acirc", 'â'),
    ("atilde", 'ã'),
    ("auml", 'ä'),
    ("aring", 'å'),
    ("aelig", 'æ'),
    ("ccedil", 'ç'),
    ("egrave", 'è'),
    ("eacute", 'é'),
    ("ecirc", 'ê'),
    ("euml", 'ë'),
    ("igrave", 'ì'),
    ("iacute", 'í'),
    ("icirc", 'î'),
    ("iuml", 'ï'),
    ("ntilde", 'ñ'),
    ("ograve", 'ò'),
    ("oacute", 'ó'),
    ("ocirc", 'ô'),
    ("otilde", 'õ'),
    ("ouml", 'ö'),
    ("oslash", 'ø'),
    ("oelig", 'œ'),
    ("ugrave", 'ù'),
    ("uacute", 'ú'),
    ("ucirc", 'û'),
    ("uuml", 'ü'),
    ("yacute", 'ý'),
    ("yuml", 'ÿ'),
    ("szlig", 'ß'),
    ("Agrave", 'À'),
    ("Aacute", 'Á'),
    ("Acirc", 'Â'),
    ("Auml", 'Ä'),
    ("Aring", 'Å'),
    ("AElig", 'Æ'),
    ("Ccedil", 'Ç'),
    ("Egrave", 'È'),
    ("Eacute", 'É'),
    ("Ecirc", 'Ê'),
    ("Ntilde", 'Ñ'),
    ("Oacute", 'Ó'),
    ("Ouml", 'Ö'),
    ("Oslash", 'Ø'),
    ("Uacute", 'Ú'),
    ("Uuml", 'Ü'),
];

/// Text with its character references written out.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        // The longest name here has six letters; a number has at most eight.
        let end = rest.bytes().take(12).position(|it| it == b';');
        let found = end.and_then(|end| reference(&rest[1..end]).map(|it| (it, end)));
        let len = match found {
            Some((letter, end)) => {
                out.push(letter);
                end + 1
            }
            None => {
                out.push('&');
                1
            }
        };
        rest = &rest[len..];
    }
    out.push_str(rest);
    out
}

fn reference(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let hex = number.strip_prefix(['x', 'X']);
        let number = match hex {
            Some(hex) => u32::from_str_radix(hex, 16),
            None => number.parse(),
        };
        return char::from_u32(number.ok()?).filter(|it| !it.is_control() || *it == '\n');
    }
    let named = NAMED.iter().find(|(own, _)| *own == name);
    named.map(|(_, letter)| *letter)
}

/// The value of an attribute of an element that opens.
pub fn attribute<'a>(attributes: &'a [(String, String)], name: &str) -> Option<&'a str> {
    let found = attributes.iter().find(|(own, _)| own == name);
    found.map(|(_, value)| value.trim())
}

/// A piece of text of one look.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub strong: bool,
    pub emphasis: bool,
    pub code: bool,
    pub strike: bool,
    pub link: Option<String>,
}

impl Run {
    fn looks_like(&self, other: &Self) -> bool {
        let looks = |run: &Self| (run.strong, run.emphasis, run.code, run.strike);
        looks(self) == looks(other) && self.link == other.link
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Heading(u8, Vec<Run>),
    Paragraph(Vec<Run>),
    Quote(Vec<Run>),
    /// An item of a list: its number, or none for a dot, and its text.
    Item(Option<u32>, Vec<Run>),
    Code(String),
    Rule,
    /// A picture of the book: the address in the markup, and its words.
    Picture(String, String),
}

/// A chapter with more than this, or with more boxes in each other, is not
/// laid out.
const MOST_BLOCKS: usize = 50_000;
const MOST_DEPTH: usize = 200;
pub const TOO_LARGE: &str = "This chapter is too large to show.";

/// Elements that go with everything in them: their words are no text of the
/// book, or they load, ask or run something.
fn is_dropped(name: &str) -> bool {
    matches!(
        name,
        "applet"
            | "audio"
            | "button"
            | "canvas"
            | "datalist"
            | "dialog"
            | "fieldset"
            | "form"
            | "frameset"
            | "head"
            | "iframe"
            | "label"
            | "legend"
            | "map"
            | "marquee"
            | "math"
            | "meter"
            | "noembed"
            | "noframes"
            | "noscript"
            | "object"
            | "optgroup"
            | "option"
            | "output"
            | "portal"
            | "progress"
            | "rp"
            | "script"
            | "select"
            | "slot"
            | "style"
            | "svg"
            | "template"
            | "textarea"
            | "title"
            | "video"
            | "xmp"
    )
}

/// Elements without an end of their own in HTML.
fn is_empty(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "frame"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn starts_block(name: &str) -> bool {
    matches!(
        name,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "body"
            | "caption"
            | "dd"
            | "div"
            | "dl"
            | "dt"
            | "figcaption"
            | "figure"
            | "footer"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "li"
            | "main"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "table"
            | "tbody"
            | "tfoot"
            | "thead"
            | "tr"
            | "ul"
    )
}

#[derive(Default)]
struct Reader {
    blocks: Vec<Block>,
    runs: Vec<Run>,
    /// The elements that are open, from the outside in.
    open: Vec<String>,
    links: Vec<Option<String>>,
    /// The number of the next item of each open list; none for dots.
    lists: Vec<Option<u32>>,
    item: Option<Option<u32>>,
}

impl Reader {
    fn within(&self, names: &[&str]) -> bool {
        self.open.iter().any(|it| names.contains(&it.as_str()))
    }

    fn text(&mut self, text: &str) {
        let code = self.within(&["pre"]);
        let run = Run {
            text: String::new(),
            strong: self.within(&["b", "strong", "th", "dt"]),
            emphasis: self.within(&["i", "em", "cite", "dfn", "var"]),
            code: self.within(&["code", "kbd", "samp", "tt"]) && !code,
            strike: self.within(&["del", "s", "strike"]),
            link: self.links.last().cloned().flatten(),
        };
        let mut words = String::new();
        let mut ends_in_space = self
            .runs
            .last()
            .is_none_or(|it| it.text.ends_with([' ', '\n']));
        for letter in text.chars() {
            match letter {
                '\r' if code => {}
                _ if code && (!letter.is_control() || matches!(letter, '\n' | '\t')) => {
                    words.push(letter);
                }
                ' ' | '\n' | '\t' | '\r' | '\u{c}' => {
                    if !ends_in_space {
                        words.push(' ');
                    }
                    ends_in_space = true;
                }
                _ if letter.is_control() => {}
                _ => {
                    words.push(letter);
                    ends_in_space = false;
                }
            }
        }
        if words.is_empty() {
            return;
        }
        match self.runs.last_mut() {
            Some(last) if last.looks_like(&run) => last.text.push_str(&words),
            _ => self.runs.push(Run { text: words, ..run }),
        }
    }

    /// The text so far becomes a block of the kind that is open.
    fn finish(&mut self) {
        let mut runs = std::mem::take(&mut self.runs);
        if self.within(&["pre"]) {
            let text: String = runs.iter().map(|run| run.text.as_str()).collect();
            if !text.trim().is_empty() {
                self.blocks
                    .push(Block::Code(text.trim_matches('\n').into()));
            }
            return;
        }
        if let Some(last) = runs.last_mut() {
            last.text.truncate(last.text.trim_end().len());
        }
        runs.retain(|run| !run.text.is_empty());
        if runs.is_empty() {
            return;
        }
        let heading = self
            .open
            .iter()
            .rev()
            .find_map(|name| match name.as_bytes() {
                [b'h', level @ b'1'..=b'6'] => Some(level - b'0'),
                _ => None,
            });
        self.blocks.push(match (heading, self.item.take()) {
            (Some(level), _) => Block::Heading(level, runs),
            (None, Some(number)) => Block::Item(number, runs),
            (None, None) if self.within(&["blockquote"]) => Block::Quote(runs),
            (None, None) => Block::Paragraph(runs),
        });
    }

    /// Ends the innermost of these that is open and not outside of `within`.
    /// Many books leave out the end of a paragraph or an item.
    fn ends(&mut self, names: &[&str], within: &[&str]) {
        let known = |it: &&String| names.contains(&it.as_str()) || within.contains(&it.as_str());
        let innermost = self.open.iter().rev().find(known).cloned();
        if let Some(name) = innermost.filter(|it| names.contains(&it.as_str())) {
            self.closes(&name);
        }
    }

    fn opens(&mut self, name: String, attributes: &[(String, String)], closed: bool) {
        match name.as_str() {
            "li" => self.ends(&["li"], &["ol", "ul"]),
            "dt" | "dd" => self.ends(&["dt", "dd"], &["dl"]),
            "td" | "th" => self.ends(&["td", "th"], &["tr", "table"]),
            "tr" => self.ends(&["tr"], &["table"]),
            _ => {}
        }
        if starts_block(&name) || name == "hr" {
            self.ends(&["p"], &["td", "th", "li", "div", "blockquote", "table"]);
        }
        match name.as_str() {
            "br" => {
                // In the look of the words before it, when there are some.
                let ends = self.runs.last().map(|last| Run {
                    text: "\n".into(),
                    ..last.clone()
                });
                self.runs.extend(ends);
            }
            "hr" => {
                self.finish();
                self.blocks.push(Block::Rule);
            }
            "img" | "image" => {
                let source = attribute(attributes, "src").or(attribute(attributes, "xlink:href"));
                if let Some(source) = source.filter(|it| !it.is_empty()) {
                    self.finish();
                    let words = attribute(attributes, "alt").unwrap_or_default();
                    self.blocks
                        .push(Block::Picture(source.into(), words.into()));
                }
            }
            "ol" => {
                self.finish();
                let start = attribute(attributes, "start").and_then(|it| it.parse().ok());
                self.lists.push(Some(start.unwrap_or(1)));
            }
            "ul" => {
                self.finish();
                self.lists.push(None);
            }
            "li" => {
                self.finish();
                let number = self.lists.last_mut().and_then(|next| {
                    let number = *next;
                    *next = next.map(|it| it.saturating_add(1));
                    number
                });
                self.item = Some(number);
            }
            // The cells of a line stand beside each other.
            "td" | "th" if !self.runs.is_empty() => self.text(" · "),
            name if starts_block(name) => self.finish(),
            _ => {}
        }
        if is_empty(&name) || closed {
            return;
        }
        if name == "a" {
            let link = attribute(attributes, "href").and_then(web_address);
            self.links.push(link);
        }
        self.open.push(name);
    }

    fn closes(&mut self, name: &str) {
        let Some(at) = self.open.iter().rposition(|it| it == name) else {
            return;
        };
        if self.open[at..].iter().any(|it| starts_block(it)) {
            self.finish();
        }
        for closed in self.open.split_off(at) {
            match closed.as_str() {
                "a" => drop(self.links.pop()),
                "ol" | "ul" => drop(self.lists.pop()),
                "li" => self.item = None,
                _ => {}
            }
        }
    }
}

/// An address that Home may open after its own question.
fn web_address(address: &str) -> Option<String> {
    let (scheme, rest) = address.split_once("://")?;
    let address = format!("{}://{rest}", scheme.to_ascii_lowercase());
    check_link(&address).is_ok().then_some(address)
}

/// The chapter as blocks, in the order of its text.
pub fn blocks(markup: &str) -> Result<Vec<Block>, &'static str> {
    let mut reader = Reader::default();
    // How many elements of the dropped kind are open around this place.
    let mut dropped: Vec<String> = Vec::new();
    for token in tokens(markup) {
        let many = reader.blocks.len() + reader.runs.len() > MOST_BLOCKS;
        if many || reader.open.len() > MOST_DEPTH || dropped.len() > MOST_DEPTH {
            return Err(TOO_LARGE);
        }
        match token {
            Token::Open { name, closed, .. } if !dropped.is_empty() => {
                if name == "body" && dropped == ["head"] {
                    // Its end was left out.
                    dropped.clear();
                } else if !closed && dropped.last() == Some(&name) {
                    dropped.push(name);
                }
            }
            Token::Close(name) if !dropped.is_empty() => {
                if dropped.last() == Some(&name) {
                    dropped.pop();
                }
            }
            Token::Text(_) if !dropped.is_empty() => {}
            Token::Open { name, closed, .. } if is_dropped(&name) => {
                if !closed {
                    dropped.push(name);
                }
            }
            Token::Open {
                name,
                attributes,
                closed,
            } => reader.opens(name, &attributes, closed),
            Token::Close(name) => reader.closes(&name),
            Token::Text(text) => reader.text(&text),
        }
    }
    reader.finish();
    Ok(reader.blocks.into_iter().flat_map(cut).collect())
}

/// The most text of one element, and the most looks in it. Home takes a little
/// more of both.
const MOST_WORDS: usize = 48 * 1024;
const MOST_RUNS: usize = 500;

/// The front of a text that has at most `most` bytes, and what is behind it.
fn front(text: &str, most: usize) -> (&str, &str) {
    let mut end = text.len().min(most);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.split_at(end)
}

fn cut_runs(runs: Vec<Run>) -> Vec<Vec<Run>> {
    let mut parts = vec![Vec::new()];
    let mut words = 0;
    for run in runs {
        let mut rest = run.text.as_str();
        while !rest.is_empty() {
            if words >= MOST_WORDS || parts.last().is_some_and(|it| it.len() >= MOST_RUNS) {
                parts.push(Vec::new());
                words = 0;
            }
            // Room for less than one letter is room for none.
            let (text, more) = front(rest, (MOST_WORDS - words).max(4));
            let text = text.to_owned();
            (words, rest) = (words + text.len(), more);
            let part = parts.last_mut().expect("a part");
            part.push(Run {
                text,
                ..run.clone()
            });
        }
    }
    parts
}

/// A paragraph that is too long for one element becomes several.
fn cut(block: Block) -> Vec<Block> {
    let each = |runs, make: fn(Vec<Run>) -> Block| cut_runs(runs).into_iter().map(make).collect();
    match block {
        Block::Paragraph(runs) => each(runs, Block::Paragraph),
        Block::Quote(runs) => each(runs, Block::Quote),
        Block::Heading(level, runs) => {
            // What goes on for so long is no heading.
            let short = runs.len() <= MOST_RUNS
                && runs.iter().map(|run| run.text.len()).sum::<usize>() <= 1_000;
            match short {
                true => vec![Block::Heading(level, runs)],
                false => each(runs, Block::Paragraph),
            }
        }
        Block::Item(number, runs) => {
            let mut parts = cut_runs(runs).into_iter();
            let first = parts.next().map(|runs| Block::Item(number, runs));
            first
                .into_iter()
                .chain(parts.map(Block::Paragraph))
                .collect()
        }
        Block::Code(text) => {
            let mut parts = Vec::new();
            let mut rest = text.as_str();
            while !rest.is_empty() {
                let (part, more) = front(rest, MOST_WORDS);
                parts.push(Block::Code(part.into()));
                rest = more;
            }
            parts
        }
        block => vec![block],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(runs: &[Run]) -> String {
        runs.iter().map(|run| run.text.as_str()).collect()
    }

    fn told(markup: &str) -> Vec<String> {
        let blocks = blocks(markup).unwrap().into_iter();
        let told = blocks.map(|block| match block {
            Block::Heading(level, runs) => format!("h{level} {}", words(&runs)),
            Block::Paragraph(runs) => format!("p {}", words(&runs)),
            Block::Quote(runs) => format!("q {}", words(&runs)),
            Block::Item(Some(number), runs) => format!("{number}. {}", words(&runs)),
            Block::Item(None, runs) => format!("- {}", words(&runs)),
            Block::Code(text) => format!("c {text}"),
            Block::Rule => "--".into(),
            Block::Picture(source, alt) => format!("[{source}|{alt}]"),
        });
        told.collect()
    }

    #[test]
    fn a_chapter_becomes_its_blocks() {
        let chapter = r#"<?xml version="1.0"?><!DOCTYPE html>
            <html xmlns="x"><head><title>No text</title><style>p { a: b }</style></head><body>
            <h1>One &amp; only</h1><p>First <b>strong</b>,
              then <i>leaning</i>&#8212;done.</p><hr/>
            <blockquote><p>Said so.</p></blockquote>
            <ul><li>dot</li><li><p>two</p></li></ul><ol start="4"><li>four</li><li>five</li></ol>
            <p>Before<img src="a.png" alt="A tree"/>after</p>
            <pre>  let a = 1;
  b();</pre><table><tr><th>Name</th><td>Ada</td></tr><tr><td>Age</td><td>36</td></tr></table>
            <p>Line<br/>break</p></body></html>"#;
        let expected = [
            "h1 One & only",
            "p First strong, then leaning—done.",
            "--",
            "q Said so.",
            "- dot",
            "- two",
            "4. four",
            "5. five",
            "p Before",
            "[a.png|A tree]",
            "p after",
            "c   let a = 1;\n  b();",
            "p Name · Ada",
            "p Age · 36",
            "p Line\nbreak",
        ];
        assert_eq!(told(chapter), expected);
    }

    #[test]
    fn what_could_run_ask_or_load_is_gone_with_its_words() {
        let chapter =
            "<body>a<script>if (a < b) { '</p>' }</script><style>x</style><svg><a>s</a></svg>\
            <form>f<form>g</form>h</form><iframe src='x'>i</iframe><object>o</object><math>m</math>\
            <video>v</video><input value='n'><link href='l'>b<noscript>w</noscript></body>";
        assert_eq!(told(chapter), ["p ab"]);
        assert_eq!(
            told("<unknown>keeps <other>its</other> words</unknown>"),
            ["p keeps its words"]
        );
    }

    #[test]
    fn styles_and_links_stay_with_their_words() {
        let blocks = blocks(
            "<p>a <strong>b <em>c</em></strong> <code>d</code> <del>e</del> \
             <a href='https://example.org/x'>f</a> <a href='chapter2.html'>g</a> \
             <a href='java&#9;script:x'>h</a> <a href=' HTTPS://A.B/ '>i</a></p>",
        );
        let Ok([Block::Paragraph(runs)]) = blocks.as_deref() else {
            panic!("one paragraph");
        };
        let run = |text: &str| runs.iter().find(|run| run.text.trim() == text).unwrap();
        assert!(run("b").strong && !run("b").emphasis);
        assert!(run("c").strong && run("c").emphasis);
        assert!(run("d").code && run("e").strike);
        assert_eq!(run("f").link.as_deref(), Some("https://example.org/x"));
        assert_eq!(run("i").link.as_deref(), Some("https://A.B/"));
        let rest: Vec<_> = runs.iter().filter(|run| run.link.is_none()).collect();
        assert!(rest
            .iter()
            .any(|run| run.text.contains('g') && run.text.contains('h')));
    }

    #[test]
    fn broken_markup_is_text_and_never_an_end() {
        for markup in [
            "<",
            "<<",
            "<p",
            "<p a",
            "<p a=",
            "<p a='",
            "<p a=b",
            "</",
            "</p>",
            "<!--",
            "<![CDATA[x",
            "<!",
            "<?",
            "&",
            "&#",
            "&#x110000;",
            "&#0;",
            "a < b > c",
            "<p =>x</p>",
            "<p ==\"\">x",
            "<ü>x</ü>",
            "<a/ b/>x",
            "<style>x",
            "<svg><svg></svg>x",
            "</b></i>x",
        ] {
            let _ = blocks(markup);
            for end in (0..markup.len()).filter(|end| markup.is_char_boundary(*end)) {
                let _ = blocks(&markup[..end]);
            }
        }
        assert_eq!(
            told("a < b & c &unknown; &lt;p&gt;"),
            ["p a < b & c &unknown; <p>"]
        );
        assert_eq!(told("one<p>two<p>three"), ["p one", "p two", "p three"]);
        let loose = "<head><title>no</title><body><p>a<ul><li>b<li>c<ol><li>d</ol>e</ul>\
            <table><tr><td>f<td>g<tr><td>h</table><dl><dt>i<dd>j</dl>";
        let expected = [
            "p a", "- b", "- c", "1. d", "p e", "p f · g", "p h", "p i", "p j",
        ];
        assert_eq!(told(loose), expected);
        // Ten thousand ends left out are no ten thousand boxes in each other.
        assert_eq!(blocks(&"<p>x".repeat(10_000)).unwrap().len(), 10_000);
        assert_eq!(blocks(&"x<b/>".repeat(20_000)).unwrap().len(), 1);
    }

    #[test]
    fn a_long_paragraph_becomes_several_that_home_takes() {
        let words = "äbc ".repeat(40_000);
        let markup =
            format!("<p>{words}</p><pre>{words}</pre><h1>{words}</h1><ol><li>{words}</li></ol>");
        let blocks = blocks(&markup).unwrap();
        let mut all = String::new();
        let mut items = 0;
        for block in &blocks {
            let text = match block {
                Block::Paragraph(runs) => super::tests::words(runs),
                Block::Item(_, runs) => {
                    items += 1;
                    super::tests::words(runs)
                }
                Block::Code(text) => text.clone(),
                other => panic!("{other:?}"),
            };
            assert!(text.len() <= MOST_WORDS + 4);
            all.push_str(&text);
        }
        assert_eq!(items, 1);
        assert_eq!(all.matches("äbc").count(), 160_000);
        let many = "<p>".to_string() + &"a<b>b</b>".repeat(3_000);
        let parts = super::blocks(&many).unwrap();
        assert_eq!(parts.len(), 12);
        assert_eq!(told(&many).concat().matches("ab").count(), 3_000);
    }

    #[test]
    fn a_chapter_without_an_end_is_refused() {
        let deep = "<div>".repeat(MOST_BLOCKS + 2);
        assert_eq!(blocks(&deep), Err(TOO_LARGE));
        let long = "<p>x</p>".repeat(MOST_BLOCKS + 2);
        assert_eq!(blocks(&long), Err(TOO_LARGE));
    }
}
