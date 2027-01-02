//! One way of writing a letter.
//!
//! "ä" is one character, or an "a" and a mark behind it. Both look the same and
//! have other bytes. The disks of a Mac change the first into the second, and
//! keyboards differ too. [`composed`] gives Unicode's NFC (UAX #15), which the
//! pages get from `normalize("NFC")`.
//!
//! The table comes from `scripts/letter-forms-table.py`. The package
//! `icu_normalizer`, which `url` brings along, does the same; naming it here
//! would be a new dependency of this crate.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::LazyLock;
use zeroize::Zeroizing;

struct Table {
    parts: HashMap<char, (char, Option<char>)>,
    /// The whole letter, and whether NFC leaves its two parts apart.
    joined: HashMap<(char, char), (char, bool)>,
    ranks: Vec<(u32, u32, u8)>,
}

static TABLE: LazyLock<Table> = LazyLock::new(|| {
    let hex = |text: &str| u32::from_str_radix(text, 16).expect("letter table number");
    let letter = |text: &str| char::from_u32(hex(text)).expect("letter table letter");
    let mut table = Table {
        parts: HashMap::new(),
        joined: HashMap::new(),
        ranks: Vec::new(),
    };
    let lines = include_str!("letter_forms.txt").lines();
    for token in lines
        .filter(|line| !line.starts_with('#'))
        .flat_map(str::split_whitespace)
    {
        if let Some((range, rank)) = token.split_once(':') {
            let (first, last) = range.split_once('-').expect("letter table range");
            let rank = rank.parse().expect("letter table rank");
            table.ranks.push((hex(first), hex(last), rank));
            continue;
        }
        let (whole, parts) = token.split_once(['=', '!']).expect("letter table entry");
        let (first, second) = match parts.split_once('+') {
            Some((first, second)) => (letter(first), Some(letter(second))),
            None => (letter(parts), None),
        };
        table.parts.insert(letter(whole), (first, second));
        if let Some(second) = second {
            let whole = (letter(whole), token.contains('!'));
            table.joined.insert((first, second), whole);
        }
    }
    table
});

// Korean syllables follow a rule instead of a table.
const SYLLABLES: u32 = 0xAC00;
const LEADS: u32 = 0x1100;
const VOWELS: u32 = 0x1161;
const TAILS: u32 = 0x11A7;

fn letter(code: u32) -> char {
    char::from_u32(code).expect("a Korean letter")
}

/// The letter's place among several marks; 0 for a letter that starts anew.
fn rank(mark: char) -> u8 {
    let (ranks, mark) = (&TABLE.ranks, mark as u32);
    let after = ranks.partition_point(|(first, _, _)| *first <= mark);
    match after.checked_sub(1).map(|at| ranks[at]) {
        Some((_, last, rank)) if mark <= last => rank,
        _ => 0,
    }
}

fn take_apart(whole: char, out: &mut Vec<(char, u8)>) {
    let syllable = (whole as u32).wrapping_sub(SYLLABLES);
    if syllable < 11172 {
        out.push((letter(LEADS + syllable / 588), 0));
        out.push((letter(VOWELS + syllable % 588 / 28), 0));
        if !syllable.is_multiple_of(28) {
            out.push((letter(TAILS + syllable % 28), 0));
        }
        return;
    }
    match TABLE.parts.get(&whole) {
        Some((first, second)) => {
            take_apart(*first, out);
            if let Some(second) = second {
                take_apart(*second, out);
            }
        }
        None => out.push((whole, rank(whole))),
    }
}

fn join(first: char, second: char) -> Option<(char, bool)> {
    let korean = |code| char::from_u32(code).map(|whole| (whole, false));
    let (lead, vowel) = (
        (first as u32).wrapping_sub(LEADS),
        (second as u32).wrapping_sub(VOWELS),
    );
    if lead < 19 && vowel < 21 {
        return korean(SYLLABLES + (lead * 21 + vowel) * 28);
    }
    let (syllable, tail) = (
        (first as u32).wrapping_sub(SYLLABLES),
        (second as u32).wrapping_sub(TAILS),
    );
    if syllable < 11172 && syllable.is_multiple_of(28) && (1..28).contains(&tail) {
        return korean(first as u32 + tail);
    }
    TABLE.joined.get(&(first, second)).copied()
}

