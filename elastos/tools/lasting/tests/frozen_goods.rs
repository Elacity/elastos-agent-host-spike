//! Every later version has to run the apps of ElastOS 3.0 as 3.0 ran them.
//!
//! When one of these tests fails, the app is right and this version is wrong.
//! The apps, their tapes and `shelf.json` are never changed. What to do instead
//! stands in docs/LASTING_GOODS.md, and `python3 scripts/lasting-check.py` says
//! which interface it is.

use std::collections::BTreeSet;
use std::path::Path;

use elastos_common::PINNED_WIT_PACKAGES;
use elastos_lasting::player;
use elastos_lasting::rule::Offer;
use elastos_lasting::shelf::{Good, Index};
use elastos_lasting::shelf_3_0;
use elastos_lasting::tape::{Answer, App, Home, Line};
use elastos_module_record::{content_sha256, encode_lower_hex};
use wit_parser::{Resolve, TypeDefKind, WorldItem};

/// SHA-256 of `elastos/goods/3.0/shelf.json`. It names every file it stands for,
/// so with this line the whole shelf is fixed. It does not change after 3.0.
const SHELF_3_0: &str = "ba7316118c1978f5adc2afe1de8e2b571d9af189c67194e174f7537795d104fe";

fn index() -> Index {
    Index::read(&shelf_3_0()).expect("the shelf of 3.0")
}

fn sha256(file: &Path) -> String {
    let bytes = std::fs::read(file).unwrap_or_else(|error| panic!("{}: {error}", file.display()));
    encode_lower_hex(&content_sha256(&bytes))
}

fn every_good() -> Vec<(String, Good, Vec<Line>)> {
    let goods = index().goods.into_keys().map(|name| {
        let good = Good::open(&shelf_3_0().join(&name)).unwrap_or_else(|why| panic!("{why}"));
        let tape = good.tape().unwrap_or_else(|why| panic!("{why}"));
        (name, good, tape)
    });
    goods.collect()
}

#[test]
fn every_app_of_3_0_says_the_same_byte_for_byte() {
    let faults: Vec<String> = every_good()
        .iter()
        .filter_map(|(name, good, tape)| {
            let why = player::play(good, tape).err()?;
            Some(format!("{name}, {why}"))
        })
        .collect();
    assert!(faults.is_empty(), "\n{}\n", faults.join("\n\n"));
}

#[test]
fn this_version_keeps_every_interface_and_limit_of_3_0() {
    let faults = Offer::of_this_version().breaks(&index());
    assert!(faults.is_empty(), "\n{}\n", faults.join("\n"));
}

#[test]
fn the_shelf_of_3_0_is_the_one_that_was_released() {
    let (shelf, index) = (shelf_3_0(), index());
    assert_eq!(sha256(&shelf.join("shelf.json")), SHELF_3_0);
    for (name, good, _) in every_good() {
        let entry = &index.goods[&name];
        assert_eq!(good.bundle.cid().to_string(), entry.cid, "{name}");
        assert_eq!(good.signer_did, entry.signer_did, "{name}");
        assert_eq!(sha256(&good.tape_file()), entry.tape_sha256, "{name}");
        assert_eq!(good.calls().unwrap(), entry.calls, "{name}");
        for (interface, digest) in good.names() {
            let frozen = index.interfaces.get(&interface);
            assert_eq!(frozen, Some(&digest), "{name} names {interface}");
        }
    }
    // The shelf holds the interface files too, so it can be read on its own.
    for (id, digest) in index.interfaces.iter().chain(&index.promised) {
        let file = id.trim_start_matches("elastos:").replace('@', "-") + ".wit";
        assert_eq!(&sha256(&shelf.join("wit").join(file)), digest, "{id}");
    }
    let mut there: Vec<String> = std::fs::read_dir(&shelf)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name != "shelf.json" && name != "wit")
        .collect();
    there.sort();
    assert!(there.iter().eq(index.goods.keys()), "{there:?}");
}

/// The words that the tapes hold: what Home and the apps really said.
#[derive(Default)]
struct Spoken(BTreeSet<String>);

