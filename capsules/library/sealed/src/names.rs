//! Names, places and sizes as a person reads them.

/// Shown for a name without one visible letter.
const BLANK: &str = "(no visible name)";

/// Marks that turn the direction of the words around them.
fn turns(letter: char) -> bool {
    matches!(letter, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// A name from outside, to look at: marks and control characters become a
/// visible sign. The name that Library keeps does not change.
pub fn shown(name: &str) -> String {
    let seen: String = name
        .chars()
        .map(|letter| match turns(letter) || letter.is_control() {
            true => '\u{fffd}',
            false => letter,
        })
        .collect();
    match seen.trim().is_empty() {
        true => BLANK.into(),
        false => seen,
    }
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// `December 2026`, from Home's `2026-12`.
pub fn month(written: &str) -> Option<String> {
    let (year, month) = written.split_once('-')?;
    let month: usize = month.parse().ok()?;
    let name = MONTHS.get(month.checked_sub(1)?)?;
    let known = !year.is_empty() && year.bytes().all(|digit| digit.is_ascii_digit());
    known.then(|| format!("{name} {year}"))
}

/// `25 December 2026`, for a time that a clock on the wall showed.
pub fn day(at_ms: u64) -> String {
    // Days since 1 March of the year 0, in parts of 400 years.
    let days = at_ms / 86_400_000 + 719_468;
    let (part, of_part) = (days / 146_097, days % 146_097);
    let year = (of_part - of_part / 1_460 + of_part / 36_524 - of_part / 146_096) / 365;
    let of_year = of_part - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * month + 2) / 5 + 1;
    // The year begins in January again.
    let (month, later) = if month < 10 {
        (month + 2, 0)
    } else {
        (month - 10, 1)
    };
    let year = part * 400 + year + later;
    format!("{day} {} {year}", MONTHS[month as usize])
}

/// At most `max` bytes, cut between letters, with a sign that it was cut.
pub fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.into();
    }
    let mut end = max.saturating_sub('…'.len_utf8());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// A name inside a sentence or a label.
pub fn quoted(name: &str) -> String {
    format!("\"{}\"", cut(&shown(name), 100))
}

/// Letters without case and accents, for sorting and for search.
pub fn folded(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let whole = match text.is_ascii() {
        true => std::borrow::Cow::Borrowed(text),
        false => std::borrow::Cow::Owned(whole_letters(text)),
    };
    for letter in whole.chars() {
        // Letters and digits of the full width that Chinese and Japanese keyboards write.
        let letter = match letter {
            '\u{ff01}'..='\u{ff5e}' => char::from_u32(letter as u32 - 0xfee0).unwrap_or(letter),
            '\u{3000}' => ' ',
            other => other,
        };
        for letter in letter.to_lowercase() {
            match letter {
                'ß' => plain.push_str("ss"),
                'æ' => plain.push_str("ae"),
                'œ' => plain.push_str("oe"),
                'þ' => plain.push_str("th"),
                // An accent that stands on its own, after its letter.
                '\u{300}'..='\u{36f}' | '\u{3099}' | '\u{309a}' => {}
                // The vowels and the stretched line of Arabic.
                '\u{610}'..='\u{61a}' | '\u{640}' | '\u{64b}'..='\u{65f}' | '\u{670}' => {}
                other => plain.push(bare(other)),
            }
        }
    }
    plain
}

/// The letter below its marks.
fn bare(letter: char) -> char {
    const VOICED: &str =
        "がぎぐげござじずぜぞだぢづでどばびぶべぼぱぴぷぺぽガギグゲゴザジズゼゾダヂヅデドバビブベボパピプペポヴ";
    const UNVOICED: &str =
        "かきくけこさしすせそたちつてとはひふへほはひふへほカキクケコサシスセソタチツテトハヒフヘホハヒフヘホウ";
    match letter {
        '\0'..='\u{7f}' => letter,
        'à'..='å' | 'ā' | 'ă' | 'ą' | '\u{1ea0}'..='\u{1eb7}' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ď' | 'đ' | 'ð' => 'd',
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | '\u{1eb8}'..='\u{1ec7}' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ĥ' | 'ħ' => 'h',
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | '\u{1ec8}'..='\u{1ecb}' => 'i',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'ơ' | '\u{1ecc}'..='\u{1ee3}' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => 's',
        'ţ' | 'ť' | 'ŧ' | 'ț' => 't',
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ư' | '\u{1ee4}'..='\u{1ef1}' => {
            'u'
        }
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' | '\u{1ef2}'..='\u{1ef9}' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        'آ' | 'أ' | 'إ' | 'ٱ' => 'ا',
        'ؤ' => 'و',
        'ئ' => 'ي',
        '\u{304c}'..='\u{30f4}' => VOICED
            .chars()
            .position(|voiced| voiced == letter)
            .and_then(|at| UNVOICED.chars().nth(at))
            .unwrap_or(letter),
        other => other,
    }
}

