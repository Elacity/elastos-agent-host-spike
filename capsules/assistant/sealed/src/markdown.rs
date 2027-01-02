//! An answer as a person reads it. Models write Markdown; this takes the same
//! part of it apart as today's page: headings, lists in lists, quotes, tables,
//! code, formulas and links. Everything else stays the letters it is, and
//! nothing in it can become a program or an address of its own.

use crate::data;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Look {
    pub strong: bool,
    pub emphasis: bool,
    pub code: bool,
    pub strike: bool,
    pub quiet: bool,
    pub formula: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Piece {
    pub text: String,
    pub look: Look,
    pub link: Option<String>,
}

pub type Line = Vec<Piece>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub words: Line,
    pub below: Vec<Block>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Heading(u8, Line),
    Paragraph(Line),
    Code {
        language: String,
        text: String,
    },
    Quote(Line),
    /// With `first`, the items have numbers.
    List {
        first: Option<u64>,
        items: Vec<Item>,
    },
    Table {
        head: Vec<Line>,
        rows: Vec<Vec<Line>>,
    },
    /// In letters, or as it was written.
    Formula(Piece),
    Rule,
}

const CODE: Look = Look {
    strong: false,
    emphasis: false,
    code: true,
    strike: false,
    quiet: false,
    formula: false,
};

impl Piece {
    pub fn plain(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            text,
            ..Self::default()
        }
    }

    pub fn quiet(text: impl Into<String>) -> Self {
        let look = Look {
            quiet: true,
            ..Look::default()
        };
        Self {
            text: text.into(),
            look,
            link: None,
        }
    }

    /// A formula in letters. One with signs that nobody can write so stays as
    /// it is, and looks like code.
    fn formula(tex: &str, look: Look) -> Self {
        let tex = tex.trim();
        match crate::formula::readable(tex) {
            Some(text) => Self::with(
                &text,
                Look {
                    emphasis: true,
                    ..look
                },
            ),
            None => Self::with(
                tex,
                Look {
                    formula: true,
                    ..look
                },
            ),
        }
    }

    fn with(text: &str, look: Look) -> Self {
        Self {
            text: text.into(),
            look,
            link: None,
        }
    }
}

fn push(out: &mut Line, text: &str, look: Look) {
    if text.is_empty() {
        return;
    }
    match out.last_mut() {
        Some(last) if last.look == look && last.link.is_none() => last.text.push_str(text),
        _ => out.push(Piece::with(text, look)),
    }
}

/// What stands between `open` and `close` at the start of `text`, and how long
/// all of it is.
fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<(&'a str, usize)> {
    let rest = text.strip_prefix(open)?;
    let end = rest.find(close)?;
    (end > 0).then_some((&rest[..end], open.len() + end + close.len()))
}

/// `$x$` is a formula, `$5 and $10` is money: no space inside the signs, and no
/// digit after the second one.
fn dollars(text: &str) -> Option<(&str, usize)> {
    let (inside, len) = between(text, "$", "$")?;
    let edge = |ch: Option<char>| ch.is_some_and(|ch| !ch.is_whitespace());
    let digit = text[len..].starts_with(|ch: char| ch.is_ascii_digit());
    let ok = edge(inside.chars().next())
        && edge(inside.chars().last())
        && !inside.contains('\n')
        && !digit;
    ok.then_some((inside, len))
}

fn formula(text: &str) -> Option<(&str, usize)> {
    between(text, "\\(", "\\)")
        .or_else(|| between(text, "\\[", "\\]"))
        .or_else(|| between(text, "$$", "$$"))
        .or_else(|| dollars(text))
}

fn link(text: &str) -> Option<(&str, &str, usize)> {
    let rest = text.strip_prefix('[')?;
    let mut depth = 0;
    let mut close = None;
    for (at, ch) in rest.char_indices() {
        match ch {
            '[' => depth += 1,
            ']' if depth == 0 => {
                close = Some(at);
                break;
            }
            ']' => depth -= 1,
            '\n' => return None,
            _ => {}
        }
    }
    let close = close.filter(|close| *close > 0)?;
    let (address, len) = between(&rest[close + 1..], "(", ")")?;
    data::is_web_address(address).then_some((&rest[..close], address, 1 + close + 1 + len))
}

/// The words of one line or paragraph.
pub fn inline(text: &str) -> Line {
    let mut out = Line::new();
    words(text, Look::default(), 0, &mut out);
    out
}