impl Spoken {
    /// Every object with one entry, and every word of its own, is a case of the
    /// interface: `{"heading": …}`, `"rule"`.
    fn walk(&mut self, value: &serde_json::Value) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, value) in map {
                    self.0.insert(key.clone());
                    self.walk(value);
                }
            }
            serde_json::Value::Array(list) => list.iter().for_each(|value| self.walk(value)),
            serde_json::Value::String(word) => drop(self.0.insert(word.clone())),
            _ => {}
        }
    }
}

/// An interface of which no good uses a part would be frozen in words only.
#[test]
fn the_goods_go_through_every_door_that_was_frozen() {
    let mut resolve = Resolve::default();
    let (mut functions, mut cases) = (BTreeSet::new(), BTreeSet::new());
    let index = index();
    for package in PINNED_WIT_PACKAGES {
        if !index.interfaces.contains_key(package.pin_id) {
            continue;
        }
        // The shelf has the files of a test version, see `Offer::of_this_version`.
        let earlier = package.earlier.map(|earlier| earlier.wit_bytes);
        let text = std::str::from_utf8(earlier.unwrap_or(package.wit_bytes)).unwrap();
        let id = resolve.push_str(package.pin_id, text).unwrap();
        for (name, interface) in &resolve.packages[id].interfaces {
            let interface = &resolve.interfaces[*interface];
            let (name_of, version) = package.package_name.split_once('@').unwrap();
            for function in interface.functions.keys() {
                functions.insert(format!("{name_of}/{name}@{version}#{function}"));
            }
            for (kind, id) in &interface.types {
                if let TypeDefKind::Variant(variant) = &resolve.types[*id].kind {
                    let named = |case: &wit_parser::Case| format!("{kind} {}", case.name);
                    cases.extend(variant.cases.iter().map(named));
                }
            }
        }
        // What a world exports is what Home calls: every good that plays has it.
        for world in resolve.packages[id].worlds.values() {
            for item in resolve.worlds[*world].exports.values() {
                let WorldItem::Interface { id, .. } = item else {
                    continue;
                };
                let name = resolve.id_of(*id).unwrap();
                functions.retain(|function| !function.starts_with(&format!("{name}#")));
            }
        }
    }
    assert_eq!(functions.len(), 12, "{functions:?}");
    assert!(cases.len() > 60, "{cases:?}");

    let goods = every_good();
    let used: BTreeSet<String> = goods
        .iter()
        .flat_map(|(_, good, _)| good.calls().unwrap())
        .collect();
    let never: Vec<_> = functions.difference(&used).collect();
    assert!(never.is_empty(), "no good calls {never:?}");

    let mut spoken = Spoken::default();
    for (_, _, tape) in &goods {
        for line in tape {
            spoken.walk(&serde_json::from_str(&line.text()).unwrap());
        }
    }
    let silent: Vec<_> = cases
        .iter()
        .filter(|case| !spoken.0.contains(case.split_once(' ').unwrap().1))
        .collect();
    assert!(silent.is_empty(), "no tape says {silent:?}");
}

// What follows proves that the tests above can fail.

fn calendar() -> (Good, Vec<Line>) {
    let good = Good::open(&shelf_3_0().join("perpetual-calendar")).unwrap();
    let tape = good.tape().unwrap();
    (good, tape)
}

#[test]
fn one_changed_letter_on_a_screen_is_noticed() {
    let (good, mut tape) = calendar();
    let (at, line) = tape
        .iter()
        .enumerate()
        .find(|(_, line)| line.text().contains("December 2046"))
        .expect("the month of the story");
    let changed = line.text().replace("December 2046", "December 2047");
    tape[at] = serde_json::from_str(&changed).unwrap();
    let why = player::play(&good, &tape).unwrap_err();
    assert!(
        why.starts_with(&format!("line {}: not alike", at + 1)),
        "{why}"
    );
    assert!(
        why.contains("December 2046") && why.contains("December 2047"),
        "{why}"
    );
}

