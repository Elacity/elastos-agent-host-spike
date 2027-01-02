//! What the example parts share.
//!
//! [`camera`] is the whole idea in one place: the words, the actions and the
//! fields are the identity of the ability. A part with exactly this
//! description is a camera for every app that looks for one.

wit_bindgen::generate!({
    path: "../../../elastos/wit-abilities",
    world: "program",
    pub_export_macro: true,
    export_macro_name: "export_program",
    default_bindings_module: "cameras_kit",
});

pub mod png;

pub use elastos::abilities::types::*;
pub use elastos::abilities::{clock, folder, others};
pub use exports::elastos::abilities::part::Guest as Part;

fn field(name: &str, about: &str, kind: Kind) -> Field {
    Field {
        name: name.into(),
        about: about.into(),
        kind,
        optional: false,
        least: None,
        most: None,
        choices: vec![],
    }
}

/// The same words as in `camera-1.json`.
pub fn camera() -> Ability {
    let mut brightness = field(
        "brightness",
        "How bright the picture is, from 0 to 100.",
        Kind::Whole,
    );
    (brightness.least, brightness.most) = (Some(0.0), Some(100.0));
    Ability {
        name: "camera".into(),
        version: 1,
        about: "Sees what is in front of it.".into(),
        actions: vec![Action {
            name: "take-picture".into(),
            about: "Takes one picture now.".into(),
            effect: Effect::Looks,
            takes: vec![],
            gives: vec![field("picture", "The picture.", Kind::Picture), brightness],
        }],
    }
}

pub fn wall() -> Ability {
    let mut columns = field(
        "columns",
        "How many pictures stand side by side.",
        Kind::Whole,
    );
    (columns.least, columns.most, columns.optional) = (Some(1.0), Some(4.0), true);
    Ability {
        name: "camera-wall".into(),
        version: 1,
        about: "Shows the pictures of several cameras as one picture.".into(),
        actions: vec![Action {
            name: "show".into(),
            about: "Takes a picture with every camera that may be used, now.".into(),
            effect: Effect::Looks,
            takes: vec![columns],
            gives: vec![
                field(
                    "picture",
                    "All pictures in one. Each one has its number.",
                    Kind::Picture,
                ),
                field(
                    "summary",
                    "Which camera is which, and how each one did.",
                    Kind::Text,
                ),
            ],
        }],
    }
}

pub fn entry(name: &str, value: Value) -> Entry {
    Entry {
        name: name.into(),
        value,
    }
}

/// What a camera gives: the picture and how bright it is.
pub fn picture(image: &png::Image) -> Vec<Entry> {
    let sum: u64 = image.rgb.iter().map(|value| u64::from(*value)).sum();
    let brightness = sum * 100 / (image.rgb.len().max(1) as u64 * 255);
    vec![
        entry("picture", Value::Picture(image.write())),
        entry("brightness", Value::Whole(brightness as i64)),
    ]
}