/// Letters with a mark that stands on its own, by that mark: first the letter
/// alone, then the one with the mark. A Mac's disks and ZIPs write "ä" as an
/// "a" and a mark. Both spellings are one name.
const MARKED: [(char, &str); 13] = [
    (
        '\u{300}',
        "AÀEÈIÌNǸOÒUÙaàeèiìnǹoòuùÂẦÊỀÔỒâầêềôồĂẰăằƠỜơờƯỪưừWẀwẁYỲyỳÜǛüǜ",
    ),
    (
        '\u{301}',
        "AÁCĆEÉGǴIÍKḰLĹMḾNŃOÓPṔRŔSŚUÚWẂYÝZŹaácćeégǵiíkḱlĺmḿnńoópṕrŕsśuúwẃyýzźÂẤÊẾÔỐâấêếôốĂẮăắƠỚơớƯỨưứÜǗüǘ",
    ),
    (
        '\u{302}',
        "AÂCĈEÊGĜHĤIÎJĴOÔSŜUÛWŴYŶZẐaâcĉeêgĝhĥiîjĵoôsŝuûwŵyŷzẑẠẬẸỆỌỘạậẹệọộ",
    ),
    (
        '\u{303}',
        "AÃIĨNÑOÕUŨYỸEẼVṼaãiĩnñoõuũyỹeẽvṽÂẪÊỄÔỖâẫêễôỗĂẴăẵƠỠơỡƯỮưữ",
    ),
    ('\u{304}', "AĀEĒGḠIĪOŌUŪYȲaāeēgḡiīoōuūyȳ"),
    ('\u{306}', "AĂEĔGĞIĬOŎUŬaăeĕgğiĭoŏuŭẠẶạặИЙий"),
    ('\u{307}', "AȦCĊEĖGĠIİMṀNṄOȮPṖSṠZŻaȧcċeėgġmṁnṅoȯpṗsṡzż"),
    ('\u{308}', "AÄEËIÏOÖUÜWẄYŸaäeëiïoöuüwẅyÿЕЁеёІЇії"),
    ('\u{309}', "AẢEẺIỈOỎUỦYỶaảeẻiỉoỏuủyỷÂẨÊỂÔỔâẩêểôổĂẲăẳƠỞơởƯỬưử"),
    ('\u{30a}', "AÅUŮaåuů"),
    ('\u{30b}', "OŐUŰoőuű"),
    (
        '\u{30c}',
        "AǍCČDĎEĚGǦHȞIǏKǨLĽNŇOǑRŘSŠTŤUǓZŽaǎcčdďeěgǧhȟiǐkǩlľnňoǒrřsštťuǔzž",
    ),
    ('\u{323}', "AẠEẸIỊOỌUỤYỴSṢTṬaạeẹiịoọuụyỵsṣtṭƠỢơợƯỰưự"),
];
const HOOKED: [(char, &str); 3] = [
    ('\u{31b}', "OƠUƯoơuư"),
    ('\u{327}', "CÇEȨGĢKĶLĻNŅRŖSŞTŢcçeȩgģkķlļnņrŗsştţ"),
    ('\u{328}', "AĄEĘIĮOǪUŲaąeęiįoǫuų"),
];