/// `**a *b***` ends with the last of its signs.
fn strong(rest: &str) -> Option<(&str, usize)> {
    let (inside, len) = between(rest, "**", "**")?;
    let more = rest[len..].len() - rest[len..].trim_start_matches('*').len();
    match more {
        0 => Some((inside, len)),
        more => Some((&rest[2..len + more - 2], len + more)),
    }
}

/// The special thing that starts here: how long it is, and its pieces.
fn special(before: &str, rest: &str, look: Look, depth: u8) -> Option<(usize, Line)> {
    let mut out = Line::new();
    if rest.starts_with('`') {
        let ticks = &rest[..rest.len() - rest.trim_start_matches('`').len()];
        let (code, len) = between(rest, ticks, ticks)?;
        push(
            &mut out,
            code.trim_matches(' '),
            Look { code: true, ..look },
        );
        return Some((len, out));
    }
    if rest.starts_with(['\\', '$']) {
        if let Some((tex, len)) = formula(rest) {
            out.push(Piece::formula(tex, look));
            return Some((len, out));
        }
        let sign = rest.strip_prefix('\\')?.chars().next()?;
        if !sign.is_ascii_punctuation() {
            return None;
        }
        push(&mut out, &rest[1..2], look);
        return Some((2, out));
    }
    if depth >= 6 {
        return None;
    }
    if rest.starts_with('[') {
        let (label, address, len) = link(rest)?;
        words(label, look, depth + 1, &mut out);
        for piece in &mut out {
            piece.link = Some(address.into());
        }
        return Some((len, out));
    }
    // `2*3*4` is a sum and not an emphasis.
    let word = |ch: Option<char>| ch.is_some_and(char::is_alphanumeric);
    let after = rest.trim_start_matches('*').chars().next();
    if rest.starts_with('*') && word(before.chars().next_back()) && word(after) {
        return None;
    }
    let (inside, len, look) = if let Some((inside, len)) = strong(rest) {
        (
            inside,
            len,
            Look {
                strong: true,
                ..look
            },
        )
    } else if let Some((inside, len)) = between(rest, "~~", "~~") {
        (
            inside,
            len,
            Look {
                strike: true,
                ..look
            },
        )
    } else {
        let (inside, len) = between(rest, "*", "*")?;
        if inside.starts_with(char::is_whitespace) || inside.contains('\n') {
            return None;
        }
        (
            inside,
            len,
            Look {
                emphasis: true,
                ..look
            },
        )
    };
    words(inside, look, depth + 1, &mut out);
    Some((len, out))
}

fn words(text: &str, look: Look, depth: u8, out: &mut Line) {
    let mut from = 0;
    let mut at = 0;
    while let Some(next) = text[at..].find(['`', '\\', '$', '[', '*', '~']) {
        at += next;
        let rest = &text[at..];
        if let Some((len, line)) = special(&text[..at], rest, look, depth) {
            push(out, &text[from..at], look);
            for piece in line {
                match piece.link.is_some() || piece.look.formula {
                    true => out.push(piece),
                    false => push(out, &piece.text, piece.look),
                }
            }
            at += len;
            from = at;
            continue;
        }
        // Signs that never close are letters, all of them that stand together.
        let sign = rest.chars().next().unwrap_or_default();
        at += rest.len() - rest.trim_start_matches(sign).len();
    }
    push(out, &text[from..], look);
}

struct Marker<'a> {
    indent: usize,
    number: Option<u64>,
    words: &'a str,
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn marker(line: &str) -> Option<Marker<'_>> {
    let indent = indent(line);
    let rest = &line[indent..];
    if let Some(words) = rest.strip_prefix(['-', '*', '+']) {
        let words = words.strip_prefix([' ', '\t'])?;
        return Some(Marker {
            indent,
            number: None,
            words,
        });
    }
    let digits = rest.len()
        - rest
            .trim_start_matches(|ch: char| ch.is_ascii_digit())
            .len();
    if !(1..=9).contains(&digits) {
        return None;
    }
    let words = rest[digits..]
        .strip_prefix(['.', ')'])?
        .strip_prefix([' ', '\t'])?;
    let number = rest[..digits].parse().ok();
    Some(Marker {
        indent,
        number,
        words,
    })
}

fn heading(line: &str) -> Option<(u8, &str)> {
    let line = line.trim();
    let level = line.len() - line.trim_start_matches('#').len();
    let words = line[level..].strip_prefix(' ')?;
    let words = words.trim().trim_end_matches('#').trim_end();
    (1..=6).contains(&level).then_some((level as u8, words))
}