#[test]
fn another_step_of_home_is_noticed() {
    let (good, tape) = calendar();
    let press = tape
        .iter()
        .position(|line| line.text().contains(r#""pressed":"next""#))
        .unwrap();
    // The person presses the other button, and the app shows another month.
    let mut other = tape.clone();
    let pressed = other[press].text().replace("next", "previous");
    other[press] = serde_json::from_str(&pressed).unwrap();
    let why = player::play(&good, &other).unwrap_err();
    assert!(
        why.contains("January 2027") && why.contains("November 2026"),
        "{why}"
    );
    // Home answers a call that the app never made.
    let mut strange = tape;
    strange.insert(
        press,
        Line::Home(Home::Answer {
            call: 77,
            with: Answer::Presented,
        }),
    );
    let why = player::play(&good, &strange).unwrap_err();
    assert!(why.contains("the app made no call 77"), "{why}");
}

/// Home takes a screen or refuses it by its own rules. A screen that 3.0 showed
/// and this version refuses is a fault, also when the app says the same.
#[test]
fn a_screen_that_home_refuses_is_noticed() {
    let good = Good::open(&shelf_3_0().join("shared-file")).unwrap();
    let mut tape = good.tape().unwrap();
    let wide = tape
        .iter_mut()
        .filter_map(|line| match line {
            Line::Home(Home::Answer { with, .. }) => Some(with),
            _ => None,
        })
        .find(
            |with| matches!(with, Answer::Refused { text, .. } if text.contains("too many pixels")),
        )
        .expect("the picture that is too wide");
    *wide = Answer::Presented;
    let why = player::play(&good, &tape).unwrap_err();
    assert!(why.contains("this Home does not take the screen"), "{why}");
}

#[test]
fn an_app_that_ends_early_is_noticed() {
    let good = Good::open(&shelf_3_0().join("every-door")).unwrap();
    let tape = good.tape().unwrap();
    assert!(matches!(tape.last(), Some(Line::App(App::Ended { .. }))));
    let mut early: Vec<Line> = tape[..3].to_vec();
    early.push(tape[tape.len() - 2].clone());
    early.push(tape[4].clone());
    let why = player::play(&good, &early).unwrap_err();
    assert!(why.contains("ended"), "{why}");
}

fn copy_of(name: &str) -> tempfile::TempDir {
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let to = to.join(entry.file_name());
            match entry.file_type().unwrap().is_dir() {
                true => copy(&entry.path(), &to),
                false => drop(std::fs::copy(entry.path(), &to).unwrap()),
            }
        }
    }
    let folder = tempfile::tempdir().unwrap();
    copy(&shelf_3_0().join(name), folder.path());
    folder
}

#[test]
fn a_changed_app_is_not_played() {
    let folder = copy_of("word-counter");
    assert!(Good::open(folder.path()).is_ok());
    let part = folder.path().join("bundle/modules/words.wasm");
    let mut bytes = std::fs::read(&part).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(&part, bytes).unwrap();
    let why = Good::open(folder.path()).err().unwrap();
    assert!(why.contains("the maker's signature: it signs"), "{why}");
}

#[test]
fn a_lost_interface_a_changed_one_and_a_lower_limit_are_named() {
    let (index, now) = (index(), Offer::of_this_version());
    let broken = |change: &dyn Fn(&mut Offer)| {
        let mut offer = now.clone();
        change(&mut offer);
        offer.breaks(&index)
    };
    let ui = "elastos:ui@0.2".to_string();
    let faults = broken(&|offer| drop(offer.interfaces.remove(&ui)));
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(faults[0].contains("elastos:ui@0.2 is gone"), "{faults:?}");

    let faults = broken(&|offer| drop(offer.interfaces.insert(ui.clone(), "0".repeat(64))));
    assert!(
        faults[0].contains("as a new version beside it"),
        "{faults:?}"
    );

    let faults = broken(&|offer| {
        offer
            .linked
            .retain(|name| !name.starts_with("elastos:modules/"))
    });
    assert_eq!(faults.len(), 2, "{faults:?}");
    assert!(faults[0].contains("word-counter calls elastos:modules/modules@0.1.0#"));

    let limit =
        |rows: u64| move |offer: &mut Offer| offer.limits.extend([("MAX_ROWS".into(), rows)]);
    let faults = broken(&limit(31));
    assert!(
        faults[0].contains("MAX_ROWS fell from 32 to 31"),
        "{faults:?}"
    );
    assert!(broken(&limit(33)).is_empty(), "a limit may rise");

    // A new version beside the old one breaks nothing.
    let new = |offer: &mut Offer| {
        drop(
            offer
                .interfaces
                .insert("elastos:ui@0.3".into(), "1".repeat(64)),
        )
    };
    assert!(broken(&new).is_empty());
}