/// This letter and the mark behind it as one letter, where there is one.
fn joined(letter: char, mark: char) -> Option<char> {
    let (one, two) = (letter as u32, mark as u32);
    // Korean syllables: a beginning, a vowel and an end have a rule.
    if (0x1100..0x1113).contains(&one) && (0x1161..0x1176).contains(&two) {
        return char::from_u32(0xac00 + ((one - 0x1100) * 21 + two - 0x1161) * 28);
    }
    let open = (0xac00..0xd7a4).contains(&one) && (one - 0xac00) % 28 == 0;
    if open && (0x11a8..0x11c3).contains(&two) {
        return char::from_u32(one + two - 0x11a7);
    }
    // Japanese: the letter with its two strokes or its ring stands right after it.
    let sounds = "かきくけこさしすせそたちつてとはひふへほカキクケコサシスセソタチツテトハヒフヘホ";
    if mark == '\u{3099}' && letter == 'ウ' {
        return Some('ヴ');
    }
    if mark == '\u{3099}' && sounds.contains(letter) {
        return char::from_u32(one + 1);
    }
    if mark == '\u{309a}' && "はひふへほハヒフヘホ".contains(letter) {
        return char::from_u32(one + 2);
    }
    // Arabic: the signs above and below a letter.
    match (letter, mark) {
        ('ا', '\u{653}') => return Some('آ'),
        ('ا', '\u{654}') => return Some('أ'),
        ('ا', '\u{655}') => return Some('إ'),
        ('و', '\u{654}') => return Some('ؤ'),
        ('ي', '\u{654}') => return Some('ئ'),
        _ => {}
    }
    let marks = MARKED.iter().chain(&HOOKED);
    let (_, pairs) = marks.into_iter().find(|(known, _)| *known == mark)?;
    let mut letters = pairs.chars();
    while let (Some(plain), Some(marked)) = (letters.next(), letters.next()) {
        if plain == letter {
            return Some(marked);
        }
    }
    None
}

/// A name with each letter and its mark in one, as most systems write it.
pub fn whole_letters(name: &str) -> String {
    let mut whole = String::with_capacity(name.len());
    for letter in name.chars() {
        match whole
            .chars()
            .next_back()
            .and_then(|last| joined(last, letter))
        {
            Some(one) => {
                whole.pop();
                whole.push(one);
            }
            None => whole.push(letter),
        }
    }
    whole
}

/// What two names have in common that a folder takes for the same name.
pub fn same_name(name: &str) -> String {
    whole_letters(name).to_lowercase()
}

/// The folder that holds this, or the thing itself when nothing does.
pub fn parent(id: &str) -> &str {
    let id = id.trim_end_matches('/');
    let start = id.find("://").map_or(0, |at| at + 3);
    match id[start..].rfind('/') {
        Some(at) => &id[..start + at],
        None => id,
    }
}

pub fn last_part(id: &str) -> &str {
    let id = id.trim_end_matches('/');
    id.rsplit('/').next().unwrap_or(id)
}

/// Whether `id` is `folder` or lies in it, at any depth.
pub fn within(id: &str, folder: &str) -> bool {
    let folder = folder.trim_end_matches('/');
    id.strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// What is wrong with a name a person wrote, or nothing.
pub fn wrong(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("Write a name.");
    }
    if name.len() > 255 {
        return Some("This name is too long.");
    }
    if name.contains(['/', '\\']) {
        return Some("A name cannot contain / or \\.");
    }
    if matches!(name, "." | "..") || name.chars().any(char::is_control) {
        return Some("This name cannot be used.");
    }
    None
}

