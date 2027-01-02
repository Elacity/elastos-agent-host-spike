//! `elastos-lasting check [SHELF]`: play every good on a shelf on this version.
//! `elastos-lasting play GOOD`: play one and show what it says.
//! `elastos-lasting record GOOD STORY`: make the tape of a new good, once.
//! `elastos-lasting index SHELF VERSION [NAME=TITLE]...`: write `shelf.json` of a
//! new shelf, once.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::Path;
use std::process::ExitCode;

use elastos_lasting::player::{self, Step};
use elastos_lasting::rule::Offer;
use elastos_lasting::shelf::{Entry, Good, Index, INDEX_SCHEMA, PROMISED};
use elastos_lasting::{shelf_3_0, tape};

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let done = match words.as_slice() {
        [] | ["check"] => check(&shelf_3_0()),
        ["check", shelf] => check(Path::new(shelf)),
        ["play", good] => play(Path::new(good)),
        ["record", good, story] => record(Path::new(good), Path::new(story)),
        ["index", shelf, version, titles @ ..] => index(Path::new(shelf), version, titles),
        _ => Err("Use: elastos-lasting check [SHELF] | play GOOD | record GOOD STORY | index SHELF VERSION [NAME=TITLE]...".into()),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

fn check(shelf: &Path) -> Result<(), String> {
    let index = Index::read(shelf)?;
    let mut faults = Offer::of_this_version().breaks(&index);
    for (name, entry) in &index.goods {
        let played = Good::open(&shelf.join(name))
            .and_then(|good| good.tape().map(|tape| (good, tape)))
            .and_then(|(good, tape)| player::play(&good, &tape).map(|()| tape.len()));
        match played {
            Ok(lines) => println!(
                "runs as in {}: {} ({lines} lines alike)",
                index.made_with, entry.title
            ),
            Err(why) => faults.push(format!("{}: {why}", entry.title)),
        }
    }
    match faults.is_empty() {
        true => Ok(()),
        false => Err(faults.join("\n")),
    }
}

fn play(folder: &Path) -> Result<(), String> {
    let good = Good::open(folder)?;
    let tape = good.tape()?;
    player::play(&good, &tape)?;
    print!("{}", tape::text(&tape));
    eprintln!("Alike in {} lines.", tape.len());
    Ok(())
}

/// A file that exists is never written again: a tape is made once.
fn write_new(file: &Path, text: &str) -> Result<(), String> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(file)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .map_err(|error| format!("{}: {error}", file.display()))
}

fn record(folder: &Path, story: &Path) -> Result<(), String> {
    let good = Good::open(folder)?;
    let named = |error: String| format!("{}: {error}", story.display());
    let text = std::fs::read_to_string(story).map_err(|error| named(error.to_string()))?;
    let steps: Vec<Step> = text
        .lines()
        .enumerate()
        .map(|(number, line)| {
            serde_json::from_str(line)
                .map_err(|error| named(format!("step {}: {error}", number + 1)))
        })
        .collect::<Result<_, _>>()?;
    let made = player::record(&good, &steps).map_err(named)?;
    // What cannot be played again at once is no tape.
    player::play(&good, &made)?;
    write_new(&good.tape_file(), &tape::text(&made))?;
    println!("{}: {} lines", good.tape_file().display(), made.len());
    Ok(())
}

fn index(shelf: &Path, version: &str, titles: &[&str]) -> Result<(), String> {
    let mut offer = Offer::of_this_version();
    let mut goods = BTreeMap::new();
    let mut used = BTreeSet::new();
    for title in titles {
        let (name, title) = title.split_once('=').ok_or("write NAME=TITLE")?;
        let good = Good::open(&shelf.join(name))?;
        used.extend(good.names().into_keys());
        let tape = std::fs::read(good.tape_file()).map_err(|error| error.to_string())?;
        goods.insert(
            name.to_string(),
            Entry {
                title: title.to_string(),
                cid: good.bundle.cid().to_string(),
                signer_did: good.signer_did.clone(),
                tape_sha256: elastos_module_record::encode_lower_hex(
                    &elastos_module_record::content_sha256(&tape),
                ),
                calls: good.calls()?,
            },
        );
    }
    // A package that no good uses would be frozen in words only.
    let mut promised = offer.interfaces.clone();
    promised.retain(|id, _| !used.contains(id) && PROMISED.contains(&id.as_str()));
    offer.interfaces.retain(|id, _| used.contains(id));
    let index = Index {
        schema: INDEX_SCHEMA.into(),
        made_with: version.into(),
        interfaces: offer.interfaces,
        promised,
        limits: offer.limits,
        goods,
    };
    let text = serde_json::to_string_pretty(&index).map_err(|error| error.to_string())?;
    write_new(&shelf.join("shelf.json"), &(text + "\n"))
}
