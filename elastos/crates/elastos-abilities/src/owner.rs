//! What only the owner sees: where each part's results come from, who may use
//! it, what programs would like to use, and what was used. No program gets any
//! of this.

use std::sync::Arc;

use serde::Serialize;
use serde_json::{json, Value as Json};

use crate::sheet::{self, Ability, Source};
use crate::{Abilities, Book, Comes, Door, Line, Part, Place, What, Who};

/// Lines of the record that a view brings along.
const LATEST: usize = 40;

/// Where the results come from. What Home knows and what somebody says stay
/// two different things.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Origin {
    pub comes: Comes,
    pub words: &'static str,
    /// Home has seen it in the program or in the connection.
    pub home_knows: String,
    /// Only a claim.
    pub maker_says: String,
    /// The claim and what Home knows do not go together.
    pub doubt: Option<String>,
}

pub(crate) fn comes(part: &Part) -> Comes {
    match &part.place {
        Place::There { .. } => Comes::OtherHome,
        Place::Here { doors, .. } if doors.contains(&Door::Others) => Comes::OtherParts,
        // A maker who says that it is made up has no reason to say so wrongly.
        Place::Here {
            folder: Some(_), ..
        } if part.portrait.source != Source::MadeUp => Comes::ThisComputer,
        Place::Here { .. } => Comes::MadeUp,
    }
}

impl Part {
    /// Computed anew each time, from the doors that the program has.
    pub fn origin(&self, book: &Book) -> Origin {
        let comes = comes(self);
        let (home_knows, doors) = match &self.place {
            Place::There {
                home_name,
                comes: said,
                ..
            } => {
                let knows = format!(
                    "It runs on another Home, {home_name}. That Home says: {}.",
                    said.words_of_a_home()
                );
                (knows, vec![])
            }
            Place::Here { doors, folder, .. } => {
                let mut knows = Vec::new();
                if let Some(folder) = folder {
                    knows.push(format!(
                        "It reads one folder of this computer: {}. Home cannot know what was in front of a camera when a file was made.",
                        folder.display()
                    ));
                }
                if doors.contains(&Door::Others) {
                    let own = Who::App(self.id.clone());
                    let used = book.permissions.iter().filter(|it| it.who == own);
                    let used: Vec<_> = used
                        .filter_map(|it| book.part(&it.part))
                        .map(|part| {
                            format!("{} ({})", part.name, crate::owner::comes(part).words())
                        })
                        .collect();
                    knows.push(match used.is_empty() {
                        true => "It uses other parts. You have not allowed it any yet.".into(),
                        false => format!("It may use: {}.", used.join(", ")),
                    });
                }
                if knows.is_empty() {
                    knows.push("It has no way to a device, a file or another Home. Its program makes everything it gives.".into());
                }
                (knows.join(" "), doors.clone())
            }
        };
        let claim = match self.portrait.source {
            Source::MadeUp => "the results are made up",
            Source::ThisComputer => "the results come from this computer",
            Source::OtherParts => "the results come from other parts",
        };
        let there = matches!(self.place, Place::There { .. });
        let possible = match self.portrait.source {
            Source::MadeUp => true,
            Source::ThisComputer => doors.contains(&Door::Folder),
            Source::OtherParts => doors.contains(&Door::Others),
        };
        Origin {
            comes,
            words: comes.words(),
            home_knows,
            maker_says: match there {
                true => String::new(),
                false => format!("Its maker says: {claim}. {}", self.portrait.about),
            },
            doubt: (!possible).then(|| {
                format!(
                    "Its maker says that {claim}. That cannot be: the program has no way to them."
                )
            }),
        }
    }
}

fn ability(ability: &Ability) -> Json {
    let mut sheet = json!(ability);
    sheet["title"] = json!(ability.title());
    sheet["fingerprint"] = json!(ability.fingerprint());
    sheet
}

