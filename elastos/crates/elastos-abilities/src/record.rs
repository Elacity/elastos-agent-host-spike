//! The record of use: one line for everything that a part was asked, before it
//! starts and after it ends, and one for every permission that changed. Each
//! line holds the fingerprint of the line before it, so a changed, missing or
//! added line in the middle shows. It names who used what, never what was in it.
//!
//! It has room for two files. When the newer one is full it becomes the older
//! one, under a name that says with which line it begins, and the oldest lines
//! go. So the record of a part that is asked all day never fills the disk.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::files;

const NAME: &str = "record.jsonl";
/// The name of the older file is this, the number of its first line, a dot, and
/// the fingerprint of the line before that one.
const OLDER: &str = "record-from-";
/// A file with this many bytes is full.
const FULL: u64 = 4 * 1024 * 1024;
/// Room for the last line. Every line is far shorter.
const TAIL: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum What {
    Added,
    Removed,
    Allowed,
    TakenBack,
    /// Home said no before the part heard of it.
    Refused,
    Began,
    Ended,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Note {
    /// Who asked, first the one that began it. Empty for the owner alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub who: Vec<String>,
    pub part: String,
    pub part_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ability: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub action: String,
    /// The number of the line in which this use began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub began: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub took_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Line {
    pub number: u64,
    /// Milliseconds since 1970.
    pub at: u64,
    pub what: What,
    pub note: Note,
    /// The fingerprint of the line before this one. The first has none.
    pub before: String,
}

pub(crate) fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as u64)
}

fn fingerprint(line: &[u8]) -> String {
    hex::encode(Sha256::digest(line))
}

fn broken(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.into())
}

/// Which line a file of the record begins with.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Begins {
    number: u64,
    /// The fingerprint of the line before it.
    before: String,
}

impl Begins {
    /// The first line that there ever was.
    fn first() -> Self {
        Self {
            number: 1,
            before: String::new(),
        }
    }

    fn name(&self) -> String {
        format!("{OLDER}{}.{}.jsonl", self.number, self.before)
    }

    fn of(name: &str) -> Option<Self> {
        let rest = name.strip_prefix(OLDER)?.strip_suffix(".jsonl")?;
        let (number, before) = rest.split_once('.')?;
        let hex = before.bytes().all(|byte| byte.is_ascii_hexdigit());
        let begins = Self {
            number: number.parse().ok()?,
            before: before.into(),
        };
        (hex && begins.name() == name).then_some(begins)
    }
}

const NOT_WHOLE: &str = "the last line of the record is not whole";

pub(crate) struct Record {
    folder: PathBuf,
    full: u64,
}

impl Record {
    pub(crate) fn new(folder: &Path) -> Self {
        Self {
            folder: folder.into(),
            full: FULL,
        }
    }

    /// The older files, the oldest first. There are two only when Home stopped
    /// between the change of a name and the removal of the oldest.
    fn older(&self) -> io::Result<Vec<Begins>> {
        let mut older = Vec::new();
        for entry in std::fs::read_dir(&self.folder)? {
            let name = entry?.file_name();
            older.extend(name.to_str().and_then(Begins::of));
        }
        older.sort_by_key(|begins| begins.number);
        Ok(older)
    }

    /// The end of a file: its last whole line, or `None` when it is empty.
    fn end_of(file: &mut File) -> io::Result<Option<Vec<u8>>> {
        let length = file.metadata()?.len();
        file.seek(SeekFrom::Start(length.saturating_sub(TAIL)))?;
        let mut tail = Vec::new();
        Read::by_ref(file).take(TAIL).read_to_end(&mut tail)?;
        let Some(whole) = tail.strip_suffix(b"\n") else {
            return match tail.is_empty() {
                true => Ok(None),
                false => Err(broken(NOT_WHOLE)),
            };
        };
        let last = whole.rsplit(|byte| *byte == b'\n').next();
        Ok(Some(last.unwrap_or(whole).to_vec()))
    }

