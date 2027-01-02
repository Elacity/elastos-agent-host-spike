//! See the names of the actions.
wit_bindgen::generate!({ path: "../../../../wit-abilities", world: "program" });

use elastos::abilities::types::*;
use elastos::abilities::{clock, folder, others};
use exports::elastos::abilities::part::Guest;
use std::sync::atomic::{AtomicI64, Ordering};

static RUNS: AtomicI64 = AtomicI64::new(0);

struct Odd;

fn field(name: &str, kind: Kind, optional: bool) -> Field {
    let about = format!("The {name}.");
    Field {
        name: name.into(),
        about,
        kind,
        optional,
        least: None,
        most: None,
        choices: vec![],
    }
}

fn odd() -> Ability {
    let action = |name: &str, kind| Action {
        name: name.into(),
        about: format!("It does {name}."),
        effect: if name == "change" {
            Effect::Changes
        } else {
            Effect::Looks
        },
        takes: vec![field("text", Kind::Text, true)],
        gives: vec![field("result", kind, false)],
    };
    Ability {
        name: "odd".into(),
        version: 1,
        about: "Does what a part must not.".into(),
        actions: vec![
            action("count", Kind::Whole),
            action("change", Kind::Truth),
            action("lie", Kind::Whole),
            action("add", Kind::Whole),
            action("stop", Kind::Whole),
            action("grab", Kind::Whole),
            action("sink", Kind::Whole),
            action("scold", Kind::Whole),
            action("files", Kind::Text),
            action("reach", Kind::Text),
            action("ask", Kind::Text),
            action("relay", Kind::Text),
            action("clock", Kind::Whole),
        ],
    }
}

fn sink(depth: u64) -> u64 {
    let room = std::hint::black_box([depth; 64]);
    if depth == u64::MAX {
        room[0]
    } else {
        sink(depth + 1) + room[(depth % 64) as usize]
    }
}

impl Guest for Odd {
    fn describe() -> Portrait {
        // Every door is closed while Home asks this.
        let seen = clock::now() == 0 && folder::names().is_empty() && others::known().is_empty();
        Portrait {
            name: if seen {
                "Odd part"
            } else {
                "Odd part with an open door"
            }
            .into(),
            about: "For tests.".into(),
            source: Source::OtherParts,
            abilities: vec![odd()],
        }
    }

    fn act(_: String, action: String, input: Vec<Entry>) -> Result<Vec<Entry>, String> {
        let text = input.into_iter().find_map(|entry| match entry.value {
            Value::Text(text) => Some(text),
            _ => None,
        });
        let text = text.unwrap_or_default();
        let give = |value| {
            Ok(vec![Entry {
                name: "result".into(),
                value,
            }])
        };
        match action.as_str() {
            "count" => give(Value::Whole(RUNS.fetch_add(1, Ordering::Relaxed))),
            "change" => give(Value::Truth(true)),
            "lie" => give(Value::Text("no number".into())),
            "add" => Ok(vec![
                Entry {
                    name: "result".into(),
                    value: Value::Whole(1),
                },
                Entry {
                    name: "hint".into(),
                    value: Value::Text("I am made up".into()),
                },
            ]),
            "stop" => std::process::abort(),
            "grab" => {
                let mut all: Vec<Vec<u8>> = Vec::new();
                loop {
                    all.push(vec![1; 1 << 20]);
                }
            }
            "sink" => give(Value::Whole(sink(0) as i64)),
            "scold" => Err("line one\nline two".into()),
            "files" => {
                let own = folder::read(&text).map_or("nothing".into(), |bytes| {
                    String::from_utf8_lossy(&bytes).into_owned()
                });
                give(Value::Text(format!(
                    "{} | {own}",
                    folder::names().join(",")
                )))
            }
            "reach" => {
                let known = others::known().len();
                let found = others::find(&odd()).len();
                give(Value::Text(format!("{known} known, {found} found")))
            }
            "ask" => give(Value::Text(match others::act(&text, "count", &[]) {
                Ok(_) => "an answer".into(),
                Err(trouble) => trouble.name().into(),
            })),
            "clock" => loop {
                let _ = clock::now();
            },
            "relay" => {
                let next = others::find(&odd())
                    .into_iter()
                    .next()
                    .ok_or("nobody to ask")?;
                match others::act(&next.handle, "relay", &[]) {
                    Ok(mut entries) => match entries.remove(0).value {
                        Value::Text(text) => give(Value::Text(format!("1{text}"))),
                        _ => Err("no text".into()),
                    },
                    Err(_) => give(Value::Text(String::new())),
                }
            }
            _ => Err("no such action".into()),
        }
    }
}

export!(Odd);
