//! What Search looks in: the names of a person's files and folders, and the
//! words of their text files.
//!
//! Every person has one list. It lies beside Library's own records in the
//! person's root and is locked with the same key as the files, so a locked
//! Home finds nothing. It is opened for one request at a time, and nothing of
//! it stays in memory between two. Files without a key have no list on the
//! disk: then Home looks through them each time.
//!
//! The list follows the files by looking at them, not by being told. A look
//! goes through all folders (names, sizes and times, no contents) and then
//! reads the text files that are new or changed, for a limited time. So names
//! are found at once, the words of many files soon after, and a change counts
//! whichever part of Home made it.
//!
//! Chats, the apps' own data and Home's records lie in `.AppData`. No look
//! goes there, nor into Trash, Spaces or any folder that Library hides.

use super::browsers_files::left_out;
use super::{
    held, is_damaged_principal_root_object, is_unencrypted_principal_root_object,
    library_target_from_root, make_parent_folders, mime_for_name, now_ts, rooted_localhost_fs_path,
    viewer_ids_for_name, LibraryContext,
};
use anyhow::anyhow;
use elastos_common::held_path::NameKind;
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::path::Path;
use std::time::{Duration, Instant};

pub(crate) const ANSWER_SCHEMA: &str = "elastos.library.search/v1";
/// One thing that was found.
pub(crate) const FOUND_SCHEMA: &str = "elastos.library.found/v1";
/// The first bytes of a list. A list of another version is made again.
const MARK: &[u8] = b"elastos.library.search-list/v1\n";
/// With its lock a list stays under the 16 MiB that Home takes for one object
/// of a person when it locks their files.
const MOST_BYTES: usize = 11 * 1024 * 1024;
/// With less than this left a list is full.
const LEAST_ROOM: usize = 32 * 1024;
const MOST_THINGS: usize = 100_000;
const MOST_DEPTH: usize = 64;
/// As it lies on the disk. A longer text is found by its name.
const MOST_TEXT_BYTES: u64 = 6 * 1024 * 1024;
const MOST_WORDS: usize = 16_384;
const MOST_WORD_BYTES: usize = 48;
const MOST_ASKED_BYTES: usize = 256;
const MOST_ASKED_WORDS: usize = 8;
const MOST_ANSWERS: usize = 50;
/// How long one look reads texts. Library waits for this helper meanwhile.
const READS: Duration = Duration::from_millis(200);
/// The same for files without a key, whose words are not kept.
const READS_UNKEPT: Duration = Duration::from_millis(800);

/// Files that are text. The rest is found by name.
const TEXTS: &[&str] = &[
    "txt", "md", "markdown", "text", "csv", "tsv", "log", "html", "htm", "xml", "json", "yaml",
    "yml", "toml", "ini", "conf", "cfg", "tex", "rst", "org", "srt", "vtt", "ics", "vcf", "eml",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Text {
    /// A folder, a picture, a film.
    None,
    /// New or changed. Its words come with one of the next looks.
    Waits,
    Read,
    /// Too long, damaged, or no text after all.
    Left,
    /// The list was full.
    NoRoom,
}

impl Text {
    const ALL: [Self; 5] = [
        Self::None,
        Self::Waits,
        Self::Read,
        Self::Left,
        Self::NoRoom,
    ];
}

#[derive(Clone, Debug)]
struct Thing<'a> {
    /// The place of its folder in the list plus one. 0 is the person's root.
    folder: usize,
    is_folder: bool,
    text: Text,
    /// It changed in the second in which it was read, and times are whole
    /// seconds. The next look reads it once more.
    again: bool,
    name: Cow<'a, str>,
    size: u64,
    modified: u64,
    /// The places of its words in the list of words, in order, each as the
    /// distance from the one before.
    words: &'a [u8],
}

/// Words in alphabetical order, one text after the other.
#[derive(Default)]
struct Words {
    text: String,
    ends: Vec<usize>,
}

impl Words {
    fn push(&mut self, word: &str) -> usize {
        self.text.push_str(word);
        self.ends.push(self.text.len());
        self.ends.len() - 1
    }

    fn get(&self, at: usize) -> &str {
        let start = at.checked_sub(1).map_or(0, |before| self.ends[before]);
        &self.text[start..self.ends[at]]
    }