fn is_rule(line: &str) -> bool {
    let line: String = line.split_whitespace().collect();
    line.len() >= 3
        && ["-", "*", "_"]
            .iter()
            .any(|sign| line.replace(sign, "").is_empty())
}

/// The marks and the language of a fence.
fn fence(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    let sign = line.chars().next().filter(|ch| matches!(ch, '`' | '~'))?;
    let len = line.len() - line.trim_start_matches(sign).len();
    let language = line[len..].trim();
    (len >= 3 && !language.contains('`')).then_some((&line[..len], language))
}

fn divides(line: &str) -> bool {
    line.contains('-')
        && line.contains('|')
        && line
            .chars()
            .all(|ch| matches!(ch, '|' | '-' | ':') || ch.is_whitespace())
}

fn cells(line: &str) -> Vec<Line> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let line = line.strip_suffix('|').unwrap_or(line);
    line.split('|').map(|cell| inline(cell.trim())).collect()
}

fn starts_block(line: &str, next: Option<&&str>) -> bool {
    let trimmed = line.trim_start();
    heading(line).is_some()
        || marker(line).is_some()
        || fence(line).is_some()
        || is_rule(line)
        || trimmed.starts_with('>')
        || trimmed.starts_with("\\[")
        || trimmed.starts_with("$$")
        || line.contains('|') && next.is_some_and(|next| divides(next))
}

/// The blocks of a text. One that is still being written is fine too: code
/// whose end is not there yet is code.
pub fn blocks(text: &str) -> Vec<Block> {
    let text = text.replace("\r\n", "\n");
    let lines: Vec<&str> = text.split('\n').collect();
    parse(&lines, 0)
}

fn ends_at(lines: &[&str], from: usize, end: impl Fn(&str) -> bool) -> usize {
    let found = lines[from..].iter().position(|line| end(line));
    found.map_or(lines.len(), |found| from + found)
}

fn parse(lines: &[&str], depth: u8) -> Vec<Block> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let line = lines[at];
        if line.trim().is_empty() {
            at += 1;
        } else if let Some((marks, language)) = fence(line) {
            let closes = |line: &str| {
                fence(line).is_some_and(|(end, more)| more.is_empty() && end.starts_with(marks))
            };
            let end = ends_at(lines, at + 1, closes);
            let skip = indent(line);
            let code: Vec<&str> = lines[at + 1..end]
                .iter()
                .map(|line| &line[indent(line).min(skip)..])
                .collect();
            let (language, text) = (language.into(), code.join("\n"));
            out.push(Block::Code { language, text });
            at = end + 1;
        } else if line.contains('|') && lines.get(at + 1).is_some_and(|next| divides(next)) {
            let head = cells(line);
            let end = ends_at(lines, at + 2, |line| !line.contains('|'));
            let rows = lines[at + 2..end].iter().map(|line| cells(line)).collect();
            out.push(Block::Table { head, rows });
            at = end;
        } else if let Some((tex, next)) = formula_block(lines, at) {
            out.push(Block::Formula(Piece::formula(&tex, Look::default())));
            at = next;
        } else if let Some((level, words)) = heading(line) {
            out.push(Block::Heading(level, inline(words)));
            at += 1;
        } else if is_rule(line) {
            out.push(Block::Rule);
            at += 1;
        } else if let Some(first) = marker(line).filter(|_| depth < 6) {
            let (list, next) = list(lines, at, first, depth);
            out.push(list);
            at = next;
        } else if line.trim_start().starts_with('>') {
            let end = ends_at(lines, at, |line| !line.trim_start().starts_with('>'));
            let quote: Vec<&str> = lines[at..end]
                .iter()
                .map(|line| line.trim_start().trim_start_matches('>').trim_start())
                .collect();
            out.push(Block::Quote(inline(quote.join("\n").trim())));
            at = end;
        } else {
            // The first line is taken whatever it is, so this always goes on.
            let end = (at + 1..lines.len())
                .find(|&end| {
                    lines[end].trim().is_empty() || starts_block(lines[end], lines.get(end + 1))
                })
                .unwrap_or(lines.len());
            out.push(Block::Paragraph(inline(lines[at..end].join("\n").trim())));
            at = end;
        }
    }
    out
}

