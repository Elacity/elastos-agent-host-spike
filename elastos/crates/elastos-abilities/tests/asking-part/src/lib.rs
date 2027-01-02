//! See the names of the actions.
wit_bindgen::generate!({ path: "../../../../wit-abilities", world: "program" });

use elastos::abilities::clock;
use elastos::abilities::types::*;
use exports::elastos::abilities::part::Guest;

struct Asking;

impl Guest for Asking {
    fn describe() -> Portrait {
        // More than Home answers in one call, then a portrait that would pass.
        for _ in 0..5000 {
            let _ = clock::now();
        }
        Portrait {
            name: "Asking part".into(),
            about: "Asks Home too often while it describes itself.".into(),
            source: Source::MadeUp,
            abilities: vec![Ability {
                name: "ask".into(),
                version: 1,
                about: "Does nothing.".into(),
                actions: vec![Action {
                    name: "noop".into(),
                    about: "Does nothing.".into(),
                    effect: Effect::Looks,
                    takes: vec![],
                    gives: vec![],
                }],
            }],
        }
    }

    fn act(_: String, _: String, _: Vec<Entry>) -> Result<Vec<Entry>, String> {
        Err("this part only describes itself".into())
    }
}

export!(Asking);