    fn first_not(&self, before: impl Fn(&str) -> bool) -> usize {
        let (mut low, mut high) = (0, self.ends.len());
        while low < high {
            let middle = low + (high - low) / 2;
            match before(self.get(middle)) {
                true => low = middle + 1,
                false => high = middle,
            }
        }
        low
    }

    fn has(&self, word: &str) -> bool {
        let at = self.first_not(|other| other < word);
        at < self.ends.len() && self.get(at) == word
    }

    /// The places of all words that begin with `start`.
    fn beginning_with(&self, start: &str) -> Range<usize> {
        self.first_not(|word| word < start)
            ..self.first_not(|word| word < start || word.starts_with(start))
    }
}

fn put(out: &mut Vec<u8>, mut number: u64) {
    while number >= 0x80 {
        out.push((number & 0x7f) as u8 | 0x80);
        number >>= 7;
    }
    out.push(number as u8);
}

fn put_part(out: &mut Vec<u8>, part: &[u8]) {
    put(out, part.len() as u64);
    out.extend_from_slice(part);
}

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn number(&mut self) -> Option<u64> {
        let mut number = 0;
        for shift in (0..64).step_by(7) {
            let (first, rest) = self.0.split_first()?;
            self.0 = rest;
            number |= u64::from(first & 0x7f) << shift;
            if first & 0x80 == 0 {
                return Some(number);
            }
        }
        None
    }

    fn count(&mut self) -> Option<usize> {
        usize::try_from(self.number()?).ok()
    }

    fn part(&mut self) -> Option<&'a [u8]> {
        let count = self.count()?;
        let (part, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(part)
    }
}

/// The places that [`Thing::words`] holds.
fn places(words: &[u8]) -> impl Iterator<Item = usize> + '_ {
    let mut bytes = Bytes(words);
    let mut place = 0;
    std::iter::from_fn(move || {
        place += bytes.count()?;
        Some(place)
    })
}

#[derive(Default)]
struct List<'a> {
    things: Vec<Thing<'a>>,
    words: Words,
}

impl<'a> List<'a> {
    /// `None` when these are not the bytes of a list.
    fn open(bytes: &'a [u8]) -> Option<Self> {
        let mut bytes = Bytes(bytes.strip_prefix(MARK)?);
        let count = bytes.count().filter(|count| *count <= MOST_THINGS)?;
        let mut things = Vec::with_capacity(count);
        for at in 0..count {
            let folder = bytes.count().filter(|folder| *folder <= at)?;
            let marks = bytes.count()?;
            things.push(Thing {
                folder,
                is_folder: marks & 1 != 0,
                again: marks & 2 != 0,
                text: *Text::ALL.get(marks >> 2)?,
                name: Cow::Borrowed(std::str::from_utf8(bytes.part()?).ok()?),
                size: bytes.number()?,
                modified: bytes.number()?,
                words: &[],
            });
        }
        let mut words = Words::default();
        let mut word = String::new();
        for _ in 0..bytes.count()? {
            word.truncate(bytes.count().filter(|same| word.is_char_boundary(*same))?);
            word.push_str(std::str::from_utf8(bytes.part()?).ok()?);
            words.push(&word);
        }
        for thing in &mut things {
            thing.words = bytes.part()?;
        }
        bytes.0.is_empty().then_some(Self { things, words })
    }

    /// The address of a thing below the person's root.
    fn uri(&self, root: &str, at: usize) -> String {
        uri(&self.things, root, at)
    }
}