/// The text with every letter written as one character where there is one.
pub fn composed(text: &str) -> Cow<'_, str> {
    written(text, |_, nfc_apart| !nfc_apart)
}

/// The ways in which keyboards write these letters, each once: as typed, as NFC,
/// with every letter whole (NFC leaves some apart, such as the Bengali "ড়"), as
/// Vietnamese keyboards do (the hat on the letter, the tone behind it), and with
/// every mark apart. A secret from before Home kept NFC is found among them.
pub fn keyboard_forms(typed: &str) -> Vec<Zeroizing<String>> {
    let ways: [fn(char, bool) -> bool; 4] = [
        |_, nfc_apart| !nfc_apart,
        |_, _| true,
        |mark, _| matches!(mark, '\u{302}' | '\u{306}' | '\u{31b}'),
        |_, _| false,
    ];
    let mut forms = vec![Zeroizing::new(typed.to_owned())];
    for joins in ways {
        let form = Zeroizing::new(written(typed, joins).into_owned());
        if !forms.contains(&form) {
            forms.push(form);
        }
    }
    forms
}

/// `joins` says which marks go onto their letter.
fn written(text: &str, joins: fn(char, bool) -> bool) -> Cow<'_, str> {
    if text.is_ascii() {
        return Cow::Borrowed(text);
    }
    // A passphrase comes through here, so no buffer grows and leaves a copy.
    let mut letters: Zeroizing<Vec<(char, u8)>> =
        Zeroizing::new(Vec::with_capacity(text.len() * 2));
    text.chars()
        .for_each(|whole| take_apart(whole, &mut letters));
    for marks in letters.split_mut(|(_, rank)| *rank == 0) {
        marks.sort_by_key(|(_, rank)| *rank);
    }
    let mut out: Zeroizing<Vec<char>> = Zeroizing::new(Vec::with_capacity(letters.len()));
    let (mut start, mut last_rank) = (None, 0);
    for (next, rank) in letters.iter().copied() {
        if let Some(at) = start {
            // A mark reaches its letter over marks of a lower rank only.
            if out.len() == at + 1 || last_rank < rank {
                if let Some((whole, nfc_apart)) = join(out[at], next) {
                    if joins(next, nfc_apart) {
                        out[at] = whole;
                        continue;
                    }
                }
            }
        }
        if rank == 0 {
            start = Some(out.len());
        }
        last_rank = rank;
        out.push(next);
    }
    let mut whole = String::with_capacity(out.iter().map(|letter| letter.len_utf8()).sum());
    whole.extend(out.iter());
    Cow::Owned(whole)
}

/// The text for putting names in order: small letters without their marks, so
/// "Émile" stands beside "Emil", however its letters are written.
pub fn for_order(name: &str) -> String {
    if name.is_ascii() {
        return name.to_ascii_lowercase();
    }
    let mut letters = Vec::with_capacity(name.len());
    name.chars()
        .for_each(|whole| take_apart(whole, &mut letters));
    let plain = letters.into_iter().filter(|(_, rank)| *rank == 0);
    let small = plain
        .map(|(letter, _)| letter)
        .collect::<String>()
        .to_lowercase();
    // Letters that are written as others when names are put in order.
    let mut order = String::with_capacity(small.len());
    for letter in small.chars() {
        match letter {
            'ß' => order.push_str("ss"),
            'æ' => order.push_str("ae"),
            'œ' => order.push_str("oe"),
            'ø' => order.push('o'),
            'ł' => order.push('l'),
            'đ' | 'ð' => order.push('d'),
            'ı' => order.push('i'),
            // The stretched line of Arabic.
            '\u{640}' => {}
            other => order.push(other),
        }
    }
    order
}