/// `photo.tar.gz` is `photo.tar` and `.gz`; `.profile` has no ending.
fn halves(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(at) if at > 0 => name.split_at(at),
        _ => (name, ""),
    }
}

/// The name of a file that somebody shares, as it is safe to keep: no dot in
/// front that would hide it, no place, and at most 200 bytes with its ending.
/// Nothing when no such name is left.
pub fn from_outside(name: &str) -> Option<String> {
    if name.contains(['/', '\\']) {
        return None;
    }
    let plain: String = name.chars().filter(|letter| !letter.is_control()).collect();
    let plain = plain.trim_start_matches(|letter: char| letter == '.' || letter.is_whitespace());
    let plain = plain.trim_end();
    if plain.len() <= 200 {
        return (!plain.is_empty()).then(|| plain.to_string());
    }
    let (base, last) = halves(plain);
    let last = if last.len() <= 16 { last } else { "" };
    let mut end = (200 - last.len()).min(base.len());
    while !base.is_char_boundary(end) {
        end -= 1;
    }
    let base = base[..end].trim_end_matches(|letter: char| letter == '.' || letter.is_whitespace());
    (!base.is_empty()).then(|| format!("{base}{last}"))
}

/// The end of a file name that says what kind of file it is, or nothing.
pub fn ending(name: &str) -> &str {
    let (base, last) = halves(name);
    let word = last.strip_prefix('.').unwrap_or_default();
    let kind = (1..=10).contains(&word.len())
        && word.bytes().all(|letter| letter.is_ascii_alphanumeric())
        && word.bytes().any(|letter| letter.is_ascii_alphabetic());
    if !kind {
        return "";
    }
    match halves(base) {
        (first, packed) if !first.is_empty() && packed.eq_ignore_ascii_case(".tar") => {
            &name[first.len()..]
        }
        _ => last,
    }
}

/// `name`, or the first of `name 2`, `name 3` that is free. Names that differ
/// only in capital letters are the same name here. `taken` is asked for a name
/// as [`same_name`] writes it.
pub fn free(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(&same_name(name)) {
        return name.into();
    }
    let (base, ending) = halves(name);
    for number in 2u32.. {
        let tail = format!(" {number}{ending}");
        let mut room = 255usize.saturating_sub(tail.len()).min(base.len());
        while !base.is_char_boundary(room) {
            room -= 1;
        }
        let next = format!("{}{tail}", &base[..room]);
        if !taken(&same_name(&next)) {
            return next;
        }
    }
    unreachable!("a folder holds fewer names than there are numbers")
}

/// `1.5 MB`, in decimal units as everywhere in Home.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut unit = 1;
    let tenths =
        |unit: u32| (u128::from(bytes) * 10 + 10u128.pow(3 * unit) / 2) / 10u128.pow(3 * unit);
    while unit < 4 && tenths(unit) >= 10_000 {
        unit += 1;
    }
    if unit == 3 {
        let of = 10u128.pow(9);
        let hundredths = (u128::from(bytes) * 100 + of / 2) / of;
        return format!("{}.{:02} GB", hundredths / 100, hundredths % 100);
    }
    let value = tenths(unit);
    format!("{}.{} {}", value / 10, value % 10, UNITS[unit as usize])
}

/// `1 item`, `2 items`.
pub fn count(number: usize, one: &str) -> String {
    match number {
        1 => format!("1 {one}"),
        _ => format!("{number} {one}s"),
    }
}

const ARCHIVES: [&str; 17] = [
    ".zip", ".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.bz2", ".tbz2", ".tar.zst", ".tzst",
    ".7z", ".rar", ".xz", ".bz2", ".zst", ".lz4", ".gz",
];