fn uri(things: &[Thing<'_>], root: &str, at: usize) -> String {
    let mut names = vec![things[at].name.as_ref()];
    let mut folder = things[at].folder;
    // A folder always stands before what it holds.
    while let Some(above) = folder.checked_sub(1) {
        names.push(&things[above].name);
        folder = things[above].folder;
    }
    names.push(root);
    names.reverse();
    names.join("/")
}

/// The bytes of a list, from things of the list before, new things, and the
/// words that were read for some of them. `None` when the list before is
/// damaged.
fn sealed(
    things: &[Thing<'_>],
    before: &Words,
    read: &HashMap<usize, BTreeSet<String>>,
) -> Option<Vec<u8>> {
    let mut used = vec![false; before.ends.len()];
    for thing in things {
        for place in places(thing.words) {
            *used.get_mut(place)? = true;
        }
    }
    let fresh: BTreeSet<&str> = read.values().flatten().map(String::as_str).collect();
    let mut fresh = fresh.into_iter().peekable();
    let mut now = Words::default();
    let mut moved = vec![0; used.len()];
    let mut new = HashMap::new();
    for (at, used) in used.into_iter().enumerate() {
        let word = before.get(at);
        while let Some(earlier) = fresh.next_if(|fresh| *fresh < word) {
            new.insert(earlier, now.push(earlier));
        }
        let read_again = fresh.next_if_eq(&word);
        if used || read_again.is_some() {
            moved[at] = now.push(word);
        }
        if let Some(word) = read_again {
            new.insert(word, moved[at]);
        }
    }
    for word in fresh {
        new.insert(word, now.push(word));
    }

    let mut out = MARK.to_vec();
    put(&mut out, things.len() as u64);
    for thing in things {
        put(&mut out, thing.folder as u64);
        let text = Text::ALL.iter().position(|text| *text == thing.text)?;
        put(
            &mut out,
            u64::from(thing.is_folder) | u64::from(thing.again) << 1 | (text as u64) << 2,
        );
        put_part(&mut out, thing.name.as_bytes());
        put(&mut out, thing.size);
        put(&mut out, thing.modified);
    }
    put(&mut out, now.ends.len() as u64);
    let mut last = "";
    for at in 0..now.ends.len() {
        let word = now.get(at);
        let same = last
            .char_indices()
            .zip(word.chars())
            .find(|((_, one), other)| one != other)
            .map_or(last.len().min(word.len()), |((at, _), _)| at);
        put(&mut out, same as u64);
        put_part(&mut out, &word.as_bytes()[same..]);
        last = word;
    }
    let mut words = Vec::new();
    for (at, thing) in things.iter().enumerate() {
        words.clear();
        let mut last = 0;
        let mut add = |place: usize| {
            put(&mut words, (place - last) as u64);
            last = place;
        };
        match read.get(&at) {
            Some(read) => read.iter().for_each(|word| add(new[word.as_str()])),
            None => places(thing.words).for_each(|place| add(moved[place])),
        }
        put_part(&mut out, &words);
    }
    Some(out)
}

/// Letters as Search compares them: small, without accents, and in one
/// spelling, whichever keyboard or computer wrote the name.
fn plain(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    for letter in text.chars().flat_map(char::to_lowercase) {
        match letter {
            '\u{300}'..='\u{36f}' | '\u{3099}' | '\u{309a}' => {}
            'ß' => plain.push_str("ss"),
            'æ' => plain.push_str("ae"),
            'œ' => plain.push_str("oe"),
            'þ' => plain.push_str("th"),
            'ς' => plain.push('σ'),
            // Hangul that is written letter by letter becomes syllables.
            '\u{1161}'..='\u{1175}' => {
                let first = plain.pop().map(|last| (u32::from(last), last));
                let vowel = u32::from(letter) - 0x1161;
                match first {
                    Some((first @ 0x1100..=0x1112, _)) => {
                        let syllable = 0xac00 + ((first - 0x1100) * 21 + vowel) * 28;
                        plain.extend(char::from_u32(syllable));
                    }
                    Some((_, last)) => plain.extend([last, letter]),
                    None => plain.push(letter),
                }
            }
            '\u{11a8}'..='\u{11c2}' => match plain.pop().map(|last| (u32::from(last), last)) {
                Some((open @ 0xac00..=0xd7a3, _)) if (open - 0xac00).is_multiple_of(28) => {
                    plain.extend(char::from_u32(open + u32::from(letter) - 0x11a7));
                }
                last => plain.extend(last.map(|(_, last)| last).into_iter().chain([letter])),
            },
            _ => plain.push(base(letter)),
        }
    }
    plain
}

/// The letter below an accent.
fn base(letter: char) -> char {
    const LATIN: &[(&str, char)] = &[
        ("àáâãäåāăą", 'a'),
        ("çćĉċč", 'c'),
        ("ďđð", 'd'),
        ("èéêëēĕėęě", 'e'),
        ("ĝğġģ", 'g'),
        ("ĥħ", 'h'),
        ("ìíîïĩīĭįı", 'i'),
        ("ĵ", 'j'),
        ("ķ", 'k'),
        ("ĺļľŀł", 'l'),
        ("ñńņň", 'n'),
        ("òóôõöøōŏőơ", 'o'),
        ("ŕŗř", 'r'),
        ("śŝşšș", 's'),
        ("ţťŧț", 't'),
        ("ùúûüũūŭůűųư", 'u'),
        ("ŵ", 'w'),
        ("ýÿŷ", 'y'),
        ("źżž", 'z'),
    ];
    const VOICED: &str =
        "がぎぐげござじずぜぞだぢづでどばびぶべぼぱぴぷぺぽガギグゲゴザジズゼゾダヂヅデドバビブベボパピプペポヴ";
    const UNVOICED: &str =
        "かきくけこさしすせそたちつてとはひふへほはひふへほカキクケコサシスセソタチツテトハヒフヘホハヒフヘホウ";
    match letter {
        '\u{0}'..='\u{7f}' => letter,
        '\u{c0}'..='\u{21b}' => LATIN
            .iter()
            .find(|(letters, _)| letters.contains(letter))
            .map_or(letter, |(_, base)| *base),
        // Vietnamese.
        '\u{1ea0}'..='\u{1eb7}' => 'a',
        '\u{1eb8}'..='\u{1ec7}' => 'e',
        '\u{1ec8}'..='\u{1ecb}' => 'i',
        '\u{1ecc}'..='\u{1ee3}' => 'o',
        '\u{1ee4}'..='\u{1ef1}' => 'u',
        '\u{1ef2}'..='\u{1ef9}' => 'y',
        '\u{304c}'..='\u{30f4}' => VOICED
            .chars()
            .position(|voiced| voiced == letter)
            .and_then(|at| UNVOICED.chars().nth(at))
            .unwrap_or(letter),
        _ => letter,
    }
}

/// Scripts that put no space between words.
fn runs_on(letter: char) -> bool {
    matches!(letter,
        '\u{e01}'..='\u{e4e}' | '\u{e80}'..='\u{edf}' | '\u{1000}'..='\u{109f}'
        | '\u{1780}'..='\u{17dd}' | '\u{3041}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{2fa1f}')
}

/// The words of a text in [`plain`] letters. Where a script puts no space
/// between words, every two neighbouring letters count as one.
fn words(plain: &str, mut each: impl FnMut(&str)) {
    let kind = |letter: char| match letter {
        _ if runs_on(letter) => 2,
        _ if letter.is_alphanumeric() => 1,
        _ => 0,
    };
    let mut rest = plain;
    while let Some(first) = rest.chars().next() {
        let which = kind(first);
        let end = rest
            .find(|letter: char| kind(letter) != which)
            .unwrap_or(rest.len());
        let (run, after) = rest.split_at(end);
        match which {
            1 => each(&run[..run.floor_char_boundary(MOST_WORD_BYTES)]),
            2 => {
                let mut starts = run.char_indices().map(|(at, _)| at);
                while let Some(start) = starts.next() {
                    each(&run[start..starts.clone().nth(1).unwrap_or(run.len())]);
                }
            }
            _ => {}
        }
        rest = after;
    }
}

fn is_text(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, kind)| {
        TEXTS
            .iter()
            .any(|text| text.len() == kind.len() && text.eq_ignore_ascii_case(kind))
    })
}

