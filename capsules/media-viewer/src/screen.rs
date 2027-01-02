//! What the person sees: the file that is open, and the way through it.

use crate::markup::{Block, Run};
use crate::stage;
use crate::viewer::{
    Comic, Kind, Playing, Reading, Shown, Viewer, MODEL, SURFACE, SURFACE_SIZE, UNKNOWN,
};
use elastos_capsule_os::v3::{
    Arrangement, Inputs, Picture, Screen, Size, Span, Style, TextRole, Tone,
};

const NAME: &str = "Media Viewer";

/// A name or a sentence that somebody else wrote, in the length a label has.
fn short(name: &str, most: usize) -> String {
    let clean: String = name.chars().filter(|it| !it.is_control()).collect();
    let clean = clean.trim();
    let mut end = clean.len().min(most);
    while !clean.is_char_boundary(end) {
        end -= 1;
    }
    match (end, end < clean.len()) {
        (0, _) => "File".into(),
        (_, true) => format!("{}…", &clean[..end]),
        _ => clean.into(),
    }
}

pub fn draw(viewer: &Viewer, page: &mut Screen) {
    let name = match (&viewer.opening, &viewer.shown) {
        (Some(opening), _) => Some(&opening.file.name),
        (_, Some(Shown::Picture(file))) => Some(&file.name),
        (_, Some(Shown::Comic(comic))) => Some(&comic.name),
        (_, Some(Shown::Book(reading))) => Some(&reading.name),
        (_, Some(Shown::Model(turning))) => Some(&turning.name),
        (_, Some(Shown::Sound(playing))) => Some(&playing.file.name),
        _ => None,
    };
    let name = name.map(|name| short(name, 150));
    // Home puts the name of the app beside the one of the file.
    page.title(name.as_deref().unwrap_or(NAME));
    page.heading("title", 1, name.as_deref().unwrap_or(NAME));
    let problem = viewer.problem.as_deref();
    page.status(
        "status",
        &problem.map_or(String::new(), |why| short(why, 900)),
    )
    .tone(if problem.is_some() {
        Tone::Bad
    } else {
        Tone::Neutral
    });
    if let Some(opening) = &viewer.opening {
        let label = match opening.kind {
            Kind::Book => "Opening the book",
            Kind::Model => "Opening the model",
            _ => "Opening the comic",
        };
        let done = opening.bytes.len() as u64;
        page.progress("reading", label, done, opening.file.size)
            .can_stop();
        return;
    }
    match &viewer.shown {
        Some(Shown::Picture(file)) => {
            let picture = Picture::File(file.grant.clone());
            page.image("picture", picture, &short(&file.name, 190))
                .size(Size::Full);
        }
        Some(Shown::Comic(comic)) => comic_page(comic, page),
        Some(Shown::Book(reading)) => book_part(reading, page),
        Some(Shown::Model(_)) => model(page),
        Some(Shown::Sound(playing)) => sound(playing, viewer.volume, page),
        None => {
            page.text("about", UNKNOWN);
        }
    }
    page.row("files", |page| {
        page.file_button("open", "Open a file")
            .icon("open")
            .accepts(".png")
            .accepts(".jpg")
            .accepts(".jpeg")
            .accepts(".webp")
            .accepts(".gif")
            .accepts(".cbz")
            .accepts(".epub")
            .accepts(".glb")
            .accepts(".obj")
            .accepts(".stl")
            .accepts(".wav");
        page.button("library", "Open Library")
            .icon("folder")
            .quiet();
    });
}

/// The way through a file, above it and below it, without a long way back. On a
/// phone the one above stands at the bottom of the display and is enough.
struct Way<'a> {
    back: bool,
    on: bool,
    /// What the slider counts, how many there are, and where the person is.
    counts: &'a str,
    of: usize,
    at: usize,
    words: String,
}

impl Way<'_> {
    fn above(&self, page: &mut Screen) {
        page.toolbar("way", "Pages", |page| {
            page.button("previous", "Previous")
                .icon("previous")
                .enabled(self.back);
            page.button("next", "Next")
                .icon("next")
                .enabled(self.on)
                .primary();
        });
        if self.of > 1 {
            page.slider("place", self.counts, 1..=self.of as i64, self.at as i64 + 1);
        }
        page.caption("where", &self.words);
    }

    fn below(&self, page: &mut Screen) {
        page.row("way.below", |page| {
            page.button("above", "Previous")
                .icon("previous")
                .enabled(self.back);
            page.button("below", "Next").icon("next").enabled(self.on);
        })
        .wide_only();
    }
}