    /// The number and the fingerprint of the line that the next one follows.
    fn last(&self, file: &mut File) -> io::Result<(u64, String)> {
        let last = match Self::end_of(file)? {
            Some(last) => last,
            // The newer file is new. The older one ends with the last line.
            None => return self.last_of_older(),
        };
        let number = match serde_json::from_slice::<Line>(&last) {
            Ok(line) => line.number,
            Err(_) => {
                let (begins, lines) = self.lines()?;
                begins.number + lines.len() as u64 - 1
            }
        };
        Ok((number, fingerprint(&last)))
    }

    fn last_of_older(&self) -> io::Result<(u64, String)> {
        let Some(older) = self.older()?.pop() else {
            return Ok((0, String::new()));
        };
        let file = File::open(self.folder.join(older.name()))?;
        let (mut number, mut last) = (older.number - 1, Vec::new());
        for line in BufReader::new(file).split(b'\n') {
            (number, last) = (number + 1, line?);
        }
        Ok((number, fingerprint(&last)))
    }

    /// Makes the newer file the older one when it is full. The lines before go,
    /// and only after the new name is on the disk. The name says which line has
    /// to come first, whatever stands in the file, so a change in it still shows.
    fn make_room(&self) -> io::Result<()> {
        let path = self.folder.join(NAME);
        match path.symlink_metadata() {
            Ok(is) if is.len() >= self.full => {}
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
        // One that broke off in the middle is told first.
        if Self::end_of(&mut File::open(&path)?).is_err() {
            return Ok(());
        }
        let older = self.older()?;
        let (number, before) = self.last_of_older()?;
        let begins = Begins {
            number: number + 1,
            before,
        };
        std::fs::rename(&path, self.folder.join(begins.name()))?;
        #[cfg(unix)]
        File::open(&self.folder)?.sync_all()?;
        for older in older.iter().filter(|it| **it != begins) {
            std::fs::remove_file(self.folder.join(older.name()))?;
        }
        Ok(())
    }

    /// Adds a line and returns its number once the line is on the disk.
    pub(crate) fn write(&self, what: What, note: Note) -> io::Result<u64> {
        self.write_all(vec![(what, note)])
    }

    /// Adds all of these lines or none, and returns the number of the last.
    pub(crate) fn write_all(&self, notes: Vec<(What, Note)>) -> io::Result<u64> {
        let _turn = files::turn(&self.folder, ".record.lock")?;
        self.make_room()?;
        let mut options = OpenOptions::new();
        options.read(true).append(true).create(true);
        let mut file = files::private_file(&mut options).open(self.folder.join(NAME))?;
        let length = file.metadata()?.len();
        let (mut last, mut before) = match self.last(&mut file) {
            // Home stopped while it wrote. The line was never acted on, and it
            // stays as it is, so the owner sees that something broke off.
            Err(error) if error.to_string() == NOT_WHOLE => {
                file.write_all(b"\n")?;
                file.sync_data()?;
                return Err(error);
            }
            other => other?,
        };
        let mut text = String::new();
        for (what, note) in notes {
            last += 1;
            let line = serde_json::to_string(&Line {
                number: last,
                at: now(),
                what,
                note,
                before,
            })?;
            before = fingerprint(line.as_bytes());
            text.push_str(&line);
            text.push('\n');
        }
        let written = file.write_all(text.as_bytes());
        if let Err(error) = written.and_then(|()| file.sync_data()) {
            // Whoever asked is told no, so no part of it stays.
            let _ = file.set_len(length);
            return Err(error);
        }
        Ok(last)
    }

    /// Every line that is kept, and which one is the first of them.
    fn lines(&self) -> io::Result<(Begins, Vec<Vec<u8>>)> {
        let older = self.older()?;
        let mut names: Vec<_> = older.iter().map(Begins::name).collect();
        names.push(NAME.into());
        let mut lines = Vec::new();
        for name in names {
            match File::open(self.folder.join(name)) {
                Ok(file) => {
                    for line in BufReader::new(file).split(b'\n') {
                        lines.push(line?);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        let begins = older.into_iter().next();
        Ok((begins.unwrap_or_else(Begins::first), lines))
    }

    /// The newest lines, newest first. A line that cannot be read is left out
    /// here; [`Record::check`] names it.
    pub(crate) fn latest(&self, most: usize) -> io::Result<Vec<Line>> {
        let _turn = files::turn(&self.folder, ".record.lock")?;
        let (_, lines) = self.lines()?;
        let read = lines
            .iter()
            .rev()
            .filter_map(|line| serde_json::from_slice(line).ok());
        Ok(read.take(most).collect())
    }

    /// How many lines the record holds, and what is wrong with it. Lines cut
    /// off at the very end leave no trace in what remains. The oldest ones that
    /// made room are no fault: the name of the older file says where it begins.
    pub(crate) fn check(&self) -> io::Result<(u64, Vec<String>)> {
        let mut wrong = Vec::new();
        let _turn = files::turn(&self.folder, ".record.lock")?;
        let (begins, lines) = self.lines()?;
        let mut before = begins.before;
        for (at, text) in (begins.number..).zip(&lines) {
            match serde_json::from_slice::<Line>(text) {
                Err(_) => wrong.push(format!("line {at} is damaged")),
                Ok(line) if line.number != at || line.before != before => {
                    wrong.push(format!("something was changed before line {at} or in it"));
                }
                Ok(_) => {}
            }
            before = fingerprint(text);
        }
        Ok((lines.len() as u64, wrong))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(part: &str) -> Note {
        Note {
            part: part.into(),
            ..Note::default()
        }
    }

    #[test]
    fn every_change_in_the_record_shows() {
        let folder = tempfile::tempdir().unwrap();
        let record = Record::new(folder.path());
        assert_eq!(record.check().unwrap(), (0, vec![]));
        for number in 1..=4 {
            assert_eq!(
                record
                    .write(What::Began, note(&format!("p{number}")))
                    .unwrap(),
                number
            );
        }
        // Another program of this Home goes on where the first one stopped.
        assert_eq!(
            Record::new(folder.path())
                .write(What::Ended, note("p5"))
                .unwrap(),
            5
        );
        assert_eq!(record.check().unwrap(), (5, vec![]));
        let latest = record.latest(2).unwrap();
        assert_eq!(
            latest.iter().map(|line| line.number).collect::<Vec<_>>(),
            [5, 4]
        );

        let path = folder.path().join(NAME);
        let whole = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = whole.lines().collect();
        let changed = lines[1].replace("p2", "p9");
        for (why, text) in [
            ("before line 3", [lines[0], &changed, lines[2]].join("\n")),
            ("before line 2", [lines[0], lines[2], lines[3]].join("\n")),
            ("before line 1", lines[1..].join("\n")),
            ("before line 3", [lines[0], lines[1], lines[1]].join("\n")),
            ("line 2 is damaged", [lines[0], "{", lines[2]].join("\n")),
        ] {
            std::fs::write(&path, text + "\n").unwrap();
            let (_, wrong) = record.check().unwrap();
            assert!(
                wrong.first().is_some_and(|wrong| wrong.contains(why)),
                "{wrong:?}"
            );
        }
    }

    #[test]
    fn a_line_that_broke_off_stays_and_the_record_goes_on() {
        let folder = tempfile::tempdir().unwrap();
        let record = Record::new(folder.path());
        record.write(What::Began, note("p1")).unwrap();
        let path = folder.path().join(NAME);
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("{\"number\":2,\"at");
        std::fs::write(&path, &text).unwrap();
        record.write(What::Began, note("p2")).unwrap_err();
        assert_eq!(record.write(What::Began, note("p3")).unwrap(), 3);
        assert_eq!(record.write(What::Began, note("p4")).unwrap(), 4);
        assert!(std::fs::read_to_string(&path).unwrap().starts_with(&text));
        // The owner is told of the one line that broke, and of no other.
        assert_eq!(
            record.check().unwrap(),
            (4, vec!["line 2 is damaged".to_string()])
        );
        assert_eq!(record.latest(1).unwrap()[0].note.part, "p4");
    }

    #[test]
    fn a_full_record_keeps_its_newest_lines_and_shows_every_change() {
        let folder = tempfile::tempdir().unwrap();
        let mut record = Record::new(folder.path());
        record.full = 2_000;
        let size = || {
            let files = std::fs::read_dir(folder.path()).unwrap();
            let sizes = files.map(|file| file.unwrap().metadata().unwrap().len());
            sizes.sum::<u64>()
        };
        for number in 1..=200 {
            assert_eq!(record.write(What::Began, note("p")).unwrap(), number);
            // Two files, each full with the line that made it so.
            assert!(size() < 2 * 2_000 + 2 * 400, "{} after {number}", size());
        }
        let (kept, wrong) = record.check().unwrap();
        assert!(
            (10..200).contains(&kept) && wrong.is_empty(),
            "{kept} {wrong:?}"
        );
        assert_eq!(record.latest(1).unwrap()[0].number, 200);

        // Home stopped right after the older file got its name.
        let older = record.older().unwrap();
        assert_eq!(older.len(), 1);
        let newer = folder.path().join(NAME);
        let first = std::fs::read_to_string(&newer).unwrap();
        let first: Line = serde_json::from_str(first.lines().next().unwrap()).unwrap();
        assert_eq!(first.number, record.last_of_older().unwrap().0 + 1);
        let begins = Begins {
            number: first.number,
            before: first.before,
        };
        std::fs::rename(&newer, folder.path().join(begins.name())).unwrap();
        assert_eq!(record.check().unwrap(), (kept, vec![]));
        assert_eq!(record.write(What::Began, note("p")).unwrap(), 201);
        assert_eq!(record.check().unwrap(), (kept + 1, vec![]));

        // Lines that somebody took away from the older file show.
        let path = folder.path().join(older[0].name());
        let text = std::fs::read_to_string(&path).unwrap();
        let (_, rest) = text.split_once('\n').unwrap();
        std::fs::write(&path, rest).unwrap();
        let (_, wrong) = record.check().unwrap();
        assert!(
            wrong[0].contains("something was changed before line"),
            "{wrong:?}"
        );

        // Also when they went before the file became the older one.
        let folder = tempfile::tempdir().unwrap();
        let mut record = Record::new(folder.path());
        for _ in 0..4 {
            record.write(What::Began, note("p")).unwrap();
        }
        let newer = folder.path().join(NAME);
        let text = std::fs::read_to_string(&newer).unwrap();
        std::fs::write(&newer, text.split_once('\n').unwrap().1).unwrap();
        record.full = 1;
        record.write(What::Began, note("p")).unwrap();
        assert_eq!(record.older().unwrap(), [Begins::first()]);
        assert!(!record.check().unwrap().1.is_empty());
    }

    /// The disk is full in the middle of a few lines that belong together. A
    /// limit on the size of a file stands for it, in a process of its own.
    #[cfg(unix)]
    #[test]
    fn lines_that_do_not_all_fit_leave_none_behind() {
        const ROOM: &str = "ELASTOS_TEST_LITTLE_ROOM";
        let Some(at) = std::env::var_os(ROOM) else {
            let folder = tempfile::tempdir().unwrap();
            let mut limited = std::process::Command::new("/bin/sh");
            limited
                .args(["-c", "trap '' XFSZ; ulimit -f 8; exec \"$0\" \"$@\""])
                .arg(std::env::current_exe().unwrap())
                .args(["--exact", "--nocapture"])
                .arg("record::tests::lines_that_do_not_all_fit_leave_none_behind")
                .env(ROOM, folder.path());
            let done = limited.output().unwrap();
            let told = String::from_utf8_lossy(&done.stderr);
            assert!(done.status.success(), "{told}");
            // It was the limited one that did the work.
            assert!(folder.path().join(NAME).exists());
            return;
        };
        let record = Record::new(Path::new(&at));
        let three = || vec![(What::Allowed, note(&"p".repeat(70))); 3];
        let file = Path::new(&at).join(NAME);
        let mut written = 0;
        let before = loop {
            let before = std::fs::read(&file).unwrap_or_default();
            match record.write_all(three()) {
                Ok(last) => written = last,
                Err(_) => break before,
            }
            assert!(written < 1000, "there was no limit");
        };
        assert!(written >= 3);
        assert_eq!(std::fs::read(&file).unwrap(), before);
        assert_eq!(record.check().unwrap(), (written, vec![]));
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_reads_the_record() {
        use std::os::unix::fs::MetadataExt;
        let folder = tempfile::tempdir().unwrap();
        Record::new(folder.path())
            .write(What::Began, note("p1"))
            .unwrap();
        let mode = std::fs::metadata(folder.path().join(NAME)).unwrap().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