/// `None` when the bytes are no text, whatever the name says.
fn text_of(name: &str, bytes: &[u8]) -> Option<String> {
    let wide = |order: fn([u8; 2]) -> u16| {
        let pairs = bytes[2..].chunks_exact(2);
        char::decode_utf16(pairs.map(|pair| order([pair[0], pair[1]])))
            .map(|letter| letter.unwrap_or(' '))
            .collect::<String>()
    };
    let text = match bytes {
        [0xff, 0xfe, ..] => wide(u16::from_le_bytes),
        [0xfe, 0xff, ..] => wide(u16::from_be_bytes),
        _ if bytes.contains(&0) => return None,
        _ => String::from_utf8_lossy(bytes).into_owned(),
    };
    let kind = name.rsplit('.').next().unwrap_or_default();
    if !["html", "htm", "xml"].contains(&kind.to_ascii_lowercase().as_str()) {
        return Some(text);
    }
    // What a person reads there, without the names of the tags.
    let mut inside = false;
    let shown = text.chars().map(|letter| {
        inside = (inside || letter == '<') && letter != '>';
        match inside || letter == '>' {
            true => ' ',
            false => letter,
        }
    });
    Some(shown.collect())
}

/// The words of one file. `None` when it has none for Search.
fn read_words(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
    name: &str,
) -> anyhow::Result<Option<BTreeSet<String>>> {
    let read = library_target_from_root(data_dir, context.root(), uri).and_then(|target| {
        // This read never writes: looking at a file leaves it as it is.
        let bytes = context.read(data_dir, &target.uri, &target.path)?;
        Ok(zeroize::Zeroizing::new(bytes))
    });
    let bytes = match read {
        Ok(bytes) => bytes,
        Err(error) if is_locked(&error) => return Err(error),
        Err(_) => return Ok(None),
    };
    let Some(text) = text_of(name, &bytes) else {
        return Ok(None);
    };
    let mut found = BTreeSet::new();
    words(&plain(&text), |word| {
        if found.len() < MOST_WORDS && !found.contains(word) {
            found.insert(word.to_string());
        }
    });
    Ok(Some(found))
}

