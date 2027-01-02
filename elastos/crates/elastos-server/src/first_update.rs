//! A power cut in the first update of a Home that ran a version before 3.0.
//!
//! The updater of that version runs this update, and nobody can change it any
//! more. When it is cut off before it replaced its program, that program answers
//! the next start of Home, and it asks for `elastos update` or gives up. But it
//! starts the new program once before it changes anything, to read its version.
//! In that moment this file prepares the way back ([`before_the_first_change`]):
//!
//! - a second name for the new program beside the installed one, which takes no room;
//! - a note that names this start of the computer;
//! - an entry that the system runs at the next sign-in of this account;
//! - a keeper, this program again, that stays as long as the updater works.
//!
//! An updater in a terminal replaces the installed parts one by one and saves no
//! copy. So the keeper makes an independent one, for the updater still needs to
//! read each original with a single name. It is whole only when each part was still
//! the old one after it had been copied. System already saves its own copies.
//!
//! Whatever waits for the disk is the keeper's work: it brings the way back to the
//! disk, and then makes the copy. The version check waits a moment for its word. A
//! slow disk takes longer than the updater waits for the version; then the update
//! goes on, and so does the keeper.
//!
//! After a power cut there is no keeper. The entry runs before the person can start
//! Home. It puts right what is left ([`InstallTransaction::settle_after_power_cut`])
//! and goes. The new version does the same when it is installed already and Home
//! starts, and the keeper when only the updater was ended.
//!
//! After an update that was not cut the keeper removes all of this, once the
//! updater has ended. The person can already type the next command then, so that
//! command waits for the keeper ([`after_the_first_update`]).
use std::ffi::OsString;
use std::fs;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

use crate::host_lock::FileLock;
use crate::install_transaction::{
    InstallTransaction, InstallationGuard, InstallationLockBusy, Settled,
};

/// The hidden command of the entry: `<program> __first-update <data folder> <program of Home>`.
const COMMAND: &str = "__first-update";
/// The same for the keeper, with the number and the birth of the updater after it, the
/// name of this update, and the request when System asked for it.
const KEEP: &str = "__first-update-keep";
/// Beside the installed program, so that it is on the same volume.
const PROGRAM: &str = ".elastos.first-update";
/// In the data folder.
const NOTE: &str = "first-update.json";
const PARTS: &str = "first-update-parts";
/// The updater waits five seconds for the version.
const PREPARE_WITHIN: Duration = Duration::from_secs(3);
/// So much of that is for the answer. A copy that is not whole by then goes on alone.
const ANSWER_WITHIN: Duration = Duration::from_millis(500);
/// How often the keeper looks whether the updater still works.
const LOOK_AGAIN: Duration = Duration::from_millis(100);
/// How long a Home needs to end, after its updater is gone.
const ENDS_WITHIN: Duration = Duration::from_secs(60);
/// How long the keeper waits for a start of Home that finishes the update.
const STARTS_WITHIN: Duration = Duration::from_secs(600);
/// How long the next command of the person waits for the keeper, which removes a
/// whole saved copy.
const TIDY_WITHIN: Duration = Duration::from_secs(30);
/// What a release may put into the data folder.
const PART_FOLDERS: [&str; 5] = ["bin", "capsules", "libexec", "tools", "scripts"];

#[derive(Debug, Deserialize, Serialize)]
struct Note {
    schema: String,
    binary: PathBuf,
    /// The start of the computer in which the update began.
    boot: Option<String>,
    /// Whether every installed part has a complete copy in [`PARTS`].
    parts: bool,
    /// The update that this is about. A person can stop one on a slow disk and begin
    /// again while the first keeper still works.
    #[serde(default)]
    updater: String,
    /// The keeper has done all that the version check asked of it.
    #[serde(default)]
    ready: bool,
    /// Why the keeper cannot do it.
    #[serde(default)]
    cannot: Option<String>,
}

/// An installed file, folder or link as it was when the updater asked for the
/// version. A part that the updater replaces has another number.
#[derive(Debug, Deserialize, PartialEq, Serialize)]
struct Old {
    path: PathBuf,
    /// The volume, the number, and of a file its length and its last change.
    is: (u64, u64, u64, i64, i64),
}

/// Runs before the other threads of this program. `true`: it was the entry of a
/// sign-in or the keeper, and its work is done.
pub fn run_if_asked() -> Result<bool> {
    let words: Vec<_> = std::env::args_os().skip(1).collect();
    let first = words.first().cloned().unwrap_or_default();
    if first == COMMAND || first == KEEP {
        let paths = words.get(1).zip(words.get(2));
        if let Some((data, binary)) = paths.map(|(one, two)| (Path::new(one), Path::new(two))) {
            let done = Entry::of_this_account().and_then(|entry| match &words[3..] {
                words if first == KEEP => {
                    let updater = Updater::in_words(words)?;
                    let mut old = Vec::new();
                    std::io::stdin().read_to_end(&mut old)?;
                    let goes_on = seldom(|| updater.goes_on(data));
                    // Without its word nobody waits longer than for one that is gone.
                    make_ready(&entry, data, binary, &old, &updater.name, &goes_on)?;
                    keep(&entry, data, binary, &updater)
                }
                _ => put_right(&entry, data, binary),
            });
            if let Err(error) = done {
                eprintln!(
                    say!("cli.elastos_could_not_finish_an_interrupted"),
                    error = format!("{error:#}")
                );
            }
        }
        return Ok(true);
    }
    if first == "--version" && words.len() == 1 {
        before_the_first_change()
            .context(say!("cli.home_could_not_prepare_recovery_the_update"))?;
        return Ok(false);
    }
    // The programs that Home starts by itself have nothing to do with it.
    let of_a_person = !first.to_string_lossy().starts_with("__");
    if of_a_person && !crate::update_controller::opened_this_home() {
        let program = std::env::current_exe().and_then(fs::canonicalize);
        if let Some(folder) = program.ok().as_deref().and_then(Path::parent) {
            if folder.join(PROGRAM).symlink_metadata().is_ok() {
                let data = crate::sources::default_data_dir();
                let _ = Entry::of_this_account()
                    .and_then(|entry| after_the_first_update(&data, folder, &entry));
            }
        }
    }
    Ok(false)
}

/// The updater of before has said that it is done, and the person starts Home or
/// types another command. The keeper holds the lock of the installation at this
/// moment, for as long as it removes the saved copy, and whoever needs that lock
/// would be refused. So this waits, and does what the keeper has not done yet.
fn after_the_first_update(data: &Path, folder: &Path, entry: &Entry) -> Result<()> {
    let data = fs::canonicalize(data)?;
    let sources = crate::sources::load_trusted_sources(&data)?;
    let source = sources.default_source().context("no installed release")?;
    let binary = installed_place(&source.install_path)?;
    anyhow::ensure!(binary.parent() == Some(folder), "another installation");
    // The start of Home makes a cut update good, and says what it did.
    if InstallTransaction::has_pending_recovery(&binary) {
        return Ok(());
    }
    drop(InstallationGuard::acquire_within(folder, TIDY_WITHIN)?);
    put_right(entry, &data, &binary)
}

/// The old updater runs the candidate by its temporary name. From 3.0 on
/// the updater runs a held descriptor or a private copy and owns recovery.
fn candidate_program(
    called: &Path,
    current_exe: impl FnOnce() -> std::io::Result<PathBuf>,
) -> Result<Option<PathBuf>> {
    let name = called.file_name();
    if !name
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(crate::update::CANDIDATE_CHECK))
    {
        return Ok(None);
    }
    let program = current_exe()?;
    anyhow::ensure!(program.file_name() == name, "the update candidate changed");
    Ok(Some(program))
}

// Only publish the cleanup paths after prepare has verified the installation and lock.
type Prepared = std::sync::OnceLock<(PathBuf, Entry, PathBuf)>;

fn before_the_first_change() -> Result<()> {
    let called = std::env::args_os().next().context("no program name")?;
    let Some(program) = candidate_program(Path::new(&called), std::env::current_exe)? else {
        return Ok(());
    };
    let updater = Updater::that_started_this().context("no updater")?;
    let (done, wait) = std::sync::mpsc::channel();
    let pending = std::sync::Arc::new(Prepared::new());
    let worker = pending.clone();
    let deadline = Instant::now() + PREPARE_WITHIN;
    std::thread::spawn(move || {
        let prepared = Entry::of_this_account().and_then(|entry| {
            let data = crate::sources::default_data_dir();
            prepare_and_start(&data, &program, &entry, &updater, deadline, &worker)
        });
        let _ = done.send(prepared);
    });
    recovery_ready(wait, PREPARE_WITHIN, &pending)
}

fn recovery_ready(
    wait: std::sync::mpsc::Receiver<Result<()>>,
    within: Duration,
    pending: &Prepared,
) -> Result<()> {
    let answer = wait.recv_timeout(within);
    if matches!(answer, Err(std::sync::mpsc::RecvTimeoutError::Timeout)) {
        // Give the worker time to undo its files before main exits. A late answer
        // still fails the version check, within the old updater's five seconds.
        let late = wait.recv_timeout(Duration::from_millis(500));
        // A blocked filesystem call can outlast the worker. The version
        // process still owns cleanup until it has answered successfully.
        if !matches!(late, Ok(Err(_))) {
            if let Some((data, entry, kept)) = pending.get() {
                undo_preparation(data, entry, kept);
            }
        }
    }
    answer.context("recovery did not answer")?
}

fn prepare_and_start(
    data: &Path,
    program: &Path,
    entry: &Entry,
    updater: &Updater,
    deadline: Instant,
    pending: &Prepared,
) -> Result<()> {
    let (kept, data, binary) = prepare(data, program, entry, updater, pending)?;
    let started = (|| {
        anyhow::ensure!(Instant::now() < deadline, "recovery did not answer");
        let updater = updater.asked(&data);
        let old = parts_to_copy(&data, &updater)?;
        let keeper = start_keeper(&kept, &data, &binary, &updater, &old)?;
        wait_for_keeper(&data, keeper, &updater.name, deadline - ANSWER_WITHIN)
    })();
    started.inspect_err(|_| undo_preparation(&data, entry, &kept))
}

