//! The app's own check against Home's, which is another program, and a Home that
//! hands over something else than the maker signed.

use std::cell::Cell;
use std::collections::BTreeMap;

use elastos_module_record as home;
use sha2::Digest;

use super::*;
use crate::signed::sha512;

#[path = "../../../elastos-module-record/tests/starts/mod.rs"]
mod starts;

fn brought(app: &starts::App) -> Brought {
    Brought {
        program: app.program.clone(),
        files: app.files.clone(),
        makers: vec![app.maker.clone()],
    }
}

fn app() -> starts::App {
    let parts = [
        ("words", b"one part".to_vec()),
        ("sums", b"another".to_vec()),
    ];
    starts::app(3, &parts)
}

#[test]
fn the_sums_are_the_known_ones_for_every_size_and_every_cut() {
    let text: Vec<u8> = (0..700u32).map(|at| (at * 7 % 251) as u8).collect();
    for size in 0..text.len() {
        let text = &text[..size];
        let (one, two) = text.split_at(size / 3);
        let cuts: [&[&[u8]]; 3] = [
            &[text],
            &[one, two],
            &[&[], one, &two[..1.min(two.len())], &two[1.min(two.len())..]],
        ];
        for pieces in cuts {
            assert_eq!(sha256(pieces)[..], sha2::Sha256::digest(text)[..], "{size}");
            assert_eq!(sha512(pieces)[..], sha2::Sha512::digest(text)[..], "{size}");
        }
    }
}

/// What the app says of this start, after Home has said the same.
fn judged_alike(start: &starts::Start) -> String {
    use home::{ModuleLoadError, ModuleRecordError as Wrong};
    let makers: Vec<_> = start.makers.iter().map(String::as_str).collect();
    let homes = home::load_signed_wasm_dependencies(&start.program, start.files.clone(), &makers);
    // The rest are the many words that Home has for a record with a wrong spelling.
    let same_words = match &homes {
        Err(ModuleLoadError::Record(wrong)) => matches!(
            wrong,
            Wrong::NotWasm
                | Wrong::MissingRecordSection
                | Wrong::DuplicateRecordSection
                | Wrong::EmptyTrustedCreatorSet
                | Wrong::OversizeRecord
                | Wrong::UntrustedCreator
                | Wrong::BadSignature
                | Wrong::ModuleHashMismatch
        ),
        _ => true,
    };
    let ours = Parts::checked(Brought {
        program: start.program.clone(),
        files: start.files.clone(),
        makers: start.makers.clone(),
    });
    match (&homes, &ours) {
        (Ok(homes), Ok(ours)) => {
            let homes = homes.iter();
            let homes: BTreeMap<_, _> = homes
                .map(|(name, content)| (name.as_str(), content.as_slice()))
                .collect();
            assert_eq!(homes, ours.iter().collect(), "{}", start.what);
        }
        (Err(homes), Err(ours)) if same_words => {
            assert_eq!(homes.to_string(), *ours, "{}", start.what)
        }
        (Err(_), Err(_)) => {}
        _ => panic!("{}: {homes:?} and {ours:?}", start.what),
    }
    ours.map_or_else(|why| why, |_| "ok".into())
}

#[test]
fn the_app_refuses_what_home_refuses_and_names_the_same_part() {
    // Every start checks a signature, which an unoptimized build does slowly.
    let starts = starts::starts();
    let some = starts.len().div_ceil(8);
    let said: Vec<String> = std::thread::scope(|scope| {
        let judged: Vec<_> = starts
            .chunks(some)
            .map(|some| scope.spawn(|| some.iter().map(judged_alike).collect::<Vec<_>>()))
            .collect();
        let judged = judged.into_iter();
        judged.flat_map(|some| some.join().unwrap()).collect()
    });
    let mut seen = BTreeMap::new();
    for said in said {
        *seen.entry(said).or_insert(0) += 1;
    }
    // Each refusal was really asked for.
    for wanted in [
        "ok",
        "missing dependency: sums-2",
        "extra dependency: else",
        "duplicate supplied dependency: words",
        "dependency hash mismatch: words",
        "dependency hash mismatch: sums-2",
        "untrusted creator",
        "bad signature",
        "module hash mismatch",
        "missing module record section",
        "record refused",
    ] {
        assert!(seen.contains_key(wanted), "{wanted} is not in {seen:?}");
    }
    assert_eq!(seen["ok"], 16);
}

/// A Home that lies. Whatever it changes, no part of the app runs, neither the
/// changed one nor one that is as it was signed.
#[test]
fn a_home_that_hands_over_another_part_gets_nothing_run() {
    type Lie = fn(&mut Brought);
    let lies: [(Lie, &str); 5] = [
        (
            |it| it.files[0].1[0] ^= 1,
            "dependency hash mismatch: words",
        ),
        (|it| drop(it.files.remove(1)), "missing dependency: sums"),
        (
            |it| it.files.push(("spy".into(), b"x".to_vec())),
            "extra dependency: spy",
        ),
        (
            |it| it.files.push(it.files[0].clone()),
            "duplicate supplied dependency: words",
        ),
        // The part and its digest in the record: then the signature is not over it.
        (
            |it| {
                let digest = |bytes: &[u8]| home::encode_lower_hex(&home::content_sha256(bytes));
                let old = digest(&it.files[0].1);
                it.files[0].1[0] ^= 1;
                let new = digest(&it.files[0].1);
                let here = |at: &[u8]| at == old.as_bytes();
                let at = it.program.windows(64).position(here).unwrap();
                it.program[at..at + 64].copy_from_slice(new.as_bytes());
            },
            "bad signature",
        ),
    ];
    for (lie, why) in lies {
        let loader = Loader::default();
        for name in ["words", "sums", "words"] {
            let part = loader.part::<HostError>(name, || {
                let mut it = brought(&app());
                lie(&mut it);
                Ok(it)
            });
            assert_eq!(part, Err(HostError::Denied(why.into())));
        }
        // It stays with its no when Home comes with the right parts later.
        let part = loader.part::<HostError>("words", || Ok(brought(&app())));
        assert_eq!(part, Err(HostError::Denied(why.into())));
    }
}

#[test]
fn the_loader_asks_once_and_gives_exactly_the_checked_bytes() {
    let (loader, asked) = (Loader::default(), Cell::new(0));
    let inputs = || {
        asked.set(asked.get() + 1);
        Ok(brought(&app()))
    };
    // No answer is not a no: the next call asks again.
    let silent = || Err(HostError::Unavailable("later".into()));
    let part = loader.part("words", silent);
    assert_eq!(part, Err(HostError::Unavailable("later".into())));
    for (name, content) in [("words", &b"one part"[..]), ("sums", b"another")] {
        assert_eq!(loader.part("words", inputs).unwrap(), b"one part");
        assert_eq!(loader.part(name, inputs).unwrap(), content);
    }
    let none = loader.part("none", inputs);
    let why = "the app has no part named none";
    assert_eq!(none, Err(HostError::NotFound(why.into())));
    assert_eq!(asked.get(), 1);
}

/// The name of a part that Home made up can hold anything.
#[test]
fn a_made_up_name_is_shown_short_and_without_control_signs() {
    let mut it = brought(&app());
    it.files.push(("\n\u{202e}é".repeat(100), Vec::new()));
    let why = Parts::checked(it).unwrap_err();
    assert_eq!(why, format!("extra dependency: {}", "?".repeat(128)));
}