fn is_locked(error: &anyhow::Error) -> bool {
    #[cfg(any(unix, test))]
    let locked = |cause: &(dyn std::error::Error + 'static)| {
        cause.is::<crate::home_key_custody::HomeLockedError>()
    };
    #[cfg(not(any(unix, test)))]
    let locked = |_: &(dyn std::error::Error + 'static)| false;
    error.chain().any(locked)
}

/// Everything in the person's folders as it is now. What did not change since
/// the list before keeps its words. The answer says whether anything did.
fn look_around<'a>(
    data_dir: &Path,
    root: &str,
    before: &List<'a>,
    now: u64,
) -> anyhow::Result<(Vec<Thing<'a>>, bool)> {
    let known: HashMap<(usize, &str), usize> = before
        .things
        .iter()
        .enumerate()
        .map(|(at, thing)| ((thing.folder, thing.name.as_ref()), at))
        .collect();
    let mut things: Vec<Thing<'a>> = Vec::with_capacity(before.things.len());
    let (mut kept, mut changed) = (0, false);
    // A folder to look in: its place in the new list and in the one before,
    // each plus one, its address, and how deep it lies.
    let mut folders = vec![(0, Some(0), root.to_string(), 0)];
    'folders: while let Some((folder, was, folder_uri, depth)) = folders.pop() {
        // The rules for a place are Library's own: nothing behind a link and
        // nothing of an app.
        let entries = library_target_from_root(data_dir, root, &folder_uri)
            .and_then(|target| Ok((held(data_dir, &target.path)?.entries()?, target.path)));
        let (mut entries, path) = match entries {
            Ok(found) => found,
            Err(error) if depth == 0 && !is_missing(&error) => return Err(error),
            Err(_) => continue,
        };
        entries.sort_by(|one, other| one.name.cmp(&other.name));
        for entry in entries {
            let is_folder = entry.kind == NameKind::Folder;
            let Ok(name) = entry.name.into_string() else {
                continue;
            };
            // Library hides names with a dot in front, and Home's own folders,
            // Trash too, are of that kind.
            if name.trim_start().starts_with('.')
                || name.trim_end() != name
                || depth < 3 && left_out(&folder_uri, &path, &name)
                || !matches!(entry.kind, NameKind::File | NameKind::Folder)
            {
                continue;
            }
            if things.len() == MOST_THINGS {
                break 'folders;
            }
            let modified = entry.modified.unwrap_or(0);
            let old = was
                .and_then(|was| known.get(&(was, name.as_str())))
                .copied()
                .filter(|old| before.things[*old].is_folder == is_folder);
            if is_folder && depth < MOST_DEPTH {
                let place = things.len() + 1;
                let uri = format!("{folder_uri}/{name}");
                folders.push((place, old.map(|old| old + 1), uri, depth + 1));
            }
            let old = old.map(|old| &before.things[old]);
            kept += usize::from(old.is_some());
            let same = old.filter(|old| {
                old.size == entry.size && old.modified == modified && !old.again || is_folder
            });
            let mut thing = match same {
                Some(old) => Thing {
                    folder,
                    name: old.name.clone(),
                    ..*old
                },
                None => {
                    let text = match !is_folder && is_text(&name) {
                        true if entry.size > MOST_TEXT_BYTES => Text::Left,
                        true => Text::Waits,
                        false => Text::None,
                    };
                    changed = true;
                    Thing {
                        folder,
                        is_folder,
                        text,
                        again: false,
                        name: Cow::Owned(name),
                        size: 0,
                        modified: 0,
                        words: &[],
                    }
                }
            };
            changed |= thing.modified != modified;
            thing.modified = modified;
            thing.size = if is_folder { 0 } else { entry.size };
            thing.again = thing.text == Text::Waits && (now..now + 3).contains(&(modified + 1));
            things.push(thing);
        }
    }
    Ok((things, changed || kept != before.things.len()))
}