/// `\[ … \]` or `$$ … $$` that stands on lines of its own.
fn formula_block(lines: &[&str], at: usize) -> Option<(String, usize)> {
    let line = lines[at].trim();
    let signs = [("\\[", "\\]"), ("$$", "$$")];
    let (open, close) = signs.into_iter().find(|(open, _)| line.starts_with(open))?;
    let first = &line[open.len()..];
    let rest = lines[at + 1..].iter().copied();
    let mut tex = Vec::new();
    for (index, line) in std::iter::once(first).chain(rest).enumerate() {
        match line.find(close) {
            Some(end) if line[end + close.len()..].trim().is_empty() => {
                tex.push(&line[..end]);
                let tex = tex.join("\n").trim().to_string();
                return (!tex.is_empty()).then_some((tex, at + index + 1));
            }
            Some(_) => return None,
            None => tex.push(line),
        }
    }
    None
}

fn list(lines: &[&str], start: usize, first: Marker, depth: u8) -> (Block, usize) {
    let numbered = first.number.is_some();
    let same =
        |marker: &Marker| marker.indent == first.indent && marker.number.is_some() == numbered;
    let mut items = Vec::new();
    let mut at = start;
    while let Some(own) = lines
        .get(at)
        .and_then(|line| marker(line))
        .filter(|own| same(own))
    {
        // Everything that stands deeper belongs to the item, also after an
        // empty line, and so does a line right below it.
        let mut below: Vec<&str> = Vec::new();
        let mut words = vec![own.words];
        at += 1;
        while at < lines.len() {
            let line = lines[at];
            let plain = below.is_empty() && !starts_block(line, lines.get(at + 1));
            if line.trim().is_empty() {
                let next = lines[at..].iter().find(|line| !line.trim().is_empty());
                if next.is_none_or(|next| indent(next) <= first.indent) {
                    break;
                }
                below.push("");
            } else if plain {
                words.push(line);
            } else if indent(line) > first.indent {
                below.push(line);
            } else {
                break;
            }
            at += 1;
        }
        let words: Vec<&str> = words.iter().map(|line| line.trim()).collect();
        let words = inline(words.join("\n").trim());
        let below = parse(&below, depth + 1);
        items.push(Item { words, below });
        // An empty line between two items does not end the list.
        let next = (at..lines.len()).find(|&next| !lines[next].trim().is_empty());
        if let Some(next) = next {
            if marker(lines[next]).is_some_and(|next| same(&next)) {
                at = next;
            }
        }
    }
    let first = first.number;
    (Block::List { first, items }, at)
}

/// The letters of a line, for a place that shows no style.
pub fn letters(line: &[Piece]) -> String {
    line.iter().map(|piece| piece.text.as_str()).collect()
}

pub fn table_as_text(head: &[Line], rows: &[Vec<Line>]) -> String {
    let texts = |cells: &[Line]| -> Vec<String> {
        cells
            .iter()
            .map(|cell| letters(cell).replace('\n', " "))
            .collect()
    };
    let mut all = vec![texts(head)];
    all.extend(rows.iter().map(|row| texts(row)));
    let columns = all.iter().map(Vec::len).max().unwrap_or(0);
    let mut wide = vec![0; columns];
    for row in &all {
        for (column, cell) in row.iter().enumerate() {
            wide[column] = wide[column].max(cell.chars().count()).min(60);
        }
    }
    let line = |row: &Vec<String>| {
        let mut line = String::new();
        for (column, cell) in row.iter().enumerate() {
            let room = wide[column].saturating_sub(cell.chars().count());
            line.push_str(cell);
            line.push_str(&" ".repeat(room + 2));
        }
        line.trim_end().to_string()
    };
    let mut lines: Vec<String> = all.iter().map(line).collect();
    let rule: Vec<String> = wide.iter().map(|wide| "─".repeat((*wide).max(1))).collect();
    lines.insert(1, rule.join("  "));
    lines.join("\n")
}