/// One line of the record in a sentence.
pub fn sentence(book: &Book, line: &Line) -> String {
    let note = &line.note;
    let who = |text: &String| {
        text.parse::<Who>()
            .map_or_else(|_| text.clone(), |who| book.name_of(&who))
    };
    let mut names: Vec<_> = note.who.iter().rev().map(who).collect();
    let user = match names.len() {
        0 => "You".to_string(),
        _ => names.remove(0),
    };
    let asked = names
        .iter()
        .map(|name| format!(", asked by {name}"))
        .collect::<String>();
    let part = match note.part_name.as_str() {
        "" => "a part",
        name => name,
    };
    let outcome = note.outcome.as_deref().unwrap_or_default();
    match line.what {
        What::Added => format!("You added {part}."),
        What::Removed => format!("You removed {part}."),
        What::Allowed => format!("You allowed {user} to use {part}: {}.", note.action),
        What::TakenBack => format!("You took back from {user}: {part}."),
        What::Refused => format!(
            "{user}{asked} wanted {part}: {}. Home said no: {outcome}.",
            note.action
        ),
        What::Began => format!("{user}{asked} began to use {part}: {}.", note.action),
        What::Ended => {
            let size = note
                .bytes
                .map_or_else(String::new, |bytes| format!(" with {bytes} bytes"));
            let took = note.took_ms.unwrap_or_default();
            format!(
                "{user}{asked} used {part}: {}. It ended after {took} ms{size}: {outcome}.",
                note.action
            )
        }
    }
}

impl Abilities {
    /// Everything the owner can see, at this moment.
    pub fn view(&self) -> Result<Json, String> {
        let book = self.book()?;
        let parts: Vec<_> = book
            .parts
            .iter()
            .map(|part| {
                let users = book.permissions.iter().filter(|it| it.part == part.id);
                let users: Vec<_> = users
                    .map(|it| {
                        let ability = part.portrait.abilities.iter().find(|a| a.fingerprint() == it.ability);
                        json!({
                            "who": it.who, "name": book.name_of(&it.who), "label": it.label,
                            "ability": ability.map(Ability::title), "actions": it.actions, "since": it.since,
                        })
                    })
                    .collect();
                json!({
                    "id": part.id, "name": part.name, "added": part.added,
                    "abilities": part.portrait.abilities.iter().map(ability).collect::<Vec<_>>(),
                    "origin": part.origin(&book),
                    "signer": match &part.place { Place::Here { signer, .. } => Some(signer), Place::There { .. } => None },
                    "users": users,
                })
            })
            .collect();
        let latest = self.latest(LATEST)?;
        let latest: Vec<_> = latest
            .iter()
            .filter(|line| line.what != What::Began || !latest.iter().any(|other| other.note.began == Some(line.number)))
            .map(|line| json!({"number": line.number, "at": line.at, "what": line.what, "says": sentence(&book, line)}))
            .collect();
        let (lines, wrong) = self.check_record()?;
        Ok(json!({
            "parts": parts,
            "could_use": could_use(&book),
            "latest": latest,
            "record": {"lines": lines, "wrong": wrong},
        }))
    }

    /// What the owner's page asks. The words of a refusal are for the owner.
    pub fn answer_owner(self: &Arc<Self>, op: &str, request: &Json) -> Result<Json, String> {
        let text = |key: &str| {
            request[key]
                .as_str()
                .ok_or_else(|| format!("{key} is missing"))
        };
        match op {
            "view" => self.view(),
            "try" => {
                let empty = serde_json::Map::new();
                let input = request["input"].as_object().unwrap_or(&empty);
                let given = self.try_it(text("part")?, text("ability")?, text("action")?, input)?;
                Ok(json!({"gives": sheet::to_json(&given)}))
            }
            "allow" => {
                let actions = match &request["actions"] {
                    Json::Null => None,
                    actions => Some(
                        serde_json::from_value::<Vec<String>>(actions.clone())
                            .map_err(|error| error.to_string())?,
                    ),
                };
                let who = text("who")?.parse()?;
                let given = self.allow(
                    &who,
                    text("part")?,
                    request["ability"].as_str(),
                    actions.as_deref(),
                    request["label"].as_str(),
                )?;
                Ok(json!({"allowed": given.len()}))
            }
            "take-back" => {
                Ok(json!({"taken_back": self.take_back(&text("who")?.parse()?, text("part")?)?}))
            }
            "remove" => Ok(json!({"removed": self.remove(text("part")?)?.name})),
            _ => Err("Home does not know this question".into()),
        }
    }
}