/// The word of the keeper. It says no when there can be no way back. A disk that is
/// only slow stops nobody's update: the keeper goes on with its work. `who`: this
/// update; the word of an earlier one's keeper is about another copy.
fn wait_for_keeper(
    data: &Path,
    mut keeper: std::process::Child,
    who: &str,
    deadline: Instant,
) -> Result<()> {
    loop {
        // First whether it is gone: its last word is written by then.
        let gone = keeper.try_wait()?.is_some();
        match read_note(data).filter(|note| note.updater == who) {
            Some(Note { ready: true, .. }) => return Ok(()),
            Some(Note {
                cannot: Some(why), ..
            }) => anyhow::bail!(why),
            _ => anyhow::ensure!(!gone, "the keeper ended"),
        }
        if Instant::now() >= deadline {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

// The updater still holds the installation lock. Keep the sign-in entry until
// the note is gone so a cut during cleanup can be repaired at sign-in.
fn undo_preparation(data: &Path, entry: &Entry, kept: &Path) {
    let _ = fs::remove_file(data.join(NOTE));
    // A blocked link must not prevent removal of the unit we just wrote.
    let _ = entry.remove_with(|path| {
        let _ = fs::remove_file(path);
        Ok(())
    });
    let _ = fs::remove_file(kept);
    // Removing a large tree may take the rest of the cleanup interval.
    let _ = remove(&data.join(PARTS));
}

/// The kept program, and the two folders as every later look names them. Nothing here
/// may wait for the disk: that is for the keeper ([`flush_way_back`]).
fn prepare(
    data: &Path,
    program: &Path,
    entry: &Entry,
    updater: &Updater,
    pending: &Prepared,
) -> Result<(PathBuf, PathBuf, PathBuf)> {
    let data = fs::canonicalize(data)?;
    let folder = fs::canonicalize(program.parent().context("no folder")?)?;
    let sources = crate::sources::load_trusted_sources(&data)?;
    let source = sources.default_source().context("no installed release")?;
    let binary = installed_place(&source.install_path)?;
    anyhow::ensure!(binary.parent() == Some(&folder), "another installation");
    // From 3.0 on the updater and the start of Home do this by themselves.
    let before = crate::update::installed_release_version(&source.installed_version)?;
    anyhow::ensure!(before.is_some_and(|it| it.major < 3), "a newer updater");
    // An updater at work holds this lock. Anybody else only looks at the version.
    anyhow::ensure!(installation_is_held(&binary)?, "no update runs");
    let kept = folder.join(PROGRAM);
    remove(&kept)?;
    fs::hard_link(program, &kept)?;
    let _ = pending.set((data.clone(), entry.clone(), kept.clone()));
    (|| {
        // A copy that is left belongs to an earlier update. The keeper takes it away: the
        // one of that update can still be at work with it, and it can be large.
        write_first_note(&data, &Note::of(&binary, &updater.name))?;
        entry.write(&kept, &data, &binary)
    })()
    .inspect_err(|_| undo_preparation(&data, entry, &kept))?;
    Ok((kept, data, binary))
}

impl Note {
    fn of(binary: &Path, updater: &str) -> Self {
        Self {
            schema: "elastos.first-update/v1".into(),
            binary: binary.into(),
            boot: elastos_common::process_identity::boot_identity(),
            parts: false,
            updater: updater.into(),
            ready: false,
            cannot: None,
        }
    }
}

/// Half a note, after a power cut, counts as none.
fn write_first_note(data: &Path, note: &Note) -> Result<()> {
    let path = data.join(NOTE);
    remove(&path)?;
    let mut new = fs::OpenOptions::new();
    let mut file = new.write(true).create_new(true).mode(0o600).open(path)?;
    Ok(file.write_all(&serde_json::to_vec(note)?)?)
}

/// It is on the disk when this returns.
fn write_note(data: &Path, note: &Note) -> Result<()> {
    #[cfg(test)]
    tests::disk_works();
    let bytes = serde_json::to_vec(note)?;
    let path = data.join(NOTE);
    Ok(elastos_common::durable_file::replace(
        &path,
        &bytes,
        Some(0o600),
    )?)
}

/// The keeper outlives this look at the version, and the terminal of the updater.
/// It has nothing open that the updater waits for. `old`: the parts to copy.
fn start_keeper(
    kept: &Path,
    data: &Path,
    binary: &Path,
    updater: &Updater,
    old: &[u8],
) -> Result<std::process::Child> {
    let mut keeper = std::process::Command::new(kept);
    keeper.arg(KEEP).arg(data).arg(binary);
    keeper.args(updater.words());
    keeper.stdin(Stdio::piped());
    keeper.stdout(Stdio::null()).stderr(Stdio::null());
    // SAFETY: setsid only makes this new process the first of a session of its own.
    unsafe {
        keeper.pre_exec(|| match libc::setsid() {
            -1 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
    let mut keeper = keeper.spawn()?;
    // It reads all of it before it does anything else. One that is gone says so itself.
    let _ = keeper.stdin.take().context("no word")?.write_all(old);
    Ok(keeper)
}

/// The program that runs the update. The keeper watches it by its number, because
/// even a short look at the lock could stop the updater from taking it.
#[derive(Clone, Debug, PartialEq)]
struct Updater {
    pid: u32,
    birth: String,
    /// Of this one update. System tries again without a new start, so its number and
    /// birth name no update. Each one looks at the version with a process of its own.
    name: String,
    /// What System was asked for. None: somebody typed the command in a terminal.
    request: Option<String>,
}

impl Updater {
    fn that_started_this() -> Option<Self> {
        let birth = |pid| elastos_common::process_identity::process_identity(pid).ok()?;
        let (pid, look) = (std::os::unix::process::parent_id(), std::process::id());
        Some(Self {
            pid,
            birth: birth(pid)?,
            name: format!("{look} {}", birth(look)?),
            request: None,
        })
    }

    /// How the version check tells the keeper about it, and [`Self::in_words`] how the
    /// keeper reads that. The request is there only when System was asked.
    fn words(&self) -> Vec<OsString> {
        let mut words = vec![self.pid.to_string(), self.birth.clone(), self.name.clone()];
        words.extend(self.request.clone());
        words.into_iter().map(OsString::from).collect()
    }

    fn in_words(words: &[OsString]) -> Result<Self> {
        let words: Option<Vec<_>> = words.iter().map(|word| word.to_str()).collect();
        let words = words.context("no updater")?;
        let (pid, birth, name, request) = match words[..] {
            [pid, birth, name] => (pid, birth, name, None),
            [pid, birth, name, request] => (pid, birth, name, Some(request.into())),
            _ => anyhow::bail!("no updater"),
        };
        Ok(Self {
            pid: pid.parse()?,
            birth: birth.into(),
            name: name.into(),
            request,
        })
    }

    /// The same with what System was asked for, as it stands now.
    fn asked(&self, data: &Path) -> Self {
        let request = crate::update_controller::active_request(data);
        Self {
            request,
            ..self.clone()
        }
    }

    /// Whether this very update is still under way. System goes on after one that failed,
    /// and somebody can begin the next one there or in a terminal.
    fn goes_on(&self, data: &Path) -> bool {
        let now = || crate::update_controller::active_request(data);
        self.runs() && (self.request.is_none() || self.request == now())
    }

    fn runs(&self) -> bool {
        // When that cannot be told, the locks still say whether somebody is at work.
        let gone = elastos_common::process_identity::generation_gone(self.pid, &self.birth);
        !gone.unwrap_or(true)
    }
}

/// Asks again only after a while. Until then the last answer counts.
fn seldom(look: impl Fn() -> bool) -> impl Fn() -> bool {
    let last = std::cell::Cell::new(None::<(Instant, bool)>);
    move || match last.get() {
        Some((at, answer)) if at.elapsed() < LOOK_AGAIN => answer,
        _ => {
            let answer = look();
            last.set(Some((Instant::now(), answer)));
            answer
        }
    }
}

/// One at a time is at work with the copy and the note. A keeper whose updater is gone
/// ends soon; one that a disk holds up longer than `within` finds its files gone. Not
/// every volume can lock a folder, and there it is the same.
fn alone(data: &Path, within: Duration) -> Option<FileLock> {
    let folder = fs::File::open(data).ok()?;
    FileLock::exclusive_within(folder, within).ok()
}

/// Stays while the updater works, and then does what the entry would do. The one of
/// System goes on with Home when this update is over.
fn keep(entry: &Entry, data: &Path, binary: &Path, updater: &Updater) -> Result<()> {
    let pending = || InstallTransaction::has_pending_recovery(binary);
    let works = || updater.goes_on(data) || updater.runs() && pending();
    while works() {
        std::thread::sleep(LOOK_AGAIN);
    }
    let looks = |time: Duration| time.as_millis() / LOOK_AGAIN.as_millis();
    // When somebody ended the updater, Home ends a moment later.
    let put_right = || {
        let mut done = put_right(entry, data, binary);
        for _ in 0..looks(ENDS_WITHIN) {
            if done.is_ok() {
                break;
            }
            std::thread::sleep(LOOK_AGAIN);
            done = self::put_right(entry, data, binary);
        }
        done
    };
    put_right()?;
    // The rest is for the start of Home. The entry stays for a cut in that, and goes
    // when it is done.
    for _ in 0..looks(STARTS_WITHIN) {
        if !pending() {
            return put_right();
        }
        std::thread::sleep(LOOK_AGAIN);
    }
    Ok(())
}

fn installation_is_held(binary: &Path) -> Result<bool> {
    match InstallationGuard::acquire(binary.parent().context("no folder")?) {
        Ok(_) => Ok(false),
        Err(error) if error.is::<InstallationLockBusy>() => Ok(true),
        Err(error) => Err(error),
    }
}

/// The installed program, by the one name that every updater uses for it.
fn installed_place(install_path: &str) -> Result<PathBuf> {
    let path = match install_path {
        "" => crate::sources::default_install_path(),
        path => PathBuf::from(path),
    };
    let folder = fs::canonicalize(path.parent().context("no folder")?)?;
    Ok(folder.join(path.file_name().context("no name")?))
}

/// The word for the keeper. Empty: System updates, and saves its own copies.
fn parts_to_copy(data: &Path, updater: &Updater) -> Result<Vec<u8>> {
    match updater.request {
        Some(_) => Ok(Vec::new()),
        None => Ok(serde_json::to_vec(&old_parts(data)?)?),
    }
}

/// Each installed part of before. The updater has changed none of them yet.
fn old_parts(data: &Path) -> Result<Vec<Old>> {
    let mut all = Vec::new();
    for name in PART_FOLDERS {
        match fs::symlink_metadata(data.join(name)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            result => anyhow::ensure!(result?.is_dir(), "invalid support folder"),
        }
        for child in fs::read_dir(data.join(name))? {
            as_it_is(data, &Path::new(name).join(child?.file_name()), &mut all)?;
        }
    }
    Ok(all)
}

/// This part, and all that is in it.
fn as_it_is(data: &Path, path: &Path, all: &mut Vec<Old>) -> Result<()> {
    let meta = fs::symlink_metadata(data.join(path))?;
    let is = match meta.is_dir() {
        // What comes and goes in a folder changes its time.
        true => (meta.dev(), meta.ino(), 0, 0, 0),
        false => (
            meta.dev(),
            meta.ino(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec(),
        ),
    };
    let path = path.to_path_buf();
    all.push(Old { path, is });
    if meta.is_dir() {
        let path = all.last().context("the folder")?.path.clone();
        let mut names = fs::read_dir(data.join(&path))?
            .map(|child| Ok(child?.file_name()))
            .collect::<Result<Vec<_>>>()?;
        names.sort();
        for name in names {
            as_it_is(data, &path.join(name), all)?;
        }
    }
    Ok(())
}

/// The keeper brings the way back to the disk and makes the copy, and says in the note
/// what came of it. `goes_on`: the update `who` still wants it. An error: it could not
/// say its word.
fn make_ready(
    entry: &Entry,
    data: &Path,
    binary: &Path,
    old: &[u8],
    who: &str,
    goes_on: &dyn Fn() -> bool,
) -> Result<()> {
    // Only one updater works at a time. So whoever comes after another one waits until
    // that one's keeper has seen its end, and then the note is about this update.
    let _alone = alone(data, STARTS_WITHIN);
    if !goes_on() || read_note(data).is_none_or(|note| note.binary != binary) {
        return Ok(());
    }
    let made = flush_way_back(entry, data, binary, who).and_then(|()| match old.is_empty() {
        true => remove(&data.join(PARTS)),
        false => copy_parts(data, &serde_json::from_slice::<Vec<Old>>(old)?, goes_on),
    });
    // The version check can have taken all of it away, or the next update has begun.
    if read_note(data).is_none_or(|note| note.binary != binary || note.updater != who) {
        return Ok(());
    }
    let mut note = Note::of(binary, who);
    match made {
        Ok(()) => (note.ready, note.parts) = (true, !old.is_empty()),
        Err(error) => {
            note.cannot = Some(format!("{error:#}"));
            let _ = remove(&data.join(PARTS));
        }
    }
    write_note(data, &note)
}

/// What [`prepare`] made, before the copy: a power cut during that finds the way back.
/// The updater has flushed the new program itself.
fn flush_way_back(entry: &Entry, data: &Path, binary: &Path, who: &str) -> Result<()> {
    write_note(data, &Note::of(binary, who))?;
    flush(binary.parent().context("no folder")?)?;
    entry.flush()
}

/// Only a complete, durable copy of the old parts is usable.
fn copy_parts(data: &Path, old: &[Old], goes_on: &dyn Fn() -> bool) -> Result<()> {
    let parts = data.join(PARTS);
    remove(&parts)?;
    fs::DirBuilder::new().mode(0o700).create(&parts)?;
    #[cfg(target_os = "linux")]
    let volume = fs::File::open(&parts)?;
    let mut rest = old;
    while let Some(first) = rest.first() {
        // A part is a file or a folder with all that is in it.
        let many = rest
            .iter()
            .take_while(|it| it.path.starts_with(&first.path));
        let (part, after) = rest.split_at(many.count());
        rest = after;
        let to = parts.join(&first.path);
        let folder = to.parent().context("no folder")?;
        if !folder.is_dir() {
            fs::DirBuilder::new().mode(0o700).create(folder)?;
        }
        let from = data.join(&first.path);
        crate::install_transaction::copy_support_tree(&from, &to, goes_on)?;
        // Was it still the old one? What the updater does with it later is no matter.
        let mut now = Vec::new();
        as_it_is(data, &first.path, &mut now)?;
        anyhow::ensure!(now == part, "a part changed while it was copied");
    }
    // Flush the entire copy before publishing the complete note. Open the
    // volume before the first write so syncfs reports writeback failures.
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd as _;
        // SAFETY: volume is an open directory on the destination filesystem.
        if unsafe { libc::syncfs(volume.as_raw_fd()) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    flush(&parts)?;
    flush(data)
}

/// Puts right what is left of a cut update, and then removes what this file made.
/// An error leaves everything for the next time.
fn put_right(entry: &Entry, data: &Path, binary: &Path) -> Result<()> {
    let (Ok(data), true) = (fs::canonicalize(data), binary.is_file()) else {
        // Home was removed meanwhile.
        put_away_program(binary);
        return entry.remove();
    };
    // The start of Home was faster. It needs the lock now, and nobody else does.
    if !InstallTransaction::has_pending_recovery(binary) && !is_there(&data, binary, entry)? {
        return Ok(());
    }
    #[cfg(test)]
    tests::cut_before_lock(binary);
    let writer = match InstallationGuard::acquire(binary.parent().context("no folder")?) {
        Ok(writer) => writer,
        Err(error) if error.is::<InstallationLockBusy>() => {
            anyhow::bail!("an updater or a Home is at work")
        }
        Err(error) => return Err(error),
    };
    if crate::update_controller::updater_runs(&data) {
        anyhow::bail!("an updater or a Home is at work");
    }
    // A writer can leave a new journal right up to the moment we take the lock.
    if InstallTransaction::has_pending_recovery(binary) {
        drop(writer);
        match finish_cut_update(&data, binary)? {
            Finish::Busy => anyhow::bail!("an updater or a Home is at work"),
            // The start of Home does the rest. The entry stays for a cut in that.
            Finish::Home => return Ok(()),
            Finish::Nothing | Finish::Done { .. } => {}
        }
        return put_away(&data, binary, entry);
    }
    remove_downloads(&data, binary)?;
    // A cut came after the record of the update was gone.
    put_parts_back(&data, binary, None)?;
    put_away_held(&data, binary, entry)?;
    drop(writer);
    Ok(())
}

/// What came of [`finish_cut_update`].
#[derive(Debug, PartialEq)]
pub(crate) enum Finish {
    /// No update is pending.
    Nothing,
    /// An updater or a Home is at work.
    Busy,
    /// Nothing is pending any more. `other_program`: another program is installed now.
    Done { other_program: bool },
    /// The start of Home does the rest.
    Home,
}

/// Puts right what a cut left of an update. An updater holds the lock of the
/// installation as long as it works, and System's one its lease as long as it runs.
pub(crate) fn finish_cut_update(data: &Path, binary: &Path) -> Result<Finish> {
    let note = read_note(data).filter(|note| note.binary == binary);
    let writer = match InstallationGuard::acquire(binary.parent().context("no folder")?) {
        Ok(writer) => writer,
        Err(error) if error.is::<InstallationLockBusy>() => return Ok(Finish::Busy),
        Err(error) => return Err(error),
    };
    if crate::update_controller::updater_runs(data) {
        return Ok(Finish::Busy);
    }
    if note.is_some() {
        remove_downloads(data, binary)?;
    }
    if !InstallTransaction::has_pending_recovery(binary) {
        put_parts_back(data, binary, None)?;
        return Ok(Finish::Nothing);
    }
    // The record of the update takes this same lock.
    drop(writer);
    let before = InstallTransaction::installed_program_state(binary)?;
    let transaction = InstallTransaction::acquire(data, binary)?;
    let offline = transaction.recovery_lock()?;
    let now = elastos_common::process_identity::boot_identity();
    let restarted = note
        .as_ref()
        .is_some_and(|note| note.boot.is_some() && now.is_some() && note.boot != now);
    let settled = transaction.settle_after_power_cut(restarted)?;
    if settled == Settled::Finished {
        put_parts_back(data, binary, Some(offline))?;
    } else {
        drop(offline);
    }
    drop(transaction);
    Ok(match settled {
        Settled::HomeFinishes => Finish::Home,
        Settled::Finished => Finish::Done {
            other_program: InstallTransaction::installed_program_state(binary)? != before,
        },
    })
}

/// What the updater had loaded, and its copies of the new program. They have names
/// of their own, and nobody uses them any more.
fn remove_downloads(data: &Path, binary: &Path) -> Result<()> {
    #[cfg(test)]
    tests::pause_cleanup(data);
    crate::setup::remove_cut_update(data, binary);
    for child in fs::read_dir(data)? {
        let child = child?;
        let name = child.file_name().to_string_lossy().into_owned();
        let random = name.strip_prefix(".tmp").unwrap_or_default();
        let ours = random.len() == 6 && random.bytes().all(|it| it.is_ascii_alphanumeric());
        if ours && child.file_type()?.is_dir() {
            remove(&child.path())?;
        }
    }
    Ok(())
}

/// The updater of a terminal went from part to part. When the version before is
/// installed again, its own parts belong beside it. No Home runs while they change:
/// `offline` keeps it away, and without it this takes that lock before the first change.
fn put_parts_back(data: &Path, binary: &Path, mut offline: Option<FileLock>) -> Result<()> {
    let mut keep_home_away = || {
        if offline.is_none() {
            let lock = crate::host_lock::acquire_host_process_lock;
            offline = Some(lock(data, "update-recovery", "offline")?);
        }
        anyhow::Ok(())
    };
    let parts = data.join(PARTS);
    let _alone = alone(data, TIDY_WITHIN);
    if !read_note(data).is_some_and(|note| note.parts && note.binary == binary) {
        return drop_parts(data);
    }
    let installed = crate::sources::load_trusted_sources(data)?;
    let source = installed.default_source().context("no installed release")?;
    let before = crate::update::installed_release_version(&source.installed_version)?;
    if before.is_none_or(|it| it.major >= 3) || installed_place(&source.install_path)? != binary {
        return Ok(());
    }
    for name in PART_FOLDERS {
        let (saved, live) = (parts.join(name), data.join(name));
        let Ok(children) = fs::read_dir(&saved) else {
            continue;
        };
        for child in children {
            let child = child?;
            let there = live.join(child.file_name());
            if is_same(&child.path(), &there)? {
                continue;
            }
            keep_home_away()?;
            // A stop between these two finds the saved one again.
            remove(&there)?;
            move_folder(&child.path(), &there)?;
            flush(&live)?;
        }
        // What the updater was just writing.
        for child in fs::read_dir(&live)? {
            let child = child?;
            let name = child.file_name().to_string_lossy().into_owned();
            let half = name.ends_with(".elastos-replace") || name.contains(".tmp-");
            if name.starts_with('.') && half {
                keep_home_away()?;
                remove(&child.path())?;
            }
        }
    }
    drop_parts(data)
}

/// Clear the note before removing the saved parts so a cut cannot expose a partial copy.
fn drop_parts(data: &Path) -> Result<()> {
    if let Some(note) = read_note(data).filter(|note| note.parts) {
        let parts = false;
        write_note(data, &Note { parts, ..note })?;
    }
    remove(&data.join(PARTS))?;
    flush(data)
}

/// A sealed folder can go to another folder only while it is open.
fn move_folder(from: &Path, to: &Path) -> Result<()> {
    let rights = fs::symlink_metadata(from)?.permissions();
    let sealed = from.is_dir() && rights.mode() & 0o200 == 0;
    if sealed {
        fs::set_permissions(from, fs::Permissions::from_mode(rights.mode() | 0o200))?;
    }
    fs::rename(from, to)?;
    if sealed {
        fs::set_permissions(to, rights)?;
    }
    Ok(())
}

fn is_same(saved: &Path, live: &Path) -> Result<bool> {
    let (one, Ok(other)) = (fs::symlink_metadata(saved)?, fs::symlink_metadata(live)) else {
        return Ok(false);
    };
    if one.dev() == other.dev() && one.ino() == other.ino() {
        return Ok(true);
    }
    if one.mode() != other.mode() {
        return Ok(false);
    }
    if one.is_symlink() {
        return Ok(fs::read_link(saved)? == fs::read_link(live)?);
    }
    if one.is_dir() {
        let names = |folder: &Path| -> Result<std::collections::BTreeSet<OsString>> {
            fs::read_dir(folder)?
                .map(|child| Ok(child?.file_name()))
                .collect()
        };
        let all = names(saved)?;
        if all != names(live)? {
            return Ok(false);
        }
        for name in all {
            if !is_same(&saved.join(&name), &live.join(&name))? {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    if one.len() != other.len() {
        return Ok(false);
    }
    // Independent copies can include an entire engine. Compare one block at a time.
    let (mut saved, mut live) = (fs::File::open(saved)?, fs::File::open(live)?);
    let (mut a, mut b) = ([0; 32 * 1024], [0; 32 * 1024]);
    let mut left = one.len();
    while left > 0 {
        let count = left.min(a.len() as u64) as usize;
        saved.read_exact(&mut a[..count])?;
        live.read_exact(&mut b[..count])?;
        if a[..count] != b[..count] {
            return Ok(false);
        }
        left -= count as u64;
    }
    Ok(true)
}

/// The new version runs. Once no update is pending, nothing here is needed.
pub(crate) fn put_away_if_over(data: &Path, binary: &Path) {
    if InstallTransaction::has_pending_recovery(binary) {
        return;
    }
    let away = Entry::of_this_account().and_then(|entry| put_away(data, binary, &entry));
    if let Err(error) = away {
        tracing::warn!("Files of the first update stay until the next start: {error:#}");
    }
}

/// Whether anything is left that this file made.
fn is_there(data: &Path, binary: &Path, entry: &Entry) -> Result<bool> {
    let folder = binary.parent().context("no folder")?;
    let there = |path: PathBuf| path.symlink_metadata().is_ok();
    let ours = [data.join(NOTE), data.join(PARTS), folder.join(PROGRAM)];
    Ok(ours.into_iter().any(there) || entry.is_there())
}

fn put_away(data: &Path, binary: &Path, entry: &Entry) -> Result<()> {
    let folder = binary.parent().context("no folder")?;
    if !is_there(data, binary, entry)? {
        return Ok(());
    }
    let _writer = InstallationGuard::acquire(folder)?;
    // Recovery released the lock. A later update may now own these files.
    if InstallTransaction::has_pending_recovery(binary) {
        return Ok(());
    }
    put_away_held(data, binary, entry)
}

/// The caller holds the lock of the installation.
fn put_away_held(data: &Path, binary: &Path, entry: &Entry) -> Result<()> {
    let _alone = alone(data, TIDY_WITHIN);
    // The entry goes after them: until then a cut here is made good at a sign-in.
    drop_parts(data)?;
    remove(&data.join(NOTE))?;
    elastos_common::durable_file::remove_leftovers_of(data, |name| name == NOTE)?;
    entry.remove()?;
    put_away_program(binary);
    flush(data)
}

fn put_away_program(binary: &Path) {
    if let Some(folder) = binary.parent() {
        let _ = fs::remove_file(folder.join(PROGRAM));
    }
}

fn read_note(data: &Path) -> Option<Note> {
    let note: Note = serde_json::from_slice(&fs::read(data.join(NOTE)).ok()?).ok()?;
    (note.schema == "elastos.first-update/v1").then_some(note)
}

/// Also a sealed folder, such as the local AI engine. A cut in it leaves the rest under
/// a name that the next try removes first.
fn remove(path: &Path) -> Result<()> {
    crate::setup::local_model_engine_receipt::remove_protected_tree(path)
}

/// A file or a folder. On a slow or busy disk this takes seconds.
fn flush(path: &Path) -> Result<()> {
    #[cfg(test)]
    tests::disk_works();
    fs::File::open(path)?.sync_all()?;
    Ok(())
}

/// The entry that the system runs at the next sign-in of this account.
#[derive(Clone)]
struct Entry {
    files: Vec<PathBuf>,
    /// Linux: `systemd` runs a unit at a sign-in when a link in this folder beside
    /// it names it.
    links: Option<&'static str>,
}

impl Entry {
    #[cfg(target_os = "macos")]
    fn of_this_account() -> Result<Self> {
        let home = std::env::var_os("HOME").context("no home folder")?;
        let agents = PathBuf::from(home).join("Library/LaunchAgents");
        Ok(Self {
            files: vec![agents.join("org.elastos.first-update.plist")],
            links: None,
        })
    }

    #[cfg(not(target_os = "macos"))]
    fn of_this_account() -> Result<Self> {
        let home = std::env::var_os("HOME").context("no home folder")?;
        let usual = PathBuf::from(home).join(".config");
        // A terminal can name another folder. The sign-in may not know of that.
        let other = other_settings().filter(|other| *other != usual);
        let settings: Vec<_> = other.chain([usual.clone()]).collect();
        let unit = |settings: PathBuf| settings.join("systemd/user/elastos-first-update.service");
        Ok(Self {
            files: settings.into_iter().map(unit).collect(),
            links: Some("basic.target.wants"),
        })
    }

    fn is_there(&self) -> bool {
        let there = |file: &PathBuf| file.symlink_metadata().is_ok();
        self.files.iter().any(there)
    }

    /// The link that starts the unit at a sign-in.
    fn link(&self, file: &Path) -> Option<PathBuf> {
        let folder = file.parent()?.join(self.links?);
        Some(folder.join(file.file_name()?))
    }

    fn write(&self, program: &Path, data: &Path, binary: &Path) -> Result<()> {
        let words = [
            program.as_os_str(),
            COMMAND.as_ref(),
            data.as_os_str(),
            binary.as_os_str(),
        ];
        let words = words
            .iter()
            .map(|word| {
                word.to_str()
                    .filter(|word| !word.contains(char::is_control))
            })
            .collect::<Option<Vec<_>>>()
            .context("a folder has a name that cannot stand in an entry")?;
        let text = entry_text(&words);
        for file in &self.files {
            let folder = file.parent().context("no folder")?;
            fs::create_dir_all(folder)?;
            // No second file beside it: a cut would leave that one for good. The system
            // does not run half an entry, and the next update writes it again.
            fs::write(file, &text)?;
            if let Some(link) = self.link(file) {
                let wants = link.parent().context("no folder")?;
                fs::create_dir_all(wants)?;
                remove(&link)?;
                std::os::unix::fs::symlink(file, &link)?;
            }
        }
        Ok(())
    }

    /// Brings to the disk what [`Entry::write`] made.
    fn flush(&self) -> Result<()> {
        for file in &self.files {
            flush(file)?;
            let link = self.link(file);
            for path in link.iter().chain([file]) {
                flush(path.parent().context("no folder")?)?;
            }
        }
        Ok(())
    }

    fn remove(&self) -> Result<()> {
        self.remove_with(remove)
    }

    fn remove_with(&self, remove: impl Fn(&Path) -> Result<()>) -> Result<()> {
        for file in &self.files {
            let link = self.link(file);
            // The link first: a unit without one is never started.
            if let Some(link) = &link {
                remove(link)?;
            }
            remove(file)?;
            // Folders that only this entry was in. One with something else stays.
            if let Some(wants) = link.as_ref().and_then(|link| link.parent()) {
                for folder in [Some(wants), wants.parent()].into_iter().flatten() {
                    let _ = fs::remove_dir(folder);
                }
            }
        }
        Ok(())
    }
}

/// Where this account's programs keep their settings, when it is not `~/.config`.
#[cfg(not(target_os = "macos"))]
fn other_settings() -> impl Iterator<Item = PathBuf> {
    let named = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    named.filter(|path| path.is_absolute()).into_iter()
}

/// Home's folders can hold any letter, so each word is written so that `launchd`
/// takes it as it is.
#[cfg(target_os = "macos")]
fn entry_text(words: &[&str]) -> String {
    let words: String = words
        .iter()
        .map(|word| {
            let word = word.replace('&', "&amp;").replace('<', "&lt;");
            format!("<string>{word}</string>")
        })
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
         <key>Label</key><string>org.elastos.first-update</string>\
         <key>ProgramArguments</key><array>{words}</array>\
         <key>RunAtLoad</key><true/>\
         <key>LimitLoadToSessionType</key><array><string>Aqua</string><string>Background</string></array>\
         </dict></plist>\n"
    )
}

/// `systemd` tells the sign-in that the account is ready once `basic.target` is
/// reached. So this has ended before the person can type a command. The colon keeps
/// a `$` in a folder's name as it is.
#[cfg(not(target_os = "macos"))]
fn entry_text(words: &[&str]) -> String {
    let quoted = |word: &str| {
        let word = word.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{}\"", word.replace('%', "%%"))
    };
    let words: Vec<_> = words.iter().map(|word| quoted(word)).collect();
    // It removes itself in both folders.
    let settings: String = other_settings()
        .filter_map(|path| path.to_str().map(|path| format!("XDG_CONFIG_HOME={path}")))
        .filter(|line| !line.contains(char::is_control))
        .map(|line| format!("Environment={}\n", quoted(&line)))
        .collect();
    format!(
        "[Unit]\nDescription=ElastOS finishes an interrupted update\nDefaultDependencies=no\n\
         Before=basic.target\n\n[Service]\nType=oneshot\n{settings}ExecStart=:{}\nTimeoutStartSec=80\n",
        words.join(" ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn updater() -> Updater {
        Updater {
            pid: std::process::id(),
            birth: String::new(),
            name: "this update".into(),
            request: None,
        }
    }

    /// System takes this request.
    fn asks_system(home: &Home, id: &str) -> PathBuf {
        let request = home.data.join("update-controller/active-request.json");
        fs::create_dir_all(request.parent().unwrap()).unwrap();
        fs::write(&request, serde_json::json!({ "id": id }).to_string()).unwrap();
        request
    }

    thread_local! {
        /// How long a flush takes on this thread, and how many there were.
        static DISK: std::cell::Cell<(Duration, usize)> =
            const { std::cell::Cell::new((Duration::ZERO, 0)) };
    }

    pub(super) fn disk_works() {
        let (takes, times) = DISK.get();
        DISK.set((takes, times + 1));
        std::thread::sleep(takes);
    }

    struct Home {
        _root: tempfile::TempDir,
        data: PathBuf,
        binary: PathBuf,
        candidate: PathBuf,
        entry: Entry,
    }

    impl Home {
        /// An installed Home, and the new program as an updater looks at it.
        fn of(version: &str) -> Self {
            let root = tempfile::tempdir().unwrap();
            let top = fs::canonicalize(root.path()).unwrap();
            let (data, bin) = (top.join("a % $data \"& <folder"), top.join("bin"));
            for folder in [
                &data,
                &bin,
                &data.join("capsules/library"),
                &data.join("bin"),
            ] {
                fs::create_dir_all(folder).unwrap();
            }
            let binary = bin.join("elastos");
            fs::write(&binary, "the program of 2.0.2").unwrap();
            let candidate = bin.join(".elastos.candidate-check-aB3xYz");
            fs::write(&candidate, "the program of 3.0").unwrap();
            fs::write(data.join("capsules/library/index.html"), "old page").unwrap();
            fs::write(data.join("bin/wallet"), "old wallet").unwrap();
            let sources = serde_json::json!({"schema": "elastos.trusted-sources/v1",
                "default_source": "default", "sources": [{"name": "default",
                "installed_version": version, "install_path": binary}]});
            fs::write(data.join("sources.json"), sources.to_string()).unwrap();
            let units = top.join("settings/units");
            let entry = Entry {
                files: ["one", "two"].map(|it| units.join(it).join("entry")).into(),
                links: Some("wants"),
            };
            Self {
                _root: root,
                data,
                binary,
                candidate,
                entry,
            }
        }

        fn prepare(&self) -> Result<()> {
            let new = Prepared::new();
            let kept = prepare(&self.data, &self.candidate, &self.entry, &updater(), &new)?;
            let folder = self.bin().join(PROGRAM);
            assert_eq!(kept, (folder, self.data.clone(), self.binary.clone()));
            Ok(())
        }

        /// What the keeper does, while the updater works.
        fn copy(&self) {
            self.copy_while(&old_parts(&self.data).unwrap(), &|| true);
            assert!(read_note(&self.data).unwrap().parts);
        }

        fn copy_while(&self, old: &[Old], goes_on: &dyn Fn() -> bool) {
            let old = serde_json::to_vec(old).unwrap();
            self.make_ready(&old, goes_on);
        }

        fn make_ready(&self, old: &[u8], goes_on: &dyn Fn() -> bool) {
            let who = updater().name;
            make_ready(&self.entry, &self.data, &self.binary, old, &who, goes_on).unwrap();
        }

        /// The version check with a keeper of these lines, and how long it took.
        fn checks_with(&self, keeper: &str) -> (Result<()>, Duration) {
            fs::write(&self.candidate, format!("#!/bin/sh\n{keeper}\n")).unwrap();
            fs::set_permissions(&self.candidate, fs::Permissions::from_mode(0o700)).unwrap();
            let began = Instant::now();
            let answer = prepare_and_start(
                &self.data,
                &self.candidate,
                &self.entry,
                &updater(),
                began + PREPARE_WITHIN,
                &Prepared::new(),
            );
            (answer, began.elapsed())
        }

        fn bin(&self) -> &Path {
            self.binary.parent().unwrap()
        }

        fn leftovers(&self) -> Vec<PathBuf> {
            let mut all = vec![
                self.bin().join(PROGRAM),
                self.data.join(NOTE),
                self.data.join(PARTS),
            ];
            all.extend(self.entry.files.clone());
            all.extend(self.entry.files.iter().filter_map(|it| self.entry.link(it)));
            all.retain(|path| path.symlink_metadata().is_ok());
            all
        }
    }

    #[test]
    fn an_updater_of_before_leaves_a_way_back_that_takes_no_room() {
        let home = Home::of("2.0.2");
        assert!(home.prepare().is_err(), "no updater holds the lock");
        assert_eq!(home.leftovers(), [""; 0].map(PathBuf::from));

        let updater = InstallationGuard::acquire(home.bin()).unwrap();
        home.prepare().unwrap();
        // The updater removes its copy after the look. The second name stays.
        let same =
            |a: &Path, b: &Path| fs::metadata(a).unwrap().ino() == fs::metadata(b).unwrap().ino();
        let kept = home.bin().join(PROGRAM);
        assert!(same(&home.candidate, &kept));
        let wallet = home.data.join("bin/wallet");
        // The updater refuses a part with two names in what it does next.
        assert_eq!(fs::metadata(&wallet).unwrap().nlink(), 1);
        let note = read_note(&home.data).unwrap();
        assert!(!note.parts && note.binary == home.binary && note.boot.is_some());
        for file in &home.entry.files {
            let entry = fs::read_to_string(home.entry.link(file).unwrap()).unwrap();
            assert!(entry.contains(COMMAND), "{entry}");
        }
        home.prepare()
            .expect("a second try finds the first one's files");

        // A cut in the note left half of it.
        let half = format!(".{NOTE}.0123456789abcdef.tmp");
        let half = home.data.join(half);
        fs::write(&half, "{").unwrap();
        // Nobody touches anything while the updater works.
        put_right(&home.entry, &home.data, &home.binary).unwrap_err();
        assert_eq!(home.leftovers().len(), 6);
        assert!(home.candidate.exists(), "the updater still looks at it");
        drop(updater);
        put_right(&home.entry, &home.data, &home.binary).unwrap();
        assert!(home.leftovers().is_empty(), "{:?}", home.leftovers());
        assert!(!home.candidate.exists(), "the copy that a cut left");
        assert!(!half.exists());
        // Each of them alone goes too, because the power can go between two.
        for left in [kept.clone(), home.data.join(NOTE), home.data.join(PARTS)] {
            fs::write(&left, "left").unwrap();
            put_away(&home.data, &home.binary, &home.entry).unwrap();
            assert!(home.leftovers().is_empty(), "{left:?}");
        }
        for file in &home.entry.files {
            assert!(!file.parent().unwrap().exists());
        }
        assert_eq!(fs::read(wallet).unwrap(), b"old wallet");
    }

    /// The updater said that it is done, and the person types the next command. The
    /// keeper is at work then: the command waits for it. When the command was
    /// faster, the keeper finds nothing to do and asks for no lock.
    #[test]
    fn the_next_command_waits_until_the_keeper_has_tidied() {
        let home = Home::of("2.0.2");
        let updater = InstallationGuard::acquire(home.bin()).unwrap();
        home.prepare().unwrap();
        let ends = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            drop(updater);
        });
        let began = Instant::now();
        after_the_first_update(&home.data, home.bin(), &home.entry).unwrap();
        assert!(began.elapsed() >= Duration::from_millis(400));
        ends.join().unwrap();
        assert!(home.leftovers().is_empty(), "{:?}", home.leftovers());

        let _home = InstallationGuard::acquire(home.bin()).expect("the lock is free");
        put_right(&home.entry, &home.data, &home.binary).expect("nothing is left to do");
    }

    #[test]
    fn only_a_matching_candidate_name_needs_first_update_recovery() {
        let program = Path::new("/bin/.elastos.candidate-check-one");
        let probe = |called: &str| candidate_program(Path::new(called), || Ok(program.to_owned()));
        assert_eq!(probe("/proc/self/fd/7").unwrap(), None);
        assert_eq!(probe("/private/copy/executable").unwrap(), None);
        assert_eq!(
            probe(".elastos.candidate-check-one").unwrap().as_deref(),
            Some(program)
        );
        assert_eq!(
            probe(".elastos.candidate-check-two")
                .unwrap_err()
                .to_string(),
            "the update candidate changed"
        );
    }

    #[test]
    fn a_keeper_that_cannot_start_leaves_no_recovery_files() {
        let home = Home::of("2.0.2");
        let _lock = InstallationGuard::acquire(home.bin()).unwrap();
        let updater = updater();
        // The fixture candidate is a plain, non-executable file.
        let attempt = |deadline| {
            prepare_and_start(
                &home.data,
                &home.candidate,
                &home.entry,
                &updater,
                deadline,
                &Prepared::new(),
            )
            .unwrap_err()
        };
        let error = attempt(Instant::now() + PREPARE_WITHIN);
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert!(home.leftovers().is_empty(), "{:?}", home.leftovers());
        assert!(home.candidate.is_file() && home.binary.is_file());
        let error = attempt(Instant::now());
        assert_eq!(error.to_string(), "recovery did not answer");
        assert!(home.leftovers().is_empty(), "{:?}", home.leftovers());
    }

    #[test]
    fn a_failed_second_sign_in_entry_undoes_the_first_and_the_kept_program() {
        let home = Home::of("2.1.0");
        let _lock = InstallationGuard::acquire(home.bin()).unwrap();
        let blocked = home.entry.files[1].parent().unwrap();
        fs::create_dir_all(blocked.parent().unwrap()).unwrap();
        fs::write(blocked, "occupied").unwrap();

        let error = home.prepare().unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert!(home.leftovers().is_empty(), "{:?}", home.leftovers());
        assert_eq!(fs::read(blocked).unwrap(), b"occupied");
        assert_eq!(fs::metadata(&home.candidate).unwrap().nlink(), 1);
    }

    #[test]
    fn a_blocked_sign_in_link_still_removes_its_unit() {
        let home = Home::of("2.1.0");
        let _lock = InstallationGuard::acquire(home.bin()).unwrap();
        let link = home.entry.link(&home.entry.files[0]).unwrap();
        let blocked = link.parent().unwrap();
        fs::create_dir_all(blocked.parent().unwrap()).unwrap();
        fs::write(blocked, "occupied").unwrap();

        home.prepare().unwrap_err();
        assert!(home.leftovers().is_empty(), "{:?}", home.leftovers());
        assert_eq!(fs::read(blocked).unwrap(), b"occupied");
    }

    #[test]
    fn the_version_waits_for_late_preparation_to_undo_its_files() {
        let home = Home::of("2.1.0");
        let _lock = InstallationGuard::acquire(home.bin()).unwrap();
        let updater = updater();
        let (done, wait) = std::sync::mpsc::channel();
        let deadline = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(20));
                let result = prepare_and_start(
                    &home.data,
                    &home.candidate,
                    &home.entry,
                    &updater,
                    deadline,
                    &Prepared::new(),
                );
                assert_eq!(
                    result.as_ref().unwrap_err().to_string(),
                    "recovery did not answer"
                );
                done.send(result)
                    .expect("the version exited before cleanup");
            });
            recovery_ready(wait, Duration::ZERO, &Prepared::new()).unwrap_err();
            assert!(home.leftovers().is_empty(), "{:?}", home.leftovers());
        });
    }

    #[test]
    fn a_stalled_copy_cannot_leave_a_sign_in_entry_or_partial_parts() {
        let home = Home::of("2.0.2");
        let _lock = InstallationGuard::acquire(home.bin()).unwrap();
        let pending = Prepared::new();
        prepare(
            &home.data,
            &home.candidate,
            &home.entry,
            &updater(),
            &pending,
        )
        .unwrap();
        let partial = home.data.join(PARTS).join("bin");
        fs::create_dir_all(&partial).unwrap();
        let _writing = fs::File::create(partial.join("wallet")).unwrap();
        let (_stalled, wait) = std::sync::mpsc::channel();
        recovery_ready(wait, Duration::ZERO, &pending).unwrap_err();
        assert!(home.leftovers().is_empty(), "{:?}", home.leftovers());
        assert_eq!(
            fs::read(home.data.join("bin/wallet")).unwrap(),
            b"old wallet"
        );
    }

    #[test]
    fn the_version_waits_for_a_successful_recovery_preparation() {
        let (_pending, wait) = std::sync::mpsc::channel();
        assert!(recovery_ready(wait, Duration::ZERO, &Prepared::new()).is_err());
        let (send_error, wait) = std::sync::mpsc::channel();
        send_error
            .send(Err(anyhow::anyhow!("keeper failed")))
            .unwrap();
        assert_eq!(
            recovery_ready(wait, Duration::ZERO, &Prepared::new())
                .unwrap_err()
                .to_string(),
            "keeper failed"
        );
        let (gone, wait) = std::sync::mpsc::channel();
        drop(gone);
        assert!(recovery_ready(wait, Duration::ZERO, &Prepared::new()).is_err());
        let (ready, wait) = std::sync::mpsc::channel();
        ready.send(Ok(())).unwrap();
        recovery_ready(wait, Duration::ZERO, &Prepared::new()).unwrap();
    }

    #[test]
    fn only_an_updater_of_before_gets_one() {
        for version in ["3.0.0", "3.1.0", ""] {
            let home = Home::of(version);
            let _updater = InstallationGuard::acquire(home.bin()).unwrap();
            assert!(home.prepare().is_err(), "{version}");
            assert!(home.leftovers().is_empty(), "{version}");
        }
        let home = Home::of("2.1.0");
        let _updater = InstallationGuard::acquire(home.bin()).unwrap();
        home.prepare().unwrap();
        // A program in another folder is not the one that this Home updates to.
        let elsewhere = home.data.join(".elastos.candidate-check-x");
        fs::write(&elsewhere, "").unwrap();
        let new = Prepared::new();
        assert!(prepare(&home.data, &elsewhere, &home.entry, &updater(), &new).is_err());
    }

    #[test]
    fn a_populated_terminal_home_finishes_before_the_version_deadline() {
        let home = Home::of("2.0.2");
        let _lock = InstallationGuard::acquire(home.bin()).unwrap();
        for i in 0..25 {
            let folder = home.data.join(format!("capsules/app-{i}"));
            fs::create_dir(&folder).unwrap();
            for j in 0..40 {
                fs::write(folder.join(format!("part-{j}")), [42; 4096]).unwrap();
            }
        }
        let helpers = home.data.join("libexec/browser");
        fs::create_dir_all(&helpers).unwrap();
        let helper = helpers.join("python3");
        fs::File::create(&helper)
            .unwrap()
            .set_len(64 << 20)
            .unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o775)).unwrap();
        fs::hard_link(&helper, helpers.join("python")).unwrap();
        // The version answers in time, however long a busy disk needs for the copy.
        let (answer, took) = home.checks_with("cat > /dev/null; exec sleep 4");
        answer.unwrap();
        assert!(took < PREPARE_WITHIN, "{took:?}");
        home.copy();
        let parts = home.data.join(PARTS);
        assert!(read_note(&home.data).unwrap().parts);
        assert_eq!(
            fs::read(parts.join("capsules/app-24/part-39")).unwrap(),
            [42; 4096]
        );
        fs::write(&helper, "changed").unwrap();
        for name in ["python", "python3"] {
            let saved = parts.join("libexec/browser").join(name);
            let meta = fs::metadata(saved).unwrap();
            assert_eq!(meta.len(), 64 << 20);
            assert_eq!(meta.nlink(), 1);
            assert_eq!(meta.mode() & 0o777, 0o755);
        }
    }

    #[test]
    fn terminal_cut_during_replacement_needs_no_keeper_any_more() {
        let home = Home::of("2.0.2");
        let lock = InstallationGuard::acquire(home.bin()).unwrap();
        // The copy is whole when the keeper says so. It need not run any more then.
        home.prepare().unwrap();
        home.copy();
        let wallet = home.data.join("bin/wallet");
        let page = home.data.join("capsules/library/index.html");
        for part in [&wallet, &page] {
            assert_eq!(fs::metadata(part).unwrap().nlink(), 1);
        }
        let replacement = home.data.join("bin/new");
        fs::write(&replacement, "new wallet").unwrap();
        fs::rename(replacement, &wallet).unwrap();
        fs::remove_file(&page).unwrap();
        // The release journal has just put 2.0.2 back.
        drop(lock);
        put_right(&home.entry, &home.data, &home.binary).unwrap();
        assert_eq!(fs::read(wallet).unwrap(), b"old wallet");
        assert_eq!(fs::read(page).unwrap(), b"old page");
        assert!(home.leftovers().is_empty());
    }

    /// A disk can need longer for the copy than the updater waits for the version. It
    /// refused the update in a terminal then, each time anew.
    #[test]
    fn a_slow_copy_stops_no_update() {
        let home = Home::of("2.0.2");
        let _lock = InstallationGuard::acquire(home.bin()).unwrap();
        // It hears of the parts, and is still at work with them when the time is over.
        let (answer, took) = home.checks_with("cat > \"$2.old\"; exec sleep 4");
        answer.unwrap();
        assert!(took >= PREPARE_WITHIN - ANSWER_WITHIN, "{took:?}");
        assert!(took < PREPARE_WITHIN, "{took:?}");
        let note = read_note(&home.data).unwrap();
        assert!(!note.parts && note.cannot.is_none(), "{note:?}");
        assert!(home.bin().join(PROGRAM).exists() && home.entry.is_there());
        // What the keeper heard is what it needs to go on.
        let heard = fs::read(format!("{}.old", home.data.display())).unwrap();
        let heard: Vec<Old> = serde_json::from_slice(&heard).unwrap();
        assert_eq!(heard, old_parts(&home.data).unwrap());
        home.copy_while(&heard, &|| true);
        assert!(read_note(&home.data).unwrap().parts);
    }

    /// The note and the sign-in entry have to come to the disk too, and a busy one takes
    /// seconds for that alone. System's update asks for the version in the same way.
    #[test]
    fn a_slow_disk_stops_no_update_before_the_keeper_works() {
        for from_system in [false, true] {
            let home = Home::of("2.0.2");
            let _lock = InstallationGuard::acquire(home.bin()).unwrap();
            if from_system {
                asks_system(&home, "one");
            }
            DISK.set((PREPARE_WITHIN, 0));
            let told = "printf '%s\\n' \"$@\" > \"${0%/*}/told\"";
            let keeper = format!("{told}; cat > /dev/null; exec sleep 4");
            let (answer, took) = home.checks_with(&keeper);
            let (_, flushes) = DISK.replace((Duration::ZERO, 0));
            answer.unwrap();
            assert!(took < PREPARE_WITHIN, "{took:?}");
            assert_eq!(flushes, 0, "the version check waited for the disk");
            assert!(!read_note(&home.data).unwrap().ready);
            assert!(home.bin().join(PROGRAM).exists() && home.entry.is_there());
            let told = fs::read_to_string(home.bin().join("told")).unwrap();
            let told: Vec<_> = told.lines().map(OsString::from).collect();
            let places = [
                KEEP.as_ref(),
                home.data.as_os_str(),
                home.binary.as_os_str(),
            ];
            assert_eq!(told[..3], places);
            let told = Updater::in_words(&told[3..]).unwrap();
            assert_eq!(told.request.as_deref(), from_system.then_some("one"));
            assert_eq!(told, updater().asked(&home.data));

            // The keeper does: the note, the folder of the kept program, and for each of
            // the two entries the file, the folder of its link and its own. System saves
            // its own copies, so then only the last word follows.
            let old = parts_to_copy(&home.data, &updater().asked(&home.data)).unwrap();
            assert_eq!(old.is_empty(), from_system);
            // A copy that an earlier update left is no use to anybody.
            let left = home.data.join(PARTS).join("tools/old");
            fs::create_dir_all(&left).unwrap();
            home.make_ready(&old, &|| true);
            let (_, flushes) = DISK.replace((Duration::ZERO, 0));
            assert_eq!(flushes, if from_system { 9 } else { 11 });
            let note = read_note(&home.data).unwrap();
            assert!(note.ready && note.parts != from_system, "{note:?}");
            assert!(!left.exists());
        }
    }

    /// An entry that does not come to the disk is no way back.
    #[test]
    fn an_entry_that_is_gone_stops_the_update() {
        let home = Home::of("2.0.2");
        let _lock = InstallationGuard::acquire(home.bin()).unwrap();
        home.prepare().unwrap();
        fs::remove_file(&home.entry.files[1]).unwrap();
        home.make_ready(&[], &|| true);
        let note = read_note(&home.data).unwrap();
        assert!(!note.ready && note.cannot.is_some(), "{note:?}");
    }

    /// Somebody stops a slow update and types it again. The first keeper is at work
    /// still: what it says is not about this update, and its files are not touched.
    #[test]
    fn a_second_update_does_not_take_the_first_ones_keeper_for_its_own() {
        let home = Home::of("2.0.2");
        let _lock = InstallationGuard::acquire(home.bin()).unwrap();
        for (ready, cannot) in [(true, None), (false, Some("the updater has ended".into()))] {
            let mut note = Note::of(&home.binary, "the first one");
            (note.ready, note.parts, note.cannot) = (ready, ready, cannot);
            let note = serde_json::to_string(&note).unwrap();
            let says = format!("cat > /dev/null; printf %s '{note}' > \"$2/{NOTE}\"; exec sleep 4");
            let (answer, took) = home.checks_with(&says);
            answer.unwrap();
            assert!(took >= PREPARE_WITHIN - ANSWER_WITHIN, "{took:?}");
        }

        let first = fs::File::open(&home.data).unwrap();
        first.lock().unwrap();
        let its_file = home.data.join(PARTS).join("bin/wallet");
        fs::create_dir_all(its_file.parent().unwrap()).unwrap();
        fs::write(&its_file, "half").unwrap();
        home.prepare().unwrap();
        let old = old_parts(&home.data).unwrap();
        std::thread::scope(|scope| {
            let second = scope.spawn(|| home.copy_while(&old, &|| true));
            std::thread::sleep(3 * LOOK_AGAIN);
            let waits = !second.is_finished() && fs::read(&its_file).unwrap() == b"half";
            // The last thing that the first one does is its word.
            write_note(&home.data, &Note::of(&home.binary, "the first one")).unwrap();
            drop(first);
            second.join().unwrap();
            assert!(waits, "two keepers in one folder");
        });
        let note = read_note(&home.data).unwrap();
        assert!(note.parts && note.updater == updater().name, "{note:?}");
        assert_eq!(fs::read(&its_file).unwrap(), b"old wallet");

        // The second one begins while the first keeper copies: that one says nothing more.
        let second = Note::of(&home.binary, "the second one");
        remove(&home.data.join(PARTS)).unwrap();
        home.prepare().unwrap();
        home.copy_while(&old, &|| {
            let begins = home.data.join(PARTS).join("capsules").exists();
            if begins {
                write_first_note(&home.data, &second).unwrap();
            }
            !begins
        });
        let note = read_note(&home.data).unwrap();
        assert!(
            note.updater == second.updater && note.cannot.is_none(),
            "{note:?}"
        );
    }

    /// System's update failed, and System goes on. Its keeper waited behind the one of
    /// the next update, and does nothing to that one's copy and word: whether a person
    /// typed that update, or pressed Update again meanwhile.
    #[test]
    fn a_late_keeper_of_system_leaves_the_next_updates_copy_alone() {
        let home = Home::of("2.0.2");
        let _lock = InstallationGuard::acquire(home.bin()).unwrap();
        let birth = elastos_common::process_identity::process_identity(std::process::id());
        let here = Updater {
            birth: birth.unwrap().unwrap(),
            name: "the first update of System".into(),
            ..updater()
        };
        let request = asks_system(&home, "one");
        let first = here.asked(&home.data);
        assert!(first.goes_on(&home.data));
        fs::remove_file(&request).unwrap();
        assert!(!first.goes_on(&home.data));

        home.prepare().unwrap();
        home.copy();
        let late = |system: &Updater| {
            let goes_on = || system.goes_on(&home.data);
            let (data, binary) = (&home.data, &home.binary);
            make_ready(&home.entry, data, binary, b"", &system.name, &goes_on).unwrap();
            read_note(&home.data).unwrap()
        };
        for next in [None, Some("two"), Some("")] {
            if let Some(next) = next {
                asks_system(&home, next);
            }
            let note = late(&first);
            assert!(note.parts && note.updater == updater().name, "{note:?}");
            assert!(home.data.join(PARTS).join("bin/wallet").exists());
        }

        // While its own update is under way it does its work.
        asks_system(&home, "two");
        let second = Updater {
            name: "the second update of System".into(),
            ..here.asked(&home.data)
        };
        let note = late(&second);
        assert!(note.ready && !note.parts && note.updater == second.name);
        assert!(!home.data.join(PARTS).exists());
        let gone = Updater {
            birth: "another start".into(),
            ..second
        };
        assert!(!gone.goes_on(&home.data), "that one has ended");
        // One in a terminal goes on as long as its program, whatever System is asked.
        assert!(here.goes_on(&home.data));
        // A request that nobody can read is still one.
        fs::write(&request, "{").unwrap();
        assert_eq!(here.asked(&home.data).request.as_deref(), Some(""));
        assert!(here.asked(&home.data).goes_on(&home.data));
    }

    #[test]
    fn a_keeper_reads_what_the_version_check_told_it() {
        for request in [None, Some("one".to_string()), Some(String::new())] {
            let updater = Updater {
                request,
                ..updater()
            };
            assert_eq!(Updater::in_words(&updater.words()).unwrap(), updater);
        }
        for few in [&["1", "birth"][..], &["one", "birth", "name"], &["1"; 5]] {
            let words: Vec<_> = few.iter().map(OsString::from).collect();
            assert!(Updater::in_words(&words).is_err(), "{few:?}");
        }
    }

    /// Each look at the version is another update, also when the same program asks.
    #[test]
    fn two_updates_of_one_system_have_two_names() {
        let here = Updater::that_started_this().unwrap();
        assert!(here.name.starts_with(&format!("{} ", std::process::id())));
        assert_ne!(here.pid, std::process::id());
        assert!(here.runs());
    }

    /// Whoever tidies waits for a keeper that is at work still. It would write its word
    /// into a Home that has nothing else of the update any more.
    #[test]
    fn nobody_tidies_beside_a_keeper_at_work() {
        let home = Home::of("2.0.2");
        let lock = InstallationGuard::acquire(home.bin()).unwrap();
        home.prepare().unwrap();
        home.copy();
        drop(lock);
        let keeper = fs::File::open(&home.data).unwrap();
        for tidy in [
            &(|| put_away(&home.data, &home.binary, &home.entry))
                as &(dyn Fn() -> Result<()> + Sync),
            &|| put_parts_back(&home.data, &home.binary, None),
        ] {
            keeper.lock().unwrap();
            std::thread::scope(|scope| {
                let tidies = scope.spawn(tidy);
                std::thread::sleep(3 * LOOK_AGAIN);
                let waits = !tidies.is_finished() && home.data.join(PARTS).exists();
                keeper.unlock().unwrap();
                tidies.join().unwrap().unwrap();
                assert!(waits, "it does not wait for the keeper");
            });
            assert!(!home.data.join(PARTS).exists());
            let _updater = InstallationGuard::acquire(home.bin()).unwrap();
            home.prepare().unwrap();
            home.copy();
        }
    }

    /// The version check goes on when nobody says no. So a keeper that cannot say it ends.
    #[test]
    fn a_keeper_that_cannot_say_its_word_ends() {
        let home = Home::of("2.0.2");
        let _lock = InstallationGuard::acquire(home.bin()).unwrap();
        home.prepare().unwrap();
        let old = serde_json::to_vec(&old_parts(&home.data).unwrap()).unwrap();
        let rights = |mode| fs::set_permissions(&home.data, fs::Permissions::from_mode(mode));
        rights(0o500).unwrap();
        let who = updater().name;
        let says = make_ready(&home.entry, &home.data, &home.binary, &old, &who, &|| true);
        rights(0o700).unwrap();
        says.unwrap_err();
        assert!(read_note(&home.data).unwrap().cannot.is_none());
    }

    #[test]
    fn a_seldom_look_repeats_its_last_answer() {
        let looks = std::cell::Cell::new(0);
        let runs = seldom(|| looks.replace(looks.get() + 1) == 0);
        assert!(runs() && runs() && looks.get() == 1);
        std::thread::sleep(LOOK_AGAIN);
        assert!(!runs() && !runs() && looks.get() == 2);
    }

    /// What is not only slow still stops the update before it changes anything.
    #[test]
    fn a_copy_that_cannot_be_made_stops_the_update() {
        let home = Home::of("2.0.2");
        let _lock = InstallationGuard::acquire(home.bin()).unwrap();
        let (answer, took) = home.checks_with("exit 0");
        assert_eq!(answer.unwrap_err().to_string(), "the keeper ended");
        assert!(took < PREPARE_WITHIN - ANSWER_WITHIN, "{took:?}");
        assert!(home.leftovers().is_empty(), "{:?}", home.leftovers());
        let mut note = Note::of(&home.binary, &updater().name);
        note.cannot = Some("no room".into());
        let note = serde_json::to_string(&note).unwrap();
        let says = format!("cat > /dev/null; printf %s '{note}' > \"$2/{NOTE}\"; exec sleep 1");
        let (answer, took) = home.checks_with(&says);
        assert_eq!(answer.unwrap_err().to_string(), "no room");
        assert!(took < PREPARE_WITHIN - ANSWER_WITHIN, "{took:?}");
        assert!(home.leftovers().is_empty(), "{:?}", home.leftovers());
        // A source that others could have changed is no copy of the old part.
        home.prepare().unwrap();
        let wallet = home.data.join("bin/wallet");
        fs::set_permissions(&wallet, fs::Permissions::from_mode(0o4755)).unwrap();
        home.copy_while(&old_parts(&home.data).unwrap(), &|| true);
        let note = read_note(&home.data).unwrap();
        assert!(!note.parts, "{note:?}");
        assert_eq!(note.cannot.as_deref(), Some("unsafe recovery source"));
        assert!(!home.data.join(PARTS).exists());
    }

    /// The updater goes on beside a slow copy. A part that it replaced before the
    /// keeper came to it is in no copy; one that it replaces afterwards is.
    #[test]
    fn a_copy_counts_only_with_the_old_part_in_it() {
        let replaced = |when: &dyn Fn(&Home) -> bool| {
            let home = Home::of("2.0.2");
            let lock = InstallationGuard::acquire(home.bin()).unwrap();
            home.prepare().unwrap();
            let old = old_parts(&home.data).unwrap();
            let done = std::cell::Cell::new(false);
            let wallet = home.data.join("bin/wallet");
            home.copy_while(&old, &|| {
                if !done.get() && when(&home) {
                    done.set(true);
                    let new = home.data.join("bin/.wallet.tmp-41");
                    fs::write(&new, "NEW wallet").unwrap();
                    fs::rename(new, &wallet).unwrap();
                }
                true
            });
            assert!(done.get());
            drop(lock);
            (read_note(&home.data).unwrap(), home, wallet)
        };
        // The wallet is the first part, and the library the second.
        let (note, home, wallet) = replaced(&|home| home.data.join(PARTS).exists());
        assert_eq!(
            note.cannot.as_deref(),
            Some("a part changed while it was copied")
        );
        assert!(!note.parts && !home.data.join(PARTS).exists());
        put_right(&home.entry, &home.data, &home.binary).unwrap();
        assert_eq!(fs::read(&wallet).unwrap(), b"NEW wallet");
        assert!(home.leftovers().is_empty(), "{:?}", home.leftovers());

        let (note, home, wallet) =
            replaced(&|home| home.data.join(PARTS).join("capsules").exists());
        assert!(note.parts && note.cannot.is_none(), "{note:?}");
        put_right(&home.entry, &home.data, &home.binary).unwrap();
        assert_eq!(fs::read(&wallet).unwrap(), b"old wallet");
        assert!(home.leftovers().is_empty(), "{:?}", home.leftovers());
    }

    /// The update was over before a slow copy was. Nothing of it stays.
    #[test]
    fn a_copy_ends_with_its_updater() {
        let home = Home::of("2.0.2");
        let lock = InstallationGuard::acquire(home.bin()).unwrap();
        home.prepare().unwrap();
        let old = old_parts(&home.data).unwrap();
        let library = home.data.join(PARTS).join("capsules/library");
        home.copy_while(&old, &|| !library.exists());
        assert!(!read_note(&home.data).unwrap().parts);
        assert!(!home.data.join(PARTS).exists());
        // It ends in the middle of a part, however large that is.
        let error = copy_parts(&home.data, &old, &|| !library.exists()).unwrap_err();
        assert_eq!(error.to_string(), "the updater has ended");
        assert!(home.data.join(PARTS).join("bin/wallet").exists());
        assert!(library.exists() && !library.join("index.html").exists());
        // And in the middle of a large file. From another volume none is taken at once.
        #[cfg(target_os = "linux")]
        {
            let other = tempfile::tempdir_in("/dev/shm").unwrap();
            let (large, to) = (other.path().join("large"), home.bin().join("copy"));
            fs::write(&large, vec![7; 256 * 1024]).unwrap();
            let asked = std::cell::Cell::new(0);
            let twice = || asked.replace(asked.get() + 1) < 2;
            crate::install_transaction::copy_support_tree(&large, &to, &twice).unwrap_err();
            assert_eq!(fs::metadata(&to).unwrap().len(), 64 * 1024);
        }
        drop(lock);
        put_right(&home.entry, &home.data, &home.binary).unwrap();
        assert!(home.leftovers().is_empty(), "{:?}", home.leftovers());
        // Somebody else has taken everything away: the keeper brings nothing back.
        home.copy_while(&old, &|| true);
        assert!(read_note(&home.data).is_none());
    }

    fn note_parts(home: &Home) {
        let mut note = Note::of(&home.binary, &updater().name);
        note.parts = true;
        write_note(&home.data, &note).unwrap();
    }

    /// The updater of a terminal was replacing one part after the other.
    #[test]
    fn the_parts_of_before_come_back_from_their_saved_copies() {
        let cut = || {
            let home = Home::of("2.0.2");
            let _updater = InstallationGuard::acquire(home.bin()).unwrap();
            home.prepare().unwrap();
            // The local AI engine is sealed.
            let engine = home.data.join("tools/engine");
            fs::create_dir_all(&engine).unwrap();
            fs::write(engine.join("run"), "old engine").unwrap();
            fs::set_permissions(&engine, fs::Permissions::from_mode(0o500)).unwrap();
            copy_parts(&home.data, &old_parts(&home.data).unwrap(), &|| true).unwrap();
            let bin = home.data.join("bin");
            fs::write(bin.join(".wallet.tmp-41"), "new wa").unwrap();
            fs::write(bin.join("new"), "new wallet").unwrap();
            fs::rename(bin.join("new"), bin.join("wallet")).unwrap();
            fs::remove_dir_all(home.data.join("capsules/library")).unwrap();
            fs::create_dir(home.data.join("capsules/.library.elastos-replace")).unwrap();
            fs::create_dir(home.data.join("capsules/helper")).unwrap();
            remove(&home.data.join("tools/engine")).unwrap();
            home
        };
        let whole = |home: &Home| {
            let page = home.data.join("capsules/library/index.html");
            assert_eq!(fs::read(&page).unwrap(), b"old page");
            let wallet = home.data.join("bin/wallet");
            assert_eq!(fs::read(&wallet).unwrap(), b"old wallet");
            for gone in ["bin/.wallet.tmp-41", "capsules/.library.elastos-replace"] {
                assert!(!home.data.join(gone).exists(), "{gone}");
            }
            // The version before does not start with a part that has two names.
            for part in [page, wallet] {
                assert_eq!(fs::metadata(part).unwrap().nlink(), 1);
            }
            assert!(!home.data.join(PARTS).exists());
            let engine = home.data.join("tools/engine");
            assert_eq!(fs::read(engine.join("run")).unwrap(), b"old engine");
            let rights = fs::metadata(&engine).unwrap().mode() & 0o777;
            assert_eq!(rights, 0o500);
            remove(&engine).unwrap();
        };
        // The start of Home puts them back, or the entry when the power went after the
        // record of the update was gone.
        let home = cut();
        note_parts(&home);
        put_parts_back(&home.data, &home.binary, None).unwrap();
        whole(&home);
        let home = cut();
        note_parts(&home);
        put_right(&home.entry, &home.data, &home.binary).unwrap();
        whole(&home);
        assert!(home.leftovers().is_empty(), "{:?}", home.leftovers());

        // Without the note that every part has its copy, none is used.
        let home = cut();
        put_parts_back(&home.data, &home.binary, None).unwrap();
        assert!(!home.data.join("capsules/library").exists());
        assert!(!home.data.join(PARTS).exists());

        // Half of the copies, because the power went while they were removed.
        let home = cut();
        note_parts(&home);
        fs::remove_dir_all(home.data.join("capsules/.library.elastos-replace")).unwrap();
        put_parts_back(&home.data, &home.binary, None).unwrap();
        copy_parts(&home.data, &old_parts(&home.data).unwrap(), &|| true).unwrap();
        fs::remove_file(home.data.join(PARTS).join("capsules/library/index.html")).unwrap();
        put_right(&home.entry, &home.data, &home.binary).unwrap();
        whole(&home);

        // The new version is installed: its parts stay.
        let home = Home::of("2.0.2");
        let updater = InstallationGuard::acquire(home.bin()).unwrap();
        home.prepare().unwrap();
        copy_parts(&home.data, &old_parts(&home.data).unwrap(), &|| true).unwrap();
        note_parts(&home);
        drop(updater);
        let sources = fs::read_to_string(home.data.join("sources.json")).unwrap();
        fs::write(
            home.data.join("sources.json"),
            sources.replace("2.0.2", "3.0.0"),
        )
        .unwrap();
        fs::remove_file(home.data.join("bin/wallet")).unwrap();
        put_parts_back(&home.data, &home.binary, None).unwrap();
        assert!(!home.data.join("bin/wallet").exists());
    }

    /// Even on Linux without systemd, the updater can still read every part
    /// after a power cut. The copy never gives an installed file a second name.
    #[test]
    fn without_a_sign_in_the_parts_keep_one_name() {
        let home = Home::of("2.0.2");
        let _updater = InstallationGuard::acquire(home.bin()).unwrap();
        home.prepare().unwrap();
        let wallet = home.data.join("bin/wallet");
        assert!(!home.data.join(PARTS).exists());
        assert_eq!(fs::metadata(&wallet).unwrap().nlink(), 1);
        home.copy();
        assert!(read_note(&home.data).unwrap().parts);
        for name in ["bin/wallet", "capsules/library/index.html"] {
            let live = home.data.join(name);
            let saved = home.data.join(PARTS).join(name);
            assert_eq!(fs::metadata(&live).unwrap().nlink(), 1);
            assert_eq!(fs::metadata(&saved).unwrap().nlink(), 1);
            assert_eq!(fs::read(saved).unwrap(), fs::read(live).unwrap());
        }
    }

    /// The keeper sees an update begin that a terminal started, and its end. The
    /// update was refused, so nothing of all this stays. System's updater lives on.
    #[test]
    fn the_keeper_stays_as_long_as_the_updater_and_leaves_nothing() {
        for (from_system, next) in [(false, None), (true, None), (true, Some("two"))] {
            let home = Home::of("2.0.2");
            let lock = InstallationGuard::acquire(home.bin()).unwrap();
            let mut program = std::process::Command::new("/bin/sleep");
            let mut program = program.arg("600").spawn().unwrap();
            let birth = elastos_common::process_identity::process_identity(program.id());
            let updater = Updater {
                pid: program.id(),
                birth: birth.unwrap().unwrap(),
                name: "this update".into(),
                request: None,
            };
            home.prepare().unwrap();
            let request = home.data.join("update-controller/active-request.json");
            if from_system {
                asks_system(&home, "one");
            }
            let updater = updater.asked(&home.data);
            let old = parts_to_copy(&home.data, &updater).unwrap();
            home.make_ready(&old, &|| updater.runs());
            assert!(read_note(&home.data).unwrap().ready);
            // Looked at after the scope: a test that stops in it waits for the keeper.
            let seen = std::thread::scope(|scope| {
                let keeper = scope.spawn(|| keep(&home.entry, &home.data, &home.binary, &updater));
                let journal = InstallTransaction::pending_recovery_path(&home.binary).unwrap();
                fs::write(&journal, "{}").unwrap();
                let named = || read_note(&home.data).is_some_and(|note| note.parts);
                let wait_for = |done: &dyn Fn() -> bool| {
                    let until = std::time::Instant::now() + Duration::from_secs(20);
                    while !done() && std::time::Instant::now() < until {
                        std::thread::sleep(LOOK_AGAIN);
                    }
                };
                if !from_system {
                    wait_for(&named);
                }
                std::thread::sleep(3 * LOOK_AGAIN);
                let parts = home.data.join(PARTS).exists();
                let mut seen = vec![named(), parts, keeper.is_finished()];
                fs::remove_file(journal).unwrap();
                let _ = fs::remove_dir_all(request.parent().unwrap());
                if let Some(next) = next {
                    asks_system(&home, next);
                }
                drop(lock);
                // System's updater lives on, so the keeper does not wait for its end, nor
                // for that of what System was asked next.
                match from_system {
                    true => wait_for(&|| keeper.is_finished()),
                    false => std::thread::sleep(3 * LOOK_AGAIN),
                }
                seen.push(keeper.is_finished());
                program.kill().unwrap();
                program.wait().unwrap();
                keeper.join().unwrap().map(|()| seen)
            });
            let expected = match from_system {
                true => [false, false, false, true],
                false => [true, true, false, false],
            };
            assert_eq!(seen.unwrap(), expected);
            assert!(home.leftovers().is_empty(), "{:?}", home.leftovers());
        }
    }

    #[test]
    fn a_home_that_was_removed_takes_its_entry_with_it() {
        let home = Home::of("2.0.2");
        let updater = InstallationGuard::acquire(home.bin()).unwrap();
        home.prepare().unwrap();
        drop(updater);
        fs::remove_dir_all(&home.data).unwrap();
        fs::remove_file(&home.binary).unwrap();
        put_right(&home.entry, &home.data, &home.binary).unwrap();
        assert!(home.leftovers().is_empty(), "{:?}", home.leftovers());
    }

    static CLEANUP_PAUSE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);
    static CLEANUP_ENTERED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    pub(super) fn pause_cleanup(data: &Path) {
        let paused = CLEANUP_PAUSE.lock().unwrap().as_deref() == Some(data);
        if paused {
            CLEANUP_ENTERED.store(true, std::sync::atomic::Ordering::SeqCst);
            while CLEANUP_PAUSE.lock().unwrap().as_deref() == Some(data) {
                std::thread::sleep(LOOK_AGAIN);
            }
        }
    }

    /// While a cut update is cleaned, another writer cannot take the installation.
    #[test]
    fn cleaning_a_cut_update_holds_the_installation_lock() {
        check_cleanup_lock(|home| finish_cut_update(&home.data, &home.binary).map(|_| ()));
        check_cleanup_lock(|home| put_right(&home.entry, &home.data, &home.binary));
    }

    fn check_cleanup_lock(clean: fn(&Home) -> Result<()>) {
        let home = Home::of("2.0.2");
        let updater = InstallationGuard::acquire(home.bin()).unwrap();
        home.prepare().unwrap();
        drop(updater);
        CLEANUP_ENTERED.store(false, std::sync::atomic::Ordering::SeqCst);
        *CLEANUP_PAUSE.lock().unwrap() = Some(home.data.clone());
        let bin = home.bin().to_owned();
        let cleaning = std::thread::spawn(move || clean(&home));
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while !CLEANUP_ENTERED.load(std::sync::atomic::Ordering::SeqCst)
            && std::time::Instant::now() < until
        {
            std::thread::sleep(LOOK_AGAIN);
        }
        let started = CLEANUP_ENTERED.load(std::sync::atomic::Ordering::SeqCst);
        let taken = started.then(|| InstallationGuard::acquire(&bin));
        *CLEANUP_PAUSE.lock().unwrap() = None;
        cleaning.join().unwrap().unwrap();
        assert!(started, "cleanup did not start");
        assert!(
            taken
                .unwrap()
                .as_ref()
                .err()
                .is_some_and(|error| error.is::<InstallationLockBusy>()),
            "another writer took the installation while a cut update was cleaned"
        );
    }

    thread_local! {
        static CUT_BEFORE_LOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    pub(super) fn cut_before_lock(binary: &Path) {
        if CUT_BEFORE_LOCK.replace(false) {
            let _writer = InstallationGuard::acquire(binary.parent().unwrap()).unwrap();
            // An incomplete record forces recovery to stop and keep the saved parts.
            let journal = InstallTransaction::pending_recovery_path(binary).unwrap();
            elastos_common::durable_file::create_new(&journal, b"{").unwrap();
        }
    }

    #[test]
    fn cleanup_keeps_the_parts_if_a_journal_arrives_before_the_lock() {
        let home = Home::of("2.0.2");
        let writer = InstallationGuard::acquire(home.bin()).unwrap();
        home.prepare().unwrap();
        copy_parts(&home.data, &old_parts(&home.data).unwrap(), &|| true).unwrap();
        note_parts(&home);
        drop(writer);
        let before = home.leftovers();
        assert!(!InstallTransaction::has_pending_recovery(&home.binary));
        CUT_BEFORE_LOCK.set(true);
        let error = put_right(&home.entry, &home.data, &home.binary).unwrap_err();
        assert!(error.is::<serde_json::Error>(), "{error:#}");
        assert!(InstallTransaction::has_pending_recovery(&home.binary));
        assert_eq!(home.leftovers(), before);
        // The same race can occur when cleanup takes the lock again after recovery.
        put_away(&home.data, &home.binary, &home.entry).unwrap();
        assert_eq!(home.leftovers(), before);
        assert!(read_note(&home.data).unwrap().parts);
        assert_eq!(
            fs::read(home.data.join(PARTS).join("bin/wallet")).unwrap(),
            b"old wallet"
        );
    }

    #[test]
    fn put_right_waits_for_home_to_stop_before_restoring_parts() {
        let home = Home::of("2.0.2");
        let writer = InstallationGuard::acquire(home.bin()).unwrap();
        home.prepare().unwrap();
        copy_parts(&home.data, &old_parts(&home.data).unwrap(), &|| true).unwrap();
        note_parts(&home);
        let wallet = home.data.join("bin/wallet");
        fs::remove_file(&wallet).unwrap();
        fs::write(&wallet, b"new wallet").unwrap();
        drop(writer);

        let running =
            crate::host_lock::acquire_host_process_lock(&home.data, "serve", "fixture").unwrap();
        let before = home.leftovers();
        let error = put_right(&home.entry, &home.data, &home.binary).unwrap_err();
        assert!(error.to_string().contains("host-process.lock"), "{error:#}");
        assert_eq!(fs::read(&wallet).unwrap(), b"new wallet");
        assert_eq!(home.leftovers(), before);
        assert!(read_note(&home.data).unwrap().parts);
        drop(running);
        put_right(&home.entry, &home.data, &home.binary).unwrap();
        assert_eq!(fs::read(wallet).unwrap(), b"old wallet");
        assert!(home.leftovers().is_empty());
    }

    /// The system reads the words of the entry as they were meant.
    #[test]
    fn the_entry_keeps_every_letter_of_a_folder() {
        let words = [
            "/a b/100% \"x\"/$HOME/\\",
            COMMAND,
            "/a & <b>",
            "/bin/elastos",
        ];
        let text = entry_text(&words);
        #[cfg(target_os = "macos")]
        {
            use elastos_common::test_process::TestCommand as _;

            let file = tempfile::NamedTempFile::new().unwrap();
            fs::write(file.path(), &text).unwrap();
            let read = std::process::Command::new("/usr/bin/plutil")
                .args(["-extract", "ProgramArguments", "json", "-o", "-"])
                .arg(file.path())
                .test_output()
                .unwrap();
            let read: Vec<String> = serde_json::from_slice(&read.stdout).unwrap();
            assert_eq!(read, words);
        }
        #[cfg(not(target_os = "macos"))]
        assert!(text.contains(
            "ExecStart=:\"/a b/100%% \\\"x\\\"/$HOME/\\\\\" \"__first-update\" \"/a & <b>\" \"/bin/elastos\"\n"
        ), "{text}");
    }
}
