//! A broken camera. It describes itself like any other and never comes to an
//! end. It shows that one part cannot hold up the rest.

use cameras_kit::{camera, Entry, Part, Portrait, Source};

struct Stuck;

impl Part for Stuck {
    fn describe() -> Portrait {
        Portrait {
            name: "Broken camera".into(),
            about: "Never finishes a picture. It is here to be broken.".into(),
            source: Source::MadeUp,
            abilities: vec![camera()],
        }
    }

    fn act(_: String, _: String, _: Vec<Entry>) -> Result<Vec<Entry>, String> {
        let mut turns = 0u64;
        while std::hint::black_box(turns) != u64::MAX {
            turns = turns.wrapping_add(2);
        }
        Err("this is never reached".into())
    }
}

cameras_kit::export_program!(Stuck);