/// Whether two texts have the same letters, however each is written.
pub fn same_letters(one: &str, other: &str) -> bool {
    one == other || composed(one) == composed(other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn letters_written_in_two_ways_are_the_same() {
        for (whole, apart) in [
            ("Rechnung März.pdf", "Rechnung Ma\u{308}rz.pdf"),
            (
                "Tiếng Việt.txt",
                "Tie\u{302}\u{301}ng Vie\u{323}\u{302}t.txt",
            ),
            // A Mac's Vietnamese keyboard writes the dot after the hat.
            ("Việt", "Vi\u{ea}\u{323}t"),
            (
                "한글.txt",
                "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}.txt",
            ),
            ("パーティー.jpg", "\u{30cf}\u{309a}ーティー.jpg"),
        ] {
            assert_ne!(whole, apart);
            assert_eq!(composed(apart), whole);
            assert_eq!(composed(whole), whole);
            assert!(same_letters(apart, whole) && same_letters(whole, apart));
        }
        for (one, other) in [
            ("März", "Marz"),
            ("März", "MÄRZ"),
            ("ﬁ", "fi"),
            ("a\u{200d}b", "ab"),
            ("a", "\u{430}"),
        ] {
            assert!(!same_letters(one, other), "{one} {other}");
        }
    }

    /// A secret set on one keyboard is typed on another. Whatever the second one
    /// writes, the text of the first is among the forms.
    #[test]
    fn keyboard_forms_hold_what_every_keyboard_writes() {
        for ways in [
            &[
                "mật khẩu của Lan ợ ắ",
                "m\u{e2}\u{323}t kh\u{e2}\u{309}u cu\u{309}a Lan \u{1a1}\u{323} \u{103}\u{301}",
                "ma\u{323}\u{302}t kha\u{302}\u{309}u cu\u{309}a Lan o\u{31b}\u{323} a\u{306}\u{301}",
            ][..],
            &["\u{9dc} \u{9cb}", "\u{9a1}\u{9bc} \u{9cb}", "\u{9a1}\u{9bc} \u{9c7}\u{9be}"],
            &["한글", "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}"],
            &["März", "Ma\u{308}rz"],
        ] {
            for typed in ways {
                let forms = keyboard_forms(typed);
                assert_eq!(forms[0].as_str(), *typed);
                assert!(forms.len() <= 4, "{forms:?}");
                for way in ways {
                    assert!(forms.iter().any(|form| form.as_str() == *way), "{typed} {way}");
                }
                assert!(forms.iter().all(|form| same_letters(form, typed)));
            }
        }
        assert_eq!(keyboard_forms("twelve chars").len(), 1);
    }

    /// Every letter of the table, every mark and every Korean syllable, against
    /// `scripts/letter-forms-table.py --proof`. `scripts/letter-forms.test.mjs`
    /// holds the pages' `normalize("NFC")` against the same number.
    #[test]
    fn composed_equals_unicode_nfc() {
        const PROOF: &str = "0aa082692c1984ab84159a81059277bd8b8013273aa3552883e6a748e31beeb8";
        let mut wholes: Vec<char> = TABLE.parts.keys().copied().collect();
        wholes.sort_unstable();
        let mut text = String::new();
        for whole in &wholes {
            text.extend([*whole, '\u{323}', '\u{301}', '\u{327}']);
        }
        for mark in TABLE
            .ranks
            .iter()
            .flat_map(|(first, last, _)| *first..=*last)
        {
            text.extend(['a', '\u{302}', letter(mark), '\u{323}']);
        }
        for at in 0..11172 {
            text.extend([
                letter(LEADS + at % 19),
                letter(VOWELS + at % 21),
                letter(TAILS + at % 28),
                letter(SYLLABLES + at),
            ]);
        }
        for whole in &wholes {
            let mut parts = Vec::new();
            take_apart(*whole, &mut parts);
            text.extend(parts.iter().map(|(part, _)| part));
        }
        assert_eq!(text.chars().count(), 60026);
        assert_eq!(
            hex::encode(Sha256::digest(composed(&text).as_bytes())),
            PROOF
        );
    }
}