fn is_missing(error: &anyhow::Error) -> bool {
    let missing = |error: &std::io::Error| error.kind() == std::io::ErrorKind::NotFound;
    error
        .chain()
        .filter_map(|cause| cause.downcast_ref())
        .any(missing)
}

/// One look: the list as it is after it.
fn look(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    before: &[u8],
    reads: Duration,
) -> anyhow::Result<Option<Vec<u8>>> {
    let list = List::open(before).unwrap_or_default();
    let root = context.root();
    let (mut things, mut changed) = look_around(data_dir, root, &list, now_ts())?;
    if before.len() < MOST_BYTES / 2 {
        for thing in things.iter_mut().filter(|it| it.text == Text::NoRoom) {
            thing.text = Text::Waits;
        }
    }
    let mut waiting: Vec<usize> = (0..things.len())
        .filter(|at| things[*at].text == Text::Waits)
        .collect();
    // What a person had in hand last is found first.
    waiting.sort_by_key(|at| std::cmp::Reverse(things[*at].modified));
    let mut room = MOST_BYTES.saturating_sub(before.len());
    let mut read = HashMap::new();
    let started = Instant::now();
    for at in waiting {
        if !read.is_empty() && started.elapsed() >= reads {
            break;
        }
        if room < LEAST_ROOM {
            changed = true;
            things[at].text = Text::NoRoom;
            continue;
        }
        let found = read_words(data_dir, context, &uri(&things, root, at), &things[at].name)?;
        // A word that the list has already costs its place only.
        let costs = |word: &String| match list.words.has(word) {
            true => 2,
            false => word.len() + 4,
        };
        let needs = found.iter().flatten().map(costs).sum::<usize>();
        if needs > room && !read.is_empty() {
            // The next look knows how long the list really is.
            break;
        }
        changed = true;
        things[at].text = match &found {
            None => Text::Left,
            Some(_) if needs > room => Text::NoRoom,
            Some(_) => Text::Read,
        };
        room = room.saturating_sub(needs);
        let kept = things[at].text == Text::Read;
        read.insert(at, found.filter(|_| kept).unwrap_or_default());
    }
    if !changed && !before.is_empty() {
        return Ok(None);
    }
    match sealed(&things, &list.words, &read) {
        // Its numbers do not fit together. Everything can be read again.
        None if !before.is_empty() => look(data_dir, context, &[], reads),
        now => Ok(now),
    }
}

fn list_uri(root: &str) -> String {
    format!("{root}/.AppData/LocalHost/.Runtime/Library/search-list.bin")
}

/// The list on the disk, or nothing when there is none yet. A damaged one
/// counts as none: everything in it can be read again from the files.
fn kept_list(data_dir: &Path, context: &LibraryContext<'_>) -> anyhow::Result<Vec<u8>> {
    let uri = list_uri(context.root());
    let path = rooted_localhost_fs_path(data_dir, &uri)
        .ok_or_else(|| anyhow!("invalid library search list path"))?;
    match context.read(data_dir, &uri, &path) {
        Ok(bytes) if List::open(&bytes).is_some() => Ok(bytes),
        Ok(_) => Ok(Vec::new()),
        Err(error)
            if is_missing(&error)
                || is_damaged_principal_root_object(&error)
                || is_unencrypted_principal_root_object(&error) =>
        {
            Ok(Vec::new())
        }
        Err(error) => Err(error),
    }
}