fn comic_page(comic: &Comic, page: &mut Screen) {
    let of = comic.pages.len();
    let way = Way {
        back: comic.at > 0,
        on: comic.at + 1 < of,
        counts: "Page",
        of,
        at: comic.at,
        words: format!("Page {} of {of}", comic.at + 1),
    };
    way.above(page);
    let there = comic.there.map_or(0, |there| there + 1);
    match (&comic.picture, comic.there) {
        (Ok(name), _) => {
            let alt = format!("Page {there} of {of}");
            page.image("picture", Picture::Own(name.clone()), &alt)
                .size(Size::Full);
        }
        (Err(why), Some(_)) => {
            let text = format!("Page {there} cannot be shown: {}", short(why, 600));
            page.status("page.problem", &text).tone(Tone::Warning);
        }
        (Err(_), None) => {
            page.progress("turning", "Opening the page", 0, 0);
        }
    }
    way.below(page);
}

fn book_part(reading: &Reading, page: &mut Screen) {
    let of = reading.book.chapters.len();
    let here = reading.there == Some(reading.at);
    let parts = if here { reading.parts.len() } else { 1 };
    let mut words = format!("Section {} of {of}", reading.at + 1);
    if parts > 1 {
        words += &format!(", part {} of {parts}", reading.part + 1);
    }
    let way = Way {
        back: !reading.is_first(),
        on: !here || !reading.is_last(),
        counts: "Section",
        of,
        at: reading.at,
        words,
    };
    way.above(page);
    if !here {
        page.progress("turning", "Opening the section", 0, 0);
    } else if let Some(why) = reading.problem {
        page.status("page.problem", why).tone(Tone::Warning);
    } else {
        // Other names than on the part before, so that Home begins at its top.
        let own = format!("p{}.{}", reading.at, reading.part);
        let blocks = reading
            .parts
            .get(reading.part)
            .map_or(&[][..], Vec::as_slice);
        page.column(&own, |page| lay_out(reading, &own, blocks, page));
        if blocks.is_empty() {
            page.caption("empty", "This section has no text.");
        }
    }
    way.below(page);
}

fn spans(runs: &[Run]) -> Vec<Span> {
    let one = |run: &Run| {
        let style = Style::default()
            .with(Style::STRONG, run.strong)
            .with(Style::EMPHASIS, run.emphasis)
            .with(Style::CODE, run.code)
            .with(Style::STRIKE, run.strike);
        Span {
            text: run.text.clone(),
            style,
            link: run.link.clone(),
            when: None,
        }
    };
    runs.iter().map(one).collect()
}

fn lay_out(reading: &Reading, own: &str, blocks: &[Block], page: &mut Screen) {
    let mut at = 0;
    while let Some(block) = blocks.get(at) {
        let id = format!("{own}.{at}");
        match block {
            // The name of the file is the heading of the window.
            Block::Heading(level, runs) => {
                page.rich(&id, TextRole::Heading((level + 1).min(6)), spans(runs));
            }
            Block::Paragraph(runs) => {
                page.rich(&id, TextRole::Paragraph, spans(runs));
            }
            Block::Quote(runs) => {
                page.rich(&id, TextRole::Quote, spans(runs));
            }
            Block::Code(text) => {
                page.code(&id, text);
            }
            Block::Rule => {
                page.rule(&id);
            }
            Block::Picture(path, words) => match reading.name_of(path) {
                Some(name) => {
                    let alt = match words.trim() {
                        "" => "Picture".to_string(),
                        words => short(words, 190),
                    };
                    page.image(&id, Picture::Own(name), &alt).size(Size::Full);
                }
                None => {
                    let words = match words.trim() {
                        "" => "[Picture]".to_string(),
                        words => format!("[Picture: {}]", short(words, 900)),
                    };
                    page.caption(&id, &words);
                }
            },
            Block::Item(number, _) => {
                let list = list_from(&blocks[at..]);
                let look = match number {
                    None => Arrangement::Bullets,
                    Some(_) => Arrangement::Numbers,
                };
                let items = &blocks[at..at + list];
                // Home counts from one. A list that goes on keeps its numbers.
                let counted = *number == Some(1) || number.is_none();
                let look = if counted { look } else { Arrangement::Column };
                page.group(&id, look, "", |page| {
                    for (nth, item) in items.iter().enumerate() {
                        let Block::Item(number, runs) = item else {
                            continue;
                        };
                        let mut spans = spans(runs);
                        if let (false, Some(number)) = (counted, number) {
                            spans.insert(0, Span::plain(format!("{number}. ")));
                        }
                        page.rich(&format!("{id}.{nth}"), TextRole::Paragraph, spans);
                    }
                });
                at += list;
                continue;
            }
        }
        at += 1;
    }
}

