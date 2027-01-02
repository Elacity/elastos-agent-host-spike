//! What Home says when it opens the app: which game, which others there are,
//! and what time it is for a game with a clock.

use elastos_capsule_os::v3::FileRef;
use serde::Deserialize;

/// More than this many games of a Home are not listed; Home says how many more
/// there are, and each opens from Home as before.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Start {
    /// The game this window was opened for.
    pub game: Option<Offer>,
    /// The games that are installed for this app.
    pub games: Vec<Offer>,
    /// Installed games that did not fit in the list.
    pub more: u32,
    pub now: Option<Now>,
    /// Why Home could not hand over the game, in its own words.
    pub problem: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Offer {
    /// The name Home opens it with. A file from Library has none.
    pub id: String,
    pub name: String,
    pub about: String,
    /// Where its saved games are, or nothing when none are kept.
    pub saves: Option<String>,
    pub file: Option<Handed>,
}

/// A file as Home hands it over, with its checksum when Home has made one.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Handed {
    /// Of a file the person chose. The game that Home opened the app with has
    /// none yet: the app asks for `resource`, and Home gives it at once.
    pub grant: String,
    pub resource: String,
    pub name: String,
    pub size: u64,
    pub sha256: Option<String>,
}

impl From<&FileRef> for Handed {
    fn from(file: &FileRef) -> Self {
        Self {
            grant: file.grant.clone(),
            resource: String::new(),
            name: file.name.clone(),
            size: file.size,
            sha256: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Now {
    pub unix_ms: f64,
    pub minutes_east: i32,
}

/// A start value that cannot be read is one that says nothing: the person
/// still gets the app and can open a game.
pub fn read(bytes: &[u8]) -> Start {
    serde_json::from_slice(bytes).unwrap_or_default()
}

/// The name of a file without its ending, as the title of the game.
pub fn title_of(file: &str) -> String {
    let name = file.trim();
    let split = name
        .len()
        .checked_sub(4)
        .filter(|at| name.is_char_boundary(*at));
    let stem = split.map(|at| name.split_at(at));
    let stem = stem
        .filter(|(stem, ending)| !stem.trim().is_empty() && ending.eq_ignore_ascii_case(".gba"));
    let title = stem.map_or(name, |(stem, _)| stem.trim());
    match title.is_empty() {
        true => "Game".into(),
        false => title.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_may_say_everything_or_nothing() {
        let all = br#"{"game":{"id":"gba-ucity","name":"uCity","saves":"gba-ucity",
            "file":{"grant":"g1","name":"ucity.gba","size":9,"media_type":"x","sha256":"ab"}},
            "games":[{"id":"gba-ucity","name":"uCity","about":"A city"}],"more":3,
            "now":{"unix_ms":1000.5,"minutes_east":-90},"later":[1]}"#;
        let start = read(all);
        let game = start.game.unwrap();
        assert_eq!(
            (game.name.as_str(), game.saves.as_deref()),
            ("uCity", Some("gba-ucity"))
        );
        let file = game.file.unwrap();
        assert_eq!(
            (file.grant.as_str(), file.size, file.sha256.as_deref()),
            ("g1", 9, Some("ab"))
        );
        assert_eq!((start.games.len(), start.more), (1, 3));
        let now = Now {
            unix_ms: 1000.5,
            minutes_east: -90,
        };
        assert_eq!(start.now, Some(now));
        for other in [
            &b""[..],
            b"{}",
            b"localhost://Users/self/a.gba",
            b"[1]",
            b"{\"games\":4}",
        ] {
            let start = read(other);
            assert!(start.game.is_none() && start.games.is_empty() && start.now.is_none());
        }
    }

    #[test]
    fn a_file_gives_the_title_of_its_game() {
        for (file, title) in [
            ("My Game.gba", "My Game"),
            ("LOUD.GBA", "LOUD"),
            ("two.parts.gba", "two.parts"),
            (".gba", ".gba"),
            ("", "Game"),
            ("Ünïcode ゲーム.gba", "Ünïcode ゲーム"),
            ("ゲーム", "ゲーム"),
            ("notes.txt", "notes.txt"),
        ] {
            assert_eq!(title_of(file), title, "{file}");
        }
    }
}