fn keep_list(data_dir: &Path, context: &LibraryContext<'_>, list: &[u8]) -> anyhow::Result<()> {
    let uri = list_uri(context.root());
    let path = rooted_localhost_fs_path(data_dir, &uri)
        .ok_or_else(|| anyhow!("invalid library search list path"))?;
    anyhow::ensure!(
        list.len() <= MOST_BYTES + MOST_BYTES / 8,
        std::io::Error::other("the list of Search is too long to keep")
    );
    make_parent_folders(data_dir, &path)?;
    context.write(data_dir, &uri, &path, list, false)
}

/// Search in one person's files. With `look_first` the list is brought up to
/// date before, as far as one look gets. `waiting` in the answer says how many
/// texts are still to be read; another look goes on with them.
pub(super) fn answer(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    query: &str,
    limit: Option<usize>,
    look_first: bool,
) -> anyhow::Result<Value> {
    // The list is contents. Metadata alone does not open it.
    context.guard_mutation()?;
    let has_key = context.protection_key_id(data_dir)?.is_some();
    let mut list = match has_key {
        true => zeroize::Zeroizing::new(kept_list(data_dir, context)?),
        false => zeroize::Zeroizing::default(),
    };
    let known = !list.is_empty();
    if look_first || !has_key {
        // A longer list takes longer to write, and then more is read for it.
        let more = Duration::from_millis(list.len() as u64 / 40_000);
        let reads = if has_key { READS + more } else { READS_UNKEPT };
        if let Some(now) = look(data_dir, context, &list, reads)? {
            list = zeroize::Zeroizing::new(now);
            if has_key {
                match keep_list(data_dir, context, &list) {
                    // A full disk keeps no list, and the person still finds.
                    Err(error) if !is_locked(&error) && is_from_the_disk(&error) => {
                        tracing::warn!("Search could not keep its list: {error:#}");
                    }
                    kept => kept?,
                }
            }
        }
    }
    let list = List::open(&list).unwrap_or_default();
    let count = |text: Text| list.things.iter().filter(|it| it.text == text).count();
    let mut answer = json!({
        "schema": ANSWER_SCHEMA,
        "known": known || look_first || !has_key,
        "things": list.things.len(),
        "waiting": if has_key { count(Text::Waits) } else { 0 },
        "names_only": count(Text::Left) + count(Text::NoRoom)
            + if has_key { 0 } else { count(Text::Waits) },
        "found": 0,
        "hits": [],
    });
    let limit = limit.unwrap_or(MOST_ANSWERS).min(MOST_ANSWERS);
    let found = find(&list, query);
    answer["found"] = json!(found.len());
    answer["hits"] = found
        .into_iter()
        .take(limit)
        .map(|hit| shown(data_dir, context, &list, hit))
        .collect();
    Ok(answer)
}

fn is_from_the_disk(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.is::<std::io::Error>())
}

#[derive(Debug, PartialEq, Eq)]
struct Hit {
    at: usize,
    /// How well it fits, 1 to 5.
    fits: u8,
    by_name: bool,
}

/// What somebody looks for, in [`plain`] letters.
pub(crate) struct Asked {
    whole: String,
    words: Vec<String>,
}

impl Asked {
    pub(crate) fn new(asked: &str) -> Self {
        let whole = plain(asked[..asked.floor_char_boundary(MOST_ASKED_BYTES)].trim());
        let mut each: Vec<String> = Vec::new();
        words(&whole, |word| {
            if each.len() < MOST_ASKED_WORDS && !each.iter().any(|asked| asked == word) {
                each.push(word.to_string());
            }
        });
        Self { whole, words: each }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.whole.is_empty()
    }

    /// Whether a text has all of it.
    pub(crate) fn is_in(&self, text: &str) -> bool {
        let text = plain(text);
        let every = !self.words.is_empty() && self.words.iter().all(|word| text.contains(word));
        !self.is_empty() && (every || text.contains(&self.whole))
    }