/// Parts that fit what a program has looked for and that it may not use yet.
/// So a part that is added later shows up beside the programs that can use it.
pub(crate) fn could_use(book: &Book) -> Vec<Json> {
    let mut could = Vec::new();
    for wish in &book.wishes {
        let print = wish.ability.fingerprint();
        for part in &book.parts {
            let fits = part
                .portrait
                .abilities
                .iter()
                .any(|it| it.fingerprint() == print);
            let may = book
                .permissions
                .iter()
                .any(|it| it.who == wish.who && it.part == part.id && it.ability == print);
            if fits && !may && wish.who != Who::App(part.id.clone()) {
                could.push(json!({
                    "who": wish.who, "name": book.name_of(&wish.who), "part": part.id, "part_name": part.name,
                    "ability": wish.ability.name, "title": wish.ability.title(),
                }));
            }
        }
    }
    could
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet::{tests::camera, Portrait};

    fn part(id: &str, source: Source, place: Place) -> Part {
        let portrait = Portrait {
            name: id.into(),
            about: "Sees the garden.".into(),
            source,
            abilities: vec![camera()],
        };
        Part {
            id: id.into(),
            name: id.into(),
            added: 0,
            portrait,
            place,
        }
    }

    fn here(doors: &[Door], folder: Option<&str>) -> Place {
        Place::Here {
            program: String::new(),
            doors: doors.into(),
            signer: String::new(),
            folder: folder.map(Into::into),
        }
    }

    /// Home's word follows the doors of the program, whatever its maker says.
    #[test]
    fn the_owner_sees_where_a_result_comes_from() {
        let folder = tempfile::tempdir().unwrap();
        let mut book = Book::read(folder.path()).unwrap();
        let look = |part: &Part, book: &Book| part.origin(book);

        let honest = look(
            &part("a", Source::MadeUp, here(&[Door::Clock], None)),
            &book,
        );
        assert_eq!((honest.comes, honest.doubt), (Comes::MadeUp, None));
        assert!(honest
            .home_knows
            .contains("no way to a device, a file or another Home"));

        let liar = look(
            &part("b", Source::ThisComputer, here(&[Door::Clock], None)),
            &book,
        );
        assert_eq!(liar.comes, Comes::MadeUp);
        assert!(liar.maker_says.contains("come from this computer"));
        assert!(liar.doubt.unwrap().contains("cannot be"));
        let liar = look(&part("c", Source::OtherParts, here(&[], None)), &book);
        assert_eq!((liar.comes, liar.doubt.is_some()), (Comes::MadeUp, true));

        let files = look(
            &part(
                "d",
                Source::ThisComputer,
                here(&[Door::Folder], Some("/garden")),
            ),
            &book,
        );
        assert_eq!((files.comes, files.doubt), (Comes::ThisComputer, None));
        assert!(files.home_knows.contains("/garden") && files.home_knows.contains("cannot know"));
        // It reads files and its maker says that it makes the results up.
        let files = look(
            &part("e", Source::MadeUp, here(&[Door::Folder], Some("/garden"))),
            &book,
        );
        assert_eq!(files.comes, Comes::MadeUp);
        assert!(files.home_knows.contains("/garden"));

        let app = part("f", Source::OtherParts, here(&[Door::Others], None));
        let alone = look(&app, &book);
        assert_eq!(
            (alone.comes, alone.doubt.clone()),
            (Comes::OtherParts, None)
        );
        assert!(alone.home_knows.contains("not allowed it any"));
        // An app that says it is made up still uses what it uses.
        let app = part("f", Source::MadeUp, here(&[Door::Others], None));
        assert_eq!(look(&app, &book).comes, Comes::OtherParts);

        let far = Place::There {
            home: "did:key:z".into(),
            home_name: "Shed".into(),
            handle: "h".into(),
            comes: Comes::ThisComputer,
            address: None,
        };
        let far = part("g", Source::MadeUp, far);
        let there = look(&far, &book);
        assert_eq!((there.comes, there.doubt.clone()), (Comes::OtherHome, None));
        assert!(
            there.home_knows.contains("Shed")
                && there.home_knows.contains("says: from its own computer.")
        );
        assert_eq!(there.maker_says, "");

        book.parts = vec![app.clone(), far];
        let who = Who::App("f".into());
        book.permissions.push(crate::Permission {
            handle: book.handle(&who, "g", "x"),
            who,
            part: "g".into(),
            ability: "x".into(),
            actions: vec![],
            label: "Camera 1".into(),
            since: 0,
        });
        assert!(look(&app, &book)
            .home_knows
            .contains("It may use: g (from another Home)."));
    }
}
