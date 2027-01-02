//! The letterbox, and the places where Home hands something to a connection.

use ed25519_dalek::SigningKey;

use super::super::letter::{self, Letter};
use super::super::letterbox::{LeaveLetter, Letterbox, LEAVE};

fn person(seed: u8) -> (SigningKey, String) {
    elastos_identity::derive_did(&[seed; 32])
}

fn letter_for(did: &str, words: &str) -> LeaveLetter {
    let key = crate::crypto::decode_did_key(did).unwrap();
    let (letter, _) = letter::seal(&key, "contact", words.as_bytes()).unwrap();
    LeaveLetter {
        op: LEAVE.into(),
        to: did.into(),
        letter,
    }
}

fn opened(key: &SigningKey, letter: &Letter) -> String {
    String::from_utf8(letter::open(key, "contact", letter).unwrap().0).unwrap()
}

/// Each limit for one Home and one person. Falsifier: drop any one of them.
#[test]
fn the_meeting_point_keeps_letters_for_a_day_and_within_its_limits() {
    let (ben, bens) = person(1);
    let (_, cleos) = person(2);
    let letters = Letterbox::default();
    let home = |number: usize| format!("home-{number}");
    letters
        .leave(&home(0), letter_for(&bens, "one"), 100)
        .unwrap();
    // The same letter again is one letter.
    let again = letter_for(&bens, "two");
    let copy = LeaveLetter {
        op: LEAVE.into(),
        to: again.to.clone(),
        letter: again.letter.clone(),
    };
    letters.leave(&home(0), again, 100).unwrap();
    letters.leave(&home(0), copy, 100).unwrap();
    let waiting = letters.take(&bens, &[], 101);
    let said: Vec<_> = waiting.iter().map(|w| opened(&ben, &w.letter)).collect();
    assert_eq!(said, ["one", "two"]);
    assert!(letters.take(&cleos, &[], 101).is_empty());
    // Cleo cannot throw Ben's letters away, and Ben can.
    let ids: Vec<_> = waiting.into_iter().map(|w| w.id).collect();
    letters.take(&cleos, &ids, 102);
    assert_eq!(letters.take(&bens, &ids[..1], 102).len(), 1);
    // A newer letter of the same Home for the same person takes the place of
    // its oldest one.
    for number in 0..5 {
        let letter = letter_for(&bens, &format!("more {number}"));
        letters.leave(&home(0), letter, 200).unwrap();
    }
    let said = letters.take(&bens, &[], 200);
    let said: Vec<_> = said.iter().map(|w| opened(&ben, &w.letter)).collect();
    assert_eq!(said, ["more 1", "more 2", "more 3", "more 4"]);
    // After a day they are gone.
    assert_eq!(letters.take(&bens, &[], 200 + 24 * 60 * 60 - 1).len(), 4);
    assert!(letters.take(&bens, &[], 200 + 24 * 60 * 60).is_empty());

    let refused = |from: usize, letter: LeaveLetter, now: u64| {
        letters.leave(&home(from), letter, now).unwrap_err()
    };
    let mut nobody = letter_for(&bens, "hello");
    nobody.to = "did:key:zNobody".into();
    assert_eq!(refused(1, nobody, 0), "this letter is for nobody");
    let long = letter_for(&bens, &"x".repeat(128 * 1024));
    assert_eq!(refused(1, long, 0), "this letter is too long");
    // Eight new ones of one Home in a minute.
    let now = 1_000_000;
    for number in 0..8 {
        let (_, someone) = person(10 + number);
        letters
            .leave(&home(1), letter_for(&someone, "hello"), now)
            .unwrap();
    }
    let ninth = || letter_for(&bens, "hello");
    assert_eq!(
        refused(1, ninth(), now + 59),
        "too many letters in one minute"
    );
    for number in 0..8 {
        let (_, someone) = person(20 + number);
        letters
            .leave(&home(1), letter_for(&someone, "hello"), now + 60)
            .unwrap();
    }
    let many = "this Home has too many letters waiting";
    assert_eq!(refused(1, ninth(), now + 200), many);
    // Sixteen for one person, from sixteen Homes.
    for number in 0..16 {
        letters
            .leave(&home(100 + number), ninth(), now + 200)
            .unwrap();
    }
    let full = "too many letters wait for this person";
    assert_eq!(refused(2, ninth(), now + 200), full);
}

/// The two limits for all letters together. Many Homes leave them for many
/// people, so that no other limit is met. Falsifier: drop either of the two.
#[test]
fn the_meeting_point_has_room_for_so_many_letters_and_no_more() {
    let people: Vec<_> = (0..33).map(|seed| person(100 + seed).1).collect();
    // How many of these letters are kept, each new, before one is refused.
    let kept = |words: &str| {
        let letters = Letterbox::default();
        let leave = |number: usize| {
            let letter = letter_for(&people[number % 32], words);
            letters.leave(&format!("home-{}", number / 8), letter, 100)
        };
        let count = (0..512).take_while(|number| leave(*number).is_ok()).count();
        // One more, of another Home and for somebody who has none.
        let more = letters.leave("home-more", letter_for(&people[32], words), 100);
        assert_eq!(more, Err("no room for another letter"));
        let waiting = people.iter().map(|one| letters.take(one, &[], 100).len());
        assert_eq!(waiting.sum::<usize>(), count);
        count
    };
    assert_eq!(kept("hello"), 512);
    let long = "x".repeat(80 * 1024);
    let bytes = serde_json::to_vec(&letter_for(&people[0], &long).letter).unwrap();
    assert!(bytes.len() < 128 * 1024);
    assert_eq!(kept(&long), 16 * 1024 * 1024 / bytes.len());
}

/// Every place in Home that opens a stream to another Home, or takes one. A
/// new one belongs in `carrier_sealed.rs`, or here with its reason.
#[test]
fn streams_are_opened_where_they_are_sealed() {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = Vec::new();
    let mut folders = vec![source.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(&source).unwrap();
            let name = name.to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let of_tests = name.contains("test") || name == "tls_provider.rs";
            if !name.ends_with(".rs") || of_tests {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            // Tests stand at the end of a file.
            let end = ["", "pub(crate) ", "pub(super) "]
                .iter()
                .filter_map(|seen| text.find(&format!("#[cfg(test)]\n{seen}mod tests {{")))
                .min();
            let text = &text[..end.unwrap_or(text.len())];
            for call in [".open_bi()", ".accept_bi()", ".open_uni()", ".accept_uni()"] {
                for _ in text.matches(call) {
                    found.push(format!("{name}{call}"));
                }
            }
        }
    }
    found.sort();
    assert_eq!(
        found,
        [
            // Signed downloads, the same for everybody: the release, a file of
            // it, and a published app.
            "carrier.rs.open_bi()",
            "carrier.rs.open_bi()",
            // Takes the streams for `carrier.rs` and `operator_control.rs`, and both
            // hand them to `sealed_stream::arrived`. A one-way stream ends its connection.
            "carrier/peer_door.rs.accept_bi()",
            "carrier/peer_door.rs.accept_uni()",
            "carrier_bundle_transfer.rs.open_bi()",
            "carrier_file.rs.open_bi()",
            // The one place that seals.
            "carrier_sealed.rs.open_bi()",
        ]
    );
}