    /// The part of a longer text where it stands, on one line.
    pub(crate) fn part_of(&self, text: &str) -> String {
        const BEFORE: usize = 32;
        const LETTERS: usize = 160;
        let line: Vec<char> = text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .collect();
        let mut plain_line = String::new();
        // Where each letter begins in the plain spelling.
        let starts: Vec<usize> = line
            .iter()
            .map(|letter| {
                let start = plain_line.len();
                plain_line.push_str(&plain(letter.encode_utf8(&mut [0; 4])));
                start
            })
            .collect();
        let place = std::iter::once(&self.whole)
            .chain(&self.words)
            .find_map(|word| plain_line.find(word.as_str()))
            .map_or(0, |place| starts.partition_point(|start| *start < place));
        let mut from = place.saturating_sub(BEFORE);
        // Begin with a whole word where one begins nearby.
        if from > 0 {
            let space = line[from..place].iter().position(|letter| *letter == ' ');
            from += space.map_or(0, |space| space + 1);
        }
        let to = line.len().min(from + LETTERS);
        let part: String = line[from..to].iter().collect();
        let before = if from > 0 { "… " } else { "" };
        let after = if to < line.len() { "…" } else { "" };
        format!("{before}{}{after}", part.trim_end())
    }
}

/// Everything that has all asked words, in its name or in its text. The best
/// comes first, and of equals the one that changed last.
fn find(list: &List<'_>, query: &str) -> Vec<Hit> {
    let asked = Asked::new(query);
    if asked.is_empty() {
        return Vec::new();
    }
    let ranges: Vec<_> = asked
        .words
        .iter()
        .map(|word| list.words.beginning_with(word))
        .collect();
    let all = (1u32 << ranges.len()) - 1;
    let mut hits = Vec::new();
    for (at, thing) in list.things.iter().enumerate() {
        let name = plain(&thing.name);
        let mut has = 0u32;
        for (bit, word) in asked.words.iter().enumerate() {
            has |= u32::from(name.contains(word.as_str())) << bit;
        }
        let by_name = has == all && all != 0;
        let fits = match name.find(&asked.whole) {
            Some(0) => 5,
            Some(at) if !name[..at].ends_with(char::is_alphanumeric) => 4,
            Some(_) => 3,
            None if by_name => 2,
            None => {
                for place in places(thing.words) {
                    for (bit, range) in ranges.iter().enumerate() {
                        has |= u32::from(range.contains(&place)) << bit;
                    }
                    if has == all {
                        break;
                    }
                }
                if has != all || all == 0 {
                    continue;
                }
                1
            }
        };
        hits.push(Hit {
            at,
            fits,
            by_name: fits > 1,
        });
    }
    hits.sort_by(|one, other| {
        let (a, b) = (&list.things[one.at], &list.things[other.at]);
        other
            .fits
            .cmp(&one.fits)
            .then_with(|| b.modified.cmp(&a.modified))
            .then_with(|| a.name.cmp(&b.name))
    });
    hits
}

/// One hit as a page or an app gets it.
fn shown(data_dir: &Path, context: &LibraryContext<'_>, list: &List<'_>, hit: Hit) -> Value {
    let thing = &list.things[hit.at];
    let root = context.root();
    let uri = list.uri(root, hit.at);
    let folder = thing.folder.checked_sub(1);
    let mut shown = json!({
        "schema": FOUND_SCHEMA,
        "uri": uri,
        "name": thing.name,
        "kind": if thing.is_folder { "directory" } else { "file" },
        "mime": if thing.is_folder { "inode/directory" } else { mime_for_name(&thing.name) },
        "modified_at": thing.modified,
        "folder": folder.map_or("Home", |folder| &list.things[folder].name),
        "folder_uri": folder.map_or(root.to_string(), |folder| list.uri(root, folder)),
        "found_in": if hit.by_name { "name" } else { "text" },
    });
    if thing.is_folder {
        let inside = |it: &&Thing<'_>| it.folder == hit.at + 1;
        shown["items"] = json!(list.things.iter().filter(inside).count());
    } else {
        // The size of what the person has, not of the locked file.
        let size = library_target_from_root(data_dir, root, &uri).and_then(|target| {
            let key = context.protection_key_id(data_dir)?;
            context.content_bound(data_dir, &target.uri, &target.path, key.as_deref())
        });
        shown["size"] = json!(size.unwrap_or(thing.size));
        // The app for this kind of file, whether it is installed or not.
        shown["opens_in"] = json!(viewer_ids_for_name(&thing.name).first());
    }
    shown
}

#[cfg(all(test, unix))]
#[path = "search_tests.rs"]
mod tests;