/// On a phone the columns of a wide table do not stand beside each other. Each
/// row is then said with the names of its columns.
pub fn for_phone(blocks: Vec<Block>) -> Vec<Block> {
    let one = |block| match block {
        Block::Table { head, rows } if is_wide(&head, &rows) => {
            let mut said = Line::new();
            for (place, row) in rows.iter().enumerate() {
                push(
                    &mut said,
                    if place > 0 { "\n\n" } else { "" },
                    Look::default(),
                );
                for (column, cell) in row.iter().enumerate() {
                    push(
                        &mut said,
                        if column > 0 { "\n" } else { "" },
                        Look::default(),
                    );
                    if let Some(name) = head.get(column).filter(|_| column > 0) {
                        flat_line(name, |look| look.quiet = true, &mut said);
                        push(&mut said, ": ", Look::default());
                    }
                    flat_line(cell, |look| look.strong |= column == 0, &mut said);
                }
            }
            Block::Paragraph(said)
        }
        other => other,
    };
    blocks.into_iter().map(one).collect()
}

fn is_wide(head: &[Line], rows: &[Vec<Line>]) -> bool {
    let first = table_as_text(head, rows);
    !rows.is_empty() && first.lines().any(|line| line.chars().count() > 38)
}

/// A whole answer in one cell of a list. The answer is `true` when something
/// had to be left out.
pub fn flat(blocks: &[Block], most_pieces: usize, most_bytes: usize) -> (Line, bool) {
    let mut out = Line::new();
    for (index, block) in blocks.iter().enumerate() {
        if index > 0 {
            push(&mut out, "\n\n", Look::default());
        }
        flat_block(block, "", &mut out);
    }
    let mut cut = out.len() > most_pieces;
    out.truncate(most_pieces);
    let mut room = most_bytes;
    out.retain_mut(|piece| {
        if piece.text.len() > room {
            piece.text = data::cut_bytes(&piece.text, room).to_string();
            cut = true;
        }
        room -= piece.text.len();
        !piece.text.is_empty()
    });
    (out, cut)
}

fn flat_line(line: &Line, change: impl Fn(&mut Look), out: &mut Line) {
    for piece in line {
        let mut piece = piece.clone();
        change(&mut piece.look);
        match piece.link.is_some() || piece.look.formula {
            true => out.push(piece),
            false => push(out, &piece.text, piece.look),
        }
    }
}

fn flat_block(block: &Block, before: &str, out: &mut Line) {
    match block {
        Block::Heading(_, line) => flat_line(line, |look| look.strong = true, out),
        Block::Paragraph(line) => flat_line(line, |_| {}, out),
        Block::Quote(line) => {
            out.push(Piece::quiet("│ "));
            flat_line(line, |look| look.emphasis = true, out);
        }
        // A piece of its own, so that Home can show it as one block.
        Block::Code { text, .. } => out.push(Piece::with(text, CODE)),
        Block::Table { head, rows } => out.push(Piece::with(&table_as_text(head, rows), CODE)),
        Block::Formula(formula) => out.push(formula.clone()),
        Block::Rule => out.push(Piece::quiet("———")),
        Block::List { first, items } => {
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    push(out, "\n", Look::default());
                }
                let sign = match first {
                    Some(first) => format!("{before}{}. ", first.saturating_add(index as u64)),
                    None => format!("{before}• "),
                };
                push(out, &sign, Look::default());
                flat_line(&item.words, |_| {}, out);
                for below in &item.below {
                    push(out, "\n", Look::default());
                    flat_block(below, &format!("{before}   "), out);
                }
            }
        }
    }
}

/// A short title from the first question.
pub fn title(question: &str) -> String {
    let mut words = String::new();
    for block in blocks(question) {
        let line = match block {
            Block::Heading(_, line) | Block::Paragraph(line) | Block::Quote(line) => line,
            Block::List { mut items, .. } => items.swap_remove(0).words,
            Block::Formula(formula) => vec![formula],
            Block::Code { .. } | Block::Table { .. } | Block::Rule => continue,
        };
        words.push_str(&letters(&line));
        words.push(' ');
    }
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.is_empty() {
        return crate::workspace::NEW_CHAT.into();
    }
    let ends =
        |at: usize, ch: char| matches!(ch, '.' | '!' | '?') && words[at + 1..].starts_with(' ');
    let end = words.char_indices().find(|(at, ch)| ends(*at, *ch));
    let sentence = end.map_or(words.as_str(), |(at, _)| &words[..=at]);
    let short = (9..=64).contains(&sentence.chars().count());
    let title = if short { sentence } else { &words };
    match title.chars().count() > 42 {
        true => format!("{}…", data::cut(title, 41)),
        false => title.to_string(),
    }
}

const THOUGHTS: [&str; 3] = ["think", "thinking", "analysis"];

