//! What the person sees: the list of games, the game that comes in, or the
//! game with what belongs to it.

use crate::games::{Games, Playing, Slot, SURFACE};
use crate::machine::Machine;
use elastos_capsule_os::v3::{Inputs, Row, Screen, Span, TextRole, Tone};

const NAME: &str = "GBA Emulator";
/// The source that the engine was built from, as `UPSTREAM.md` names it.
const ENGINE: &str =
    "https://github.com/thenick775/mgba/tree/67036729f29589a428c7568ce68c5ee88ac89d46";
/// Said to who cannot see the picture, and shown to who has a keyboard.
const HELP: &str =
    "The arrow keys move. X is A, Z is B, A is L, S is R, Enter is Start and Backspace is Select. \
F1, F2 and F3 save a state; F5, F8 and F7 load it. F6 leaves the picture.";

/// The name of the window: the game, or the app without one. Home puts the
/// name of the app beside it.
pub fn title<M: Machine>(games: &Games<M>) -> String {
    let opening = games.opening.as_ref().map(|it| &it.title);
    let playing = games.playing.as_ref().filter(|_| !games.choosing);
    let game = opening.or(playing.map(|it| &it.title));
    game.map_or(NAME.into(), |game| short(game))
}

/// The answer is whether the picture of the game is on the screen.
pub fn draw<M: Machine>(games: &Games<M>, page: &mut Screen) -> bool {
    page.title(&title(games));
    if let Some(opening) = &games.opening {
        page.heading("title", 1, &short(&opening.title));
        page.progress("reading", "Starting game", opening.read, opening.size())
            .can_stop();
        said(games, page);
        return false;
    }
    match games.playing.as_ref().filter(|_| !games.choosing) {
        Some(playing) => {
            game(games, playing, page);
            true
        }
        None => {
            list(games, page);
            false
        }
    }
}

/// A name that somebody else chose, in the length that a label may have.
fn short(name: &str) -> String {
    let clean = cut(name, usize::MAX);
    if clean.trim().is_empty() {
        return "Game".into();
    }
    match clean.len() <= 150 {
        true => clean,
        false => format!("{}…", cut(&clean, 147)),
    }
}

fn said<M: Machine>(games: &Games<M>, page: &mut Screen) {
    let said = games.said.as_ref();
    let text = said.map_or("", |said| said.text.as_str());
    let tone = said.map_or(Tone::Neutral, |said| said.tone);
    page.status("status", &cut(text, 900)).tone(tone);
}

fn cut(text: &str, most: usize) -> String {
    let clean: String = text.chars().filter(|it| !it.is_control()).collect();
    let mut end = clean.len().min(most);
    while !clean.is_char_boundary(end) {
        end -= 1;
    }
    clean[..end].to_string()
}

fn list<M: Machine>(games: &Games<M>, page: &mut Screen) {
    page.heading("title", 1, "Games");
    if let Some(playing) = &games.playing {
        let label = format!("Back to {}", short(&playing.title));
        page.button("back", &label).icon("back").primary();
    }
    let total = games.offers.len();
    page.list("games", "Installed games", games.offers_version, total)
        .opens()
        .accepts_files()
        .empty("No game is installed. Open one from Library or from this device, or get one in Marketplace.");
    if games.more > 0 {
        let more = format!("{} more installed games are in Home.", games.more);
        page.caption("more", &more);
    }
    page.row("others", |page| {
        page.file_button("open", "Open a game file")
            .icon("open")
            .accepts(".gba");
        page.button("library", "Open Library")
            .icon("folder")
            .quiet();
    });
    said(games, page);
    // The licence of the engine asks for this wherever the engine goes.
    let source = Span {
        text: "Its source".into(),
        link: Some(ENGINE.into()),
        ..Span::default()
    };
    let words = Span::plain("The games run with mGBA, which is open source under the MPL 2.0. ");
    page.rich("engine", TextRole::Caption, vec![words, source]);
}

pub fn rows<M: Machine>(games: &Games<M>, first: u32, count: u32) -> Vec<Row> {
    let offers = games.offers.iter().skip(first as usize);
    let rows = offers.take(count as usize).map(|offer| Row {
        key: offer.id.clone(),
        cells: vec![
            vec![Span::plain(cut(&offer.name, 400))],
            vec![Span::plain(cut(&offer.about, 400))],
        ],
        icon: Some("game".into()),
        enabled: true,
        ..Row::default()
    });
    rows.collect()
}

fn game<M: Machine>(games: &Games<M>, playing: &Playing, page: &mut Screen) {
    let label = format!("{}, game screen", short(&playing.title));
    page.surface(SURFACE, &label, playing.size)
        .hears(Inputs::KEYS | Inputs::PAD)
        .sound();
    said(games, page);
    if games.stopped().is_some() {
        page.button("check", "Check saved data")
            .icon("refresh")
            .primary();
    }
    page.toolbar("tools", "Game", |page| {
        match playing.paused {
            true => page.button("pause", "Resume").icon("play").primary(),
            false => page.button("pause", "Pause").icon("pause"),
        };
        page.toggle("fast", "Fast forward", playing.fast);
        page.button("choose", "Games").icon("list");
    });
    page.slider("volume", "Volume", 0..=100, i64::from(games.volume))
        .step(5);
    if playing.saves.is_some() {
        page.section("states", "States", |page| {
            page.grid("slots", |page| {
                for (number, slot) in (1..).zip(playing.slots) {
                    state(page, number, slot);
                }
            });
        });
    } else {
        page.caption(
            "unkept",
            "This game was opened to try it. Nothing of it is saved.",
        );
    }
    page.section("keys", "Keys", |page| {
        page.caption("help", HELP);
    })
    .wide_only();
    if let Some(slot) = games.differs {
        differs(page, slot);
    }
}

fn state(page: &mut Screen, number: usize, slot: Slot) {
    let (words, tone) = match slot {
        Slot::Empty => ("Empty", Tone::Neutral),
        Slot::Saved => ("Saved", Tone::Good),
        Slot::Unavailable => ("Unavailable", Tone::Bad),
    };
    page.card(&format!("slot.{number}"), |page| {
        page.row(&format!("slot.{number}.head"), |page| {
            page.text(&format!("slot.{number}.name"), &format!("Slot {number}"));
            page.badge(&format!("slot.{number}.is"), words, tone);
        });
        page.row(&format!("slot.{number}.do"), |page| {
            page.button(&format!("save.{number}"), &format!("Save state {number}"))
                .icon("save")
                .enabled(slot != Slot::Unavailable);
            page.button(&format!("load.{number}"), &format!("Load state {number}"))
                .icon("restore")
                .enabled(slot == Slot::Saved);
        });
    });
}

fn differs(page: &mut Screen, slot: usize) {
    let kept = match slot {
        0 => "the saved game".to_string(),
        slot => format!("state {slot}"),
    };
    page.dialog("differs", "Saved data differs from this game", |page| {
        let text = format!(
            "Another window saved {kept} after this one did. You can discard the current progress and load \
             what is saved, or keep playing without saving."
        );
        page.text("differs.text", &text);
    })
    .confirm("Discard and load")
    .cancel("Keep playing")
    .danger();
}
