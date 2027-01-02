//! Letters as Search compares them, and how well a name fits what a person
//! wrote. Home's own search of the files does it in the same way
//! (`library/search.rs`), so both agree on what fits.

/// Small, without accents and in one spelling, whichever keyboard or computer
/// wrote the name.
pub fn plain(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    for letter in text.chars().flat_map(char::to_lowercase) {
        match letter {
            '\u{300}'..='\u{36f}' | '\u{3099}' | '\u{309a}' => {}
            // The marks around a name.
            '\u{2068}' | '\u{2069}' => {}
            'ß' => plain.push_str("ss"),
            'æ' => plain.push_str("ae"),
            'œ' => plain.push_str("oe"),
            'þ' => plain.push_str("th"),
            'ς' => plain.push('σ'),
            _ => plain.push(base(letter)),
        }
    }
    plain
}

/// The letter below an accent. Words of Home and names of people have these; a
/// letter that is not here is compared as it is.
fn base(letter: char) -> char {
    const LETTERS: &[(&str, char)] = &[
        ("àáâãäåāăąǎạảấầẩẫậắằẳẵặ", 'a'),
        ("çćĉċč", 'c'),
        ("ďđðḍ", 'd'),
        ("èéêëēĕėęěẹẻẽếềểễệ", 'e'),
        ("ĝğġģǧ", 'g'),
        ("ĥħḥ", 'h'),
        ("ìíîïĩīĭįıǐỉị", 'i'),
        ("ĵ", 'j'),
        ("ķǩ", 'k'),
        ("ĺļľŀłḷ", 'l'),
        ("ñńņňṇ", 'n'),
        ("òóôõöøōŏőơǒọỏốồổỗộớờởỡợ", 'o'),
        ("ŕŗřṛ", 'r'),
        ("śŝşšșṣ", 's'),
        ("ţťŧțṭ", 't'),
        ("ùúûüũūŭůűųưǔụủứừửữự", 'u'),
        ("ŵẁẃẅ", 'w'),
        ("ýÿŷỳỵỷỹ", 'y'),
        ("źżžẓ", 'z'),
        ("ά", 'α'),
        ("έ", 'ε'),
        ("ή", 'η'),
        ("ίϊΐ", 'ι'),
        ("ό", 'ο'),
        ("ύϋΰ", 'υ'),
        ("ώ", 'ω'),
        ("ё", 'е'),
        ("й", 'и'),
        ("ї", 'і'),
    ];
    if letter.is_ascii() {
        return letter;
    }
    let known = LETTERS.iter().find(|(with, _)| with.contains(letter));
    known.map_or(letter, |(_, base)| *base)
}

fn words(plain: &str) -> impl Iterator<Item = &str> {
    let words = plain.split(|letter: char| !letter.is_alphanumeric());
    words.filter(|word| !word.is_empty())
}

/// How well something fits, 0 to 5: it begins so, a word of it begins so, it
/// has the letters inside, it has every word, or `more` helps it out.
pub fn fit(name: &str, wanted: &str, more: &str) -> u8 {
    let wanted = plain(wanted);
    let whole = wanted.trim();
    if whole.is_empty() {
        return 0;
    }
    let name = plain(name);
    if let Some(at) = name.find(whole) {
        let before = name[..at].chars().next_back();
        return match before {
            None => 5,
            Some(letter) if letter.is_alphanumeric() => 3,
            Some(_) => 4,
        };
    }
    let mut wanted = words(whole).peekable();
    if wanted.peek().is_none() {
        return 0;
    }
    let wanted: Vec<_> = wanted.collect();
    if wanted.iter().all(|word| name.contains(word)) {
        return 2;
    }
    let more = plain(more);
    let helps = |word: &&str| name.contains(*word) || words(&more).any(|m| m.starts_with(*word));
    u8::from(wanted.iter().all(helps))
}

/// The order of names in a list: without a difference between large and small
/// letters or accents, and with numbers by their size.
pub fn in_order(name: &str) -> Vec<(u8, u64, String)> {
    let plain = plain(name);
    let mut parts: Vec<(u8, u64, String)> = Vec::new();
    for letter in plain.trim().chars() {
        let digit = letter.to_digit(10).map(u64::from);
        match (digit, parts.last_mut()) {
            (Some(digit), Some((0, number, _))) => {
                *number = number.saturating_mul(10).saturating_add(digit);
            }
            (Some(digit), _) => parts.push((0, digit, String::new())),
            (None, Some((1, _, text))) => text.push(letter),
            (None, _) => parts.push((1, 0, letter.into())),
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_found_however_its_letters_are_written() {
        // "ä" as one letter and as two, large and small.
        for name in ["Pläne", "Pla\u{308}ne", "PLÄNE", "plane"] {
            for wanted in ["pläne", "pla\u{308}ne", "plan", "PLÄ"] {
                assert_eq!(fit(name, wanted, ""), 5, "{name} {wanted}");
            }
        }
        assert_eq!(fit("Straße 7", "strasse", ""), 5);
        assert_eq!(fit("\u{2068}Žofie\u{2069}", "zofie", ""), 5);
    }

    #[test]
    fn what_fits_better_has_a_higher_number() {
        let fits = |name| fit(name, "art", "");
        assert_eq!(fits("Art"), 5);
        assert_eq!(fits("Modern art"), 4);
        assert_eq!(fits("Party"), 3);
        assert_eq!(fits("Music"), 0);
        assert_eq!(fit("Plan of the house", "house plan", ""), 2);
        assert_eq!(fit("Passkeys", "finger", "sign in fingerprint"), 1);
        assert_eq!(fit("Passkeys", "print", "sign in fingerprint"), 0);
        for nothing in ["", "  ", "…"] {
            assert_eq!(fit("Anything", nothing, "anything"), 0);
        }
    }

    #[test]
    fn numbers_in_names_go_by_their_size() {
        let mut names = vec!["page 10", "Page 9", "äpfel", "Zebra", "page 1b"];
        names.sort_by_key(|name| in_order(name));
        assert_eq!(names, ["äpfel", "page 1b", "Page 9", "page 10", "Zebra"]);
        in_order(&"9".repeat(60));
    }
}