/// What stands in `<think>…</think>`, and what a person was meant to read.
/// While an answer is being written, thoughts without an end are thoughts.
pub fn thoughts(text: &str) -> (String, String) {
    let small = text.to_ascii_lowercase();
    let mut open: Option<(usize, usize)> = None;
    for tag in THOUGHTS {
        let start = format!("<{tag}");
        let Some(at) = small.find(&start) else {
            continue;
        };
        let rest = &small[at + start.len()..];
        let Some(end) = rest.find('>') else { continue };
        let named = end == 0 || rest.starts_with(char::is_whitespace);
        if named && open.is_none_or(|(first, _)| at < first) {
            open = Some((at, at + start.len() + end + 1));
        }
    }
    let Some((start, from)) = open else {
        return (String::new(), text.trim().to_string());
    };
    let before = text[..start].trim();
    let mut close: Option<(usize, usize)> = None;
    for tag in THOUGHTS {
        let end = format!("</{tag}>");
        let Some(at) = small[from..].find(&end) else {
            continue;
        };
        if close.is_none_or(|(first, _)| from + at < first) {
            close = Some((from + at, from + at + end.len()));
        }
    }
    let Some((end, rest)) = close else {
        return (text[from..].trim().into(), before.into());
    };
    let mut both = vec![before, text[rest..].trim()];
    both.retain(|part| !part.is_empty());
    (text[from..end].trim().into(), both.join("\n\n"))
}