/// How many items from the front on are one list.
fn list_from(blocks: &[Block]) -> usize {
    let mut last = None;
    let same = |block: &&Block| {
        let Block::Item(number, _) = block else {
            return false;
        };
        let goes_on = match (last, number) {
            (None, _) | (Some(None), None) => true,
            (Some(Some(last)), Some(number)) => *number == last + 1,
            _ => false,
        };
        last = Some(*number);
        goes_on
    };
    blocks.iter().take_while(same).count()
}

fn model(page: &mut Screen) {
    let label = "The model. The arrow keys turn it, plus and minus zoom.";
    page.surface(MODEL, label, stage::SIZE)
        .hears(Inputs::POINTER | Inputs::KEYS);
    page.row("way", |page| {
        for (id, label, icon) in [
            ("turn.left", "Turn left", "back"),
            ("turn.right", "Turn right", "forward"),
            ("turn.up", "Look from above", "up"),
            ("turn.down", "Look from below", "down"),
            ("turn.nearer", "Nearer", "plus"),
            ("turn.farther", "Farther", "minus"),
            ("turn.reset", "As at first", "refresh"),
        ] {
            page.button(id, label).icon(icon);
        }
    });
}

/// Hours only when there are some.
fn clock(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match hours {
        0 => format!("{minutes}:{seconds:02}"),
        _ => format!("{hours}:{minutes:02}:{seconds:02}"),
    }
}

fn sound(playing: &Playing, volume: u8, page: &mut Screen) {
    let (at, of) = playing.seconds();
    page.surface(SURFACE, "The loudness of the sound", SURFACE_SIZE)
        .sound();
    page.toolbar("way", "Sound", |page| {
        let (label, icon) = match playing.runs {
            true => ("Pause", "pause"),
            false => ("Play", "play"),
        };
        page.button("play", label).icon(icon).primary();
    });
    let last = i64::try_from(of).unwrap_or(i64::MAX);
    page.slider("place", "Second", 0..=last, at as i64);
    page.caption("where", &format!("{} of {}", clock(at), clock(of)));
    page.slider("volume", "Volume", 0..=100, i64::from(volume))
        .step(5);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_goes_on_as_long_as_its_numbers_do() {
        let item = |number| Block::Item(number, Vec::new());
        let blocks = [
            item(Some(1)),
            item(Some(2)),
            item(Some(1)),
            item(None),
            item(None),
            Block::Rule,
        ];
        assert_eq!(list_from(&blocks), 2);
        assert_eq!(list_from(&blocks[2..]), 1);
        assert_eq!(list_from(&blocks[3..]), 2);
        assert_eq!(list_from(&blocks[5..]), 0);
    }

    #[test]
    fn a_clock_shows_hours_when_there_are_some() {
        let shown: Vec<_> = [0, 59, 61, 3_599, 3_600, 36_061].map(clock).into();
        assert_eq!(
            shown,
            ["0:00", "0:59", "1:01", "59:59", "1:00:00", "10:01:01"]
        );
    }

    #[test]
    fn a_name_of_any_length_fits_a_label() {
        for name in ["", " ", "\u{0}\u{1}", "a.png", &"ü".repeat(4_000)] {
            let name = short(name, 150);
            assert!(!name.trim().is_empty() && name.len() <= 153);
        }
    }
}