pub fn is_archive(name: &str) -> bool {
    let name = name.to_lowercase();
    ARCHIVES.iter().any(|ending| name.ends_with(ending))
}

/// What a person bought. Home knows whether the Player or the Reader opens it.
pub fn is_paid(name: &str) -> bool {
    name.to_lowercase().ends_with(".ddrm")
}

/// The archives that Library itself takes apart.
pub fn extracts(name: &str) -> bool {
    let name = name.to_lowercase();
    [".zip", ".tar", ".tar.gz", ".tgz"]
        .iter()
        .any(|ending| name.ends_with(ending))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_from_outside_cannot_turn_the_words_around_it() {
        assert_eq!(shown("photo\u{202e}gpj.exe"), "photo\u{fffd}gpj.exe");
        assert_eq!(shown("a\nb\u{7}c"), "a\u{fffd}b\u{fffd}c");
        assert_eq!(shown("  "), BLANK);
        assert_eq!(shown("Été 日本.txt"), "Été 日本.txt");
        assert_eq!(cut("日本日本", 9), "日本…");
        assert_eq!(cut("short", 9), "short");
        assert!(quoted(&"é".repeat(300)).len() <= 102);
    }

    #[test]
    fn a_place_is_found_from_its_address() {
        let id = "localhost://Users/me/Documents/Letters/one.txt";
        assert_eq!(parent(id), "localhost://Users/me/Documents/Letters");
        assert_eq!(parent("localhost://Users"), "localhost://Users");
        assert_eq!(last_part(id), "one.txt");
        assert_eq!(last_part("localhost://Users/me/"), "me");
        assert!(within(id, "localhost://Users/me/Documents/"));
        assert!(within(id, id));
        assert!(!within(
            "localhost://Users/me/Documents2",
            "localhost://Users/me/Documents"
        ));
    }

    #[test]
    fn a_taken_name_gets_a_number_before_its_ending() {
        let taken = ["photo.jpg", "photo 2.jpg", "notes", ".profile"];
        let free = |name: &str| free(name, |name| taken.contains(&name));
        assert_eq!(free("Photo.jpg"), "Photo 3.jpg");
        assert_eq!(free("Notes"), "Notes 2");
        assert_eq!(free(".profile"), ".profile 2");
        assert_eq!(free("other.jpg"), "other.jpg");
        let long = "é".repeat(127);
        let next = super::free(&long, |name| name == long);
        assert!(next.len() <= 255 && next.ends_with(" 2"));
    }

    #[test]
    fn two_ways_to_write_a_letter_are_one_name() {
        for (apart, whole) in [
            ("U\u{308}bung.txt", "Übung.txt"),
            ("e\u{301}cole", "école"),
            ("Vie\u{323}\u{302}t", "Việt"),
            ("\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}", "한글"),
            ("\u{30cf}\u{309a}\u{30f3}か\u{3099}", "パンが"),
            ("й", "й"),
        ] {
            assert_eq!(whole_letters(apart), whole);
            assert_eq!(same_name(&whole.to_uppercase()), same_name(apart));
        }
        assert_ne!(same_name("école"), same_name("ecole"));
        // A mark that goes with no letter stays.
        assert_eq!(whole_letters("x\u{301}\u{301}"), "x\u{301}\u{301}");
        let taken = [same_name("Übung.txt")];
        let free = free("U\u{308}bung.txt", |name| taken.iter().any(|it| it == name));
        assert!(free.ends_with("bung 2.txt"));
    }

    #[test]
    fn a_name_that_somebody_sends_is_safe_to_keep() {
        for (sent, kept) in [
            ("trip.txt", Some("trip.txt")),
            ("..hidden", Some("hidden")),
            ("a\u{7}b.txt ", Some("ab.txt")),
            ("a/b.txt", None),
            ("..", None),
            (" \n", None),
        ] {
            assert_eq!(from_outside(sent).as_deref(), kept, "{sent:?}");
        }
        let long = from_outside(&format!("{}.jpeg", "é".repeat(300))).unwrap();
        assert!(long.len() <= 200 && long.ends_with("é.jpeg"));
    }

    #[test]
    fn the_ending_that_names_a_kind_is_told_from_a_dot_in_a_name() {
        for (name, end) in [
            ("photo.jpg", ".jpg"),
            ("backup.TAR.gz", ".TAR.gz"),
            ("song.mp3", ".mp3"),
            ("a.7z", ".7z"),
            (".profile", ""),
            (".tar.gz", ".gz"),
            ("Version 1.5", ""),
            ("Letter to Mr. Smith and others", ""),
            ("notes", ""),
            ("one.", ""),
        ] {
            assert_eq!(ending(name), end, "{name}");
        }
    }

    #[test]
    fn a_name_that_cannot_be_kept_is_named_before_home_is_asked() {
        assert_eq!(wrong("Letters 2026"), None);
        assert_eq!(wrong("100% (é).txt"), None);
        for name in ["", "a/b", "a\\b", "..", "a\nb"] {
            assert!(wrong(name).is_some(), "{name:?}");
        }
        assert!(wrong(&"a".repeat(256)).is_some());
    }

    #[test]
    fn sizes_follow_the_common_rule() {
        for (bytes, said) in [
            (0, "0 B"),
            (999, "999 B"),
            (1_000, "1.0 KB"),
            (1_550, "1.6 KB"),
            (999_949, "999.9 KB"),
            (999_950, "1.0 MB"),
            (8_388_608, "8.4 MB"),
            (1_234_000_000, "1.23 GB"),
            (2_500_000_000_000, "2.5 TB"),
        ] {
            assert_eq!(size(bytes), said);
        }
        assert_eq!(count(1, "item"), "1 item");
        assert_eq!(count(0, "item"), "0 items");
    }

    #[test]
    fn letters_sort_and_search_without_case_and_accents() {
        assert_eq!(folded("ÉCOLE Ångström"), "ecole angstrom");
        assert_eq!(folded("e\u{301}cole"), "ecole");
        assert_eq!(folded("ПРИВЕТ 日本"), "привет 日本");
    }

    #[test]
    fn names_in_other_scripts_are_found_and_sorted_by_their_letters() {
        for (written, plain) in [
            ("Straße", "strasse"),
            ("Øre Łódź Ærø Œuvre", "ore lodz aero oeuvre"),
            ("Tiếng Việt", "tieng viet"),
            ("がっこう", "かっこう"),
            ("か\u{3099}っこう", "かっこう"),
            ("パーティー", "ハーティー"),
            ("\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}", "한글"),
            ("أحمد", "احمد"),
            ("ا\u{654}حمد", "احمد"),
            ("مُحَمَّد", "محمد"),
            ("كتـــاب", "كتاب"),
            ("Ｆｉｌｅ１２", "file12"),
        ] {
            assert_eq!(folded(written), plain, "{written}");
        }
        let mut names = ["Zebra", "Öl", "Straße", "Strassen", "Apfel"];
        names.sort_by_key(|name| folded(name));
        assert_eq!(names, ["Apfel", "Öl", "Straße", "Strassen", "Zebra"]);
        for (apart, whole) in [
            ("ا\u{653}", "آ"),
            ("ا\u{654}", "أ"),
            ("ا\u{655}", "إ"),
            ("و\u{654}", "ؤ"),
            ("ي\u{654}", "ئ"),
        ] {
            assert_eq!(whole_letters(apart), whole);
            assert_eq!(same_name(apart), same_name(whole));
        }
    }

    #[test]
    fn archives_are_known_by_their_ending() {
        assert!(is_archive("Backup.TAR.GZ") && extracts("Backup.TAR.GZ"));
        assert!(is_archive("a.7z") && !extracts("a.7z"));
        assert!(!is_archive("zip.txt"));
    }
}