/// Whether the saved copy of an answer is further along than what comes now
/// of the same answer. Each is its text and its thoughts. While there are only
/// thoughts, they stand in the place of the text.
pub fn further((saved, kept): (&str, &str), (answer, thought): (&str, &str)) -> bool {
    let thinks = thought.is_empty() || thought == answer;
    // The saved copy holds only thoughts, and now the answer is there.
    let was_thought = match kept {
        "" => thought.starts_with(saved),
        _ => saved == kept,
    };
    if !thinks && was_thought {
        return false;
    }
    // The saved copy has its answer, and now only the thoughts before it are here.
    let still_thinks = thinks && !kept.is_empty() && saved != kept && kept.starts_with(answer);
    still_thinks || saved.len() > answer.len() && saved.starts_with(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(text: &str) -> String {
        letters(&flat(&blocks(text), 1000, 65536).0)
    }

    #[test]
    fn words_have_the_style_that_was_written() {
        let line = inline("a **b *c*** `d*e*` ~~f~~ 2*3*4 [site](https://ela.city/a) $5 and $10");
        let find = |text: &str| {
            let piece = line.iter().find(|piece| piece.text == text);
            piece.unwrap_or_else(|| panic!("{text} in {line:?}"))
        };
        assert!(find("b ").look.strong);
        assert!(find("c").look.strong && find("c").look.emphasis);
        assert!(find(" 2*3*4 ").link.is_none());
        assert!(find("d*e*").look.code);
        assert!(find("f").look.strike);
        assert_eq!(find("site").link.as_deref(), Some("https://ela.city/a"));
        assert!(letters(&line).ends_with("$5 and $10"));
        for text in [
            "snake_case_name and a * b * c",
            "2 ** 3",
            "~ about",
            "[a] and [b",
        ] {
            assert_eq!(letters(&inline(text)), text);
        }
        assert_eq!(
            letters(&inline("**never closed and `this`")),
            "**never closed and this"
        );
        assert_eq!(letters(&inline("1\\. \\*no\\*")), "1. *no*");
    }

    #[test]
    fn an_address_that_home_would_refuse_stays_letters() {
        for text in [
            "[x](javascript:alert(1))",
            "[x](http://)",
            "[x](https://a@b.c)",
            "[x](/there)",
            "[](https://a.b)",
        ] {
            let line = inline(text);
            assert!(
                line.iter().all(|piece| piece.link.is_none()),
                "{text}: {line:?}"
            );
            assert_eq!(letters(&line), text);
        }
    }

    #[test]
    fn formulas_are_read_in_letters_or_kept_as_they_are_written() {
        let line = inline("so $a_1*b*c$ and \\(\\odd{x}^2\\)");
        let formulas = line.iter().filter(|piece| piece.look != Look::default());
        let formulas: Vec<(&str, bool)> = formulas
            .map(|piece| (piece.text.as_str(), piece.look.formula))
            .collect();
        assert_eq!(formulas, [("a₁*b*c", false), ("\\odd{x}^2", true)]);
        let whole = blocks("$$\n\\frac{a}{b}\n$$\nend");
        let end = Block::Paragraph(inline("end"));
        let look = Look {
            emphasis: true,
            ..Look::default()
        };
        assert_eq!(whole, [Block::Formula(Piece::with("a/b", look)), end]);
        assert!(matches!(
            &blocks("$$ not closed")[..],
            [Block::Paragraph(_)]
        ));
    }

    #[test]
    fn lists_keep_their_numbers_and_what_belongs_to_an_item() {
        let list = blocks(
            "9. nine\n   more\n\n10. ten\n    - in\n    - it\n\n    ```sh\n    ls\n    ```\n11. last\nafter",
        );
        let [Block::List {
            first: Some(9),
            items,
        }] = &list[..]
        else {
            panic!("{list:?}")
        };
        assert_eq!(items.len(), 3);
        assert_eq!(letters(&items[0].words), "nine\nmore");
        let below = &items[1].below[..];
        assert!(
            matches!(below, [Block::List { first: None, .. }, Block::Code { .. }]),
            "{below:?}"
        );
        assert_eq!(letters(&items[2].words), "last\nafter");
        assert_eq!(shown("- a\n  - b\n- c\n\nd"), "• a\n   • b\n• c\n\nd");
    }

    #[test]
    fn code_is_code_also_before_its_end_is_written() {
        let whole = "é\n```rust\nfn a() {\n    **b**\n}\n```\ny";
        let [_, Block::Code { language, text }, _] = &blocks(whole)[..] else {
            panic!()
        };
        assert_eq!(language, "rust");
        assert_eq!(text, "fn a() {\n    **b**\n}");
        for (end, _) in whole.char_indices() {
            // Every part on the way can be shown.
            let _ = flat(&blocks(&whole[..end]), 1000, 65536);
        }
        let open = blocks("```\nopen");
        assert!(matches!(&open[..], [Block::Code { text, .. }] if text == "open"));
    }

    #[test]
    fn a_table_has_its_cells_and_can_stand_in_one_cell() {
        let text = "| Name | **Age** |\n|---|:-:|\n| Mia | 3 |\n| Tom |\nend";
        let [Block::Table { head, rows }, Block::Paragraph(_)] = &blocks(text)[..] else {
            panic!()
        };
        assert_eq!((head.len(), rows.len()), (2, 2));
        assert_eq!(shown(text), "Name  Age\n────  ───\nMia   3\nTom\n\nend");
        assert_eq!(shown("a | b\nno table"), "a | b\nno table");
    }

    #[test]
    fn a_wide_table_is_said_row_by_row_on_a_phone() {
        let small = "| a | b |\n|---|---|\n| 1 | 2 |";
        assert_eq!(for_phone(blocks(small)), blocks(small));
        let wide = "| Town | What there is to see |\n|---|---|\n| **Bern** | The clock with the bears, every hour |\n| Basel |";
        let said = letters(&flat(&for_phone(blocks(wide)), 1000, 65536).0);
        assert_eq!(
            said,
            "Bern\nWhat there is to see: The clock with the bears, every hour\n\nBasel"
        );
    }

    #[test]
    fn a_long_answer_is_cut_at_a_letter_and_says_so() {
        let (line, cut) = flat(&blocks(&"é".repeat(100)), 10, 101);
        assert!(cut);
        assert_eq!(letters(&line).len(), 100);
        let (line, cut) = flat(&blocks(&"**a** b ".repeat(50)), 10, 1000);
        assert!(cut && line.len() == 10);
    }

    #[test]
    fn titles_are_short_and_never_empty() {
        assert_eq!(title(""), "New chat");
        assert_eq!(title("```\ncode\n```"), "New chat");
        assert_eq!(title("# Plan a **trip**"), "Plan a trip");
        let long = "How do whales sleep? And where do they go in winter time?";
        assert_eq!(title(long), "How do whales sleep?");
        assert_eq!(title(&"word ".repeat(30)).chars().count(), 42);
    }

    #[test]
    fn thoughts_are_told_from_the_answer() {
        let told = |text: &str| thoughts(text);
        assert_eq!(told("<think>hm</think>Yes"), ("hm".into(), "Yes".into()));
        assert_eq!(told("a <Thinking x=1>hm\n"), ("hm".into(), "a".into()));
        assert_eq!(told("no <thin air"), (String::new(), "no <thin air".into()));
        assert_eq!(told("<thinker>x"), (String::new(), "<thinker>x".into()));
    }
}
