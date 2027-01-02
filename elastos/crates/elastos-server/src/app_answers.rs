//! What a person answered when an app asked for a place in their files.
//!
//! An answer counts in one of two forms, and the owner of a Home chooses which
//! ([`Lasts`]). By default it counts for this run of the app, and nothing is
//! kept here. In the other form it counts until the person changes it in
//! System, under "Who may do what", and an app's own folder needs no answer.
//!
//! A kept yes is small. It names one person, one installation of one
//! publisher's app, one place in that person's files, and reading or writing.
//! It ends when it is taken back, when the app is removed, when an update lets
//! the app ask for more than before, and when nobody used it for
//! [`UNUSED_DAYS`] days. A kept no ends with the app, or when the person allows
//! it after all.
//!
//! This list only says what was answered. The right itself is given for each
//! run, and Home checks every use of it, as it does after a press in Inbox.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{ensure, Context, Result};
use elastos_common::ManifestAsk;
use elastos_runtime::capability::token::TokenId;
use serde::{Deserialize, Serialize};

use crate::app_data::AppData;
use crate::app_install::InstalledAppRecord;

const SCHEMA: &str = "elastos.apps.answers/v1";
const FILE: &str = "ElastOS/System/Auth/app-answers.json";
const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_ANSWERS: usize = 1024;
/// One app of one person. More places than this are one folder further up.
const MAX_FOR_ONE_APP: usize = 64;
pub(crate) const DAY: u64 = 24 * 60 * 60;
/// A yes that nobody used for so long ends by itself.
pub(crate) const UNUSED_DAYS: u64 = 90;

pub(crate) const CANNOT_KEEP: &str = say!("server.home_cannot_keep_this_answer_answer_it_for");
pub(crate) const TOO_MANY: &str = say!("server.home_keeps_no_more_answers_for_this_app_take");
const UNREADABLE: &str = say!("server.home_cannot_read_what_you_answered_your_apps");
pub(crate) const SAID_NO: &str = say!("server.the_person_said_no_to_this_they_can_allow_it");

/// How long an answer to an app counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Lasts {
    /// Until the app ends.
    #[default]
    AppRun,
    /// Until the person changes it.
    UntilTakenBack,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Kept {
    pub(crate) id: String,
    principal_id: String,
    pub(crate) publisher_did: String,
    pub(crate) app_name: String,
    install_number: u64,
    /// What the app could ask for when this was answered.
    asks: Vec<ManifestAsk>,
    pub(crate) resource: String,
    pub(crate) action: String,
    pub(crate) allowed: bool,
    pub(crate) answered_at: u64,
    pub(crate) used_at: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Book {
    schema: String,
    #[serde(default)]
    lasts: Lasts,
    #[serde(default)]
    answers: Vec<Kept>,
}

/// One place in a person's own files: a folder below their Library, or a file.
/// Never all their files, and never a hidden folder, where Home and the apps
/// keep their own things.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Place {
    /// `Documents/Letters`, or empty for a file beside the folders.
    pub(crate) folder: String,
    pub(crate) file: Option<String>,
}

/// The place that `resource` names in the files of the person whose folder
/// this is. Their folder's name comes from Home, never from the app.
pub(crate) fn place_in(resource: &str, persons_folder: &str) -> Option<Place> {
    if persons_folder.is_empty() {
        return None;
    }
    let inside = resource
        .strip_prefix("localhost://Users/")?
        .strip_prefix(persons_folder)?
        .strip_prefix('/')?;
    let whole = inside.strip_suffix("/*");
    let path = whole.unwrap_or(inside);
    let plain =
        |part: &str| !part.is_empty() && !part.starts_with('.') && !part.contains(['*', '\\']);
    if !path.split('/').all(plain) {
        return None;
    }
    Some(match (whole, path.rsplit_once('/')) {
        (Some(folder), _) => Place {
            folder: folder.into(),
            file: None,
        },
        (None, Some((folder, file))) => Place {
            folder: folder.into(),
            file: Some(file.into()),
        },
        (None, None) => Place {
            folder: String::new(),
            file: Some(path.into()),
        },
    })
}

/// One question of an app, with the person it runs for.
#[derive(Clone, Copy)]
pub(crate) struct Ask<'a> {
    /// The folder that holds the sign-in records of this Home.
    pub(crate) dir: &'a Path,
    pub(crate) person: &'a str,
    pub(crate) publisher_did: &'a str,
    pub(crate) app_name: &'a str,
    pub(crate) resource: &'a str,
    pub(crate) action: &'a str,
}

impl Ask<'_> {
    /// Whether an answer to this can be kept: it is about one place in the
    /// files of the person who runs the app, and about reading or writing.
    fn place(&self) -> Option<Place> {
        let folder = crate::principal_did::folder_of(Some(self.dir), self.person)?;
        place_in(self.resource, &folder).filter(|_| matches!(self.action, "read" | "write"))
    }

    /// The app's own folder in the files of this person.
    fn is_its_own(&self) -> bool {
        let whose = crate::principal_did::folder_of(Some(self.dir), self.person)
            .map(|folder| format!("localhost://Users/{folder}/.AppData/"));
        whose.is_some_and(|start| self.resource.starts_with(&start))
            && AppData::new(self.publisher_did, self.app_name).holds(self.resource)
            && matches!(self.action, "read" | "write" | "delete")
    }

    fn is_about(&self, kept: &Kept) -> bool {
        kept.principal_id == self.person
            && kept.publisher_did == self.publisher_did
            && kept.app_name == self.app_name
            && kept.action == self.action
    }
}

/// Whether an answer about `kept` also answers for `asked`. Both are places as
/// [`place_in`] takes them, so neither has a part that leads back up.
fn covers(kept: &str, asked: &str) -> bool {
    let inside = |folder: &str| asked.len() > folder.len() && asked.starts_with(folder);
    kept == asked
        || kept
            .strip_suffix('*')
            .is_some_and(|folder| folder.ends_with('/') && inside(folder))
}

pub(crate) fn unused(used_at: u64, now: u64) -> bool {
    now.saturating_sub(used_at) > UNUSED_DAYS * DAY
}

impl Kept {
    /// Whether this answer still counts. Every way in which one ends by itself
    /// is decided here.
    fn stands(&self, apps: &[InstalledAppRecord], now: u64) -> bool {
        let same_app = |app: &&InstalledAppRecord| {
            app.publisher_did == self.publisher_did && app.app_name == self.app_name
        };
        let installed = apps.iter().find(same_app).is_some_and(|app| {
            app.install_number == self.install_number
                && !crate::app_install::asks_more(&self.asks, &app.approved_asks)
        });
        installed && !(self.allowed && unused(self.used_at, now))
    }
}

/// What this app is told before anybody is asked.
#[derive(Debug, PartialEq)]
pub(crate) enum Said {
    /// Its own folder.
    ItsOwn,
    /// Yes, in the kept answer of this name.
    Yes(String),
    No,
    /// The person has to be asked.
    Nothing,
}

/// What the person answered before. A list that cannot be read answers
/// nothing, so the person is asked, as without a list.
pub(crate) fn said(ask: &Ask<'_>, now: u64) -> Said {
    let book = match read(ask.dir) {
        Ok(book) => book,
        Err(error) => {
            tracing::warn!(%error, "the kept answers to apps cannot be read");
            return Said::Nothing;
        }
    };
    if book.lasts != Lasts::UntilTakenBack {
        return Said::Nothing;
    }
    if ask.is_its_own() {
        return Said::ItsOwn;
    }
    if ask.place().is_none() {
        return Said::Nothing;
    }
    let Ok(apps) = crate::app_install::list_installed_apps(ask.dir) else {
        return Said::Nothing;
    };
    let mut yes = None;
    for kept in &book.answers {
        if ask.is_about(kept) && covers(&kept.resource, ask.resource) && kept.stands(&apps, now) {
            if !kept.allowed {
                return Said::No;
            }
            yes = Some(kept.id.clone());
        }
    }
    yes.map_or(Said::Nothing, Said::Yes)
}

/// Whether the person can be offered to have this answer kept.
pub(crate) fn can_keep(ask: &Ask<'_>) -> bool {
    lasts(ask.dir) == Lasts::UntilTakenBack
        && ask.place().is_some()
        && installed(ask).is_ok_and(|app| app.is_some())
}

fn installed(ask: &Ask<'_>) -> Result<Option<InstalledAppRecord>> {
    let apps = crate::app_install::list_installed_apps(ask.dir)?;
    Ok(apps
        .into_iter()
        .find(|app| app.publisher_did == ask.publisher_did && app.app_name == ask.app_name))
}

/// Held while a person's press changes an answer and the right that goes with
/// it, so that each press finds what the one before it left.
pub(crate) static ONE_PRESS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// An answer that was kept just now, and those whose place it took.
#[derive(Debug)]
pub(crate) struct Replaced {
    id: String,
    before: Vec<Kept>,
}

/// Keeps what the person answered. It takes the place of what they answered
/// before about the same place or a smaller one in it.
pub(crate) fn keep(ask: &Ask<'_>, allowed: bool, now: u64) -> Result<Replaced> {
    ensure!(ask.place().is_some(), CANNOT_KEEP);
    let app = installed(ask)?.ok_or_else(|| anyhow::anyhow!(CANNOT_KEEP))?;
    edit(ask.dir, now, |book| {
        ensure!(book.lasts == Lasts::UntilTakenBack, CANNOT_KEEP);
        let (before, others) = std::mem::take(&mut book.answers)
            .into_iter()
            .partition(|old| ask.is_about(old) && covers(ask.resource, &old.resource));
        book.answers = others;
        let of_this_app = |old: &&Kept| {
            old.principal_id == ask.person
                && old.publisher_did == ask.publisher_did
                && old.app_name == ask.app_name
        };
        ensure!(
            book.answers.iter().filter(of_this_app).count() < MAX_FOR_ONE_APP
                && book.answers.len() < MAX_ANSWERS,
            TOO_MANY
        );
        let id = new_id();
        book.answers.push(Kept {
            id: id.clone(),
            principal_id: ask.person.into(),
            publisher_did: ask.publisher_did.into(),
            app_name: ask.app_name.into(),
            install_number: app.install_number,
            asks: app.approved_asks,
            resource: ask.resource.into(),
            action: ask.action.into(),
            allowed,
            answered_at: now,
            used_at: now,
        });
        Ok(Replaced { id, before })
    })
}

/// Undoes one [`keep`]. When that answer ended meanwhile, nothing comes back.
pub(crate) fn put_back(dir: &Path, replaced: Replaced, now: u64) -> Result<()> {
    edit(dir, now, |book| {
        if let Some(at) = book.answers.iter().position(|it| it.id == replaced.id) {
            book.answers.remove(at);
            book.answers.extend(replaced.before);
        }
        Ok(())
    })
}

fn new_id() -> String {
    hex::encode(rand::random::<[u8; 16]>())
}

pub(crate) fn lasts(dir: &Path) -> Lasts {
    chosen(dir).unwrap_or_default()
}

/// What the owner chose, or nothing when the list cannot be read.
pub(crate) fn chosen(dir: &Path) -> Option<Lasts> {
    read(dir).ok().map(|book| book.lasts)
}

/// The owner chooses how long answers count. Kept answers belong to the form
/// in which they were given, so they end with it.
pub(crate) fn set_lasts(dir: &Path, lasts: Lasts, now: u64) -> Result<()> {
    edit(dir, now, |book| {
        if book.lasts != lasts {
            book.answers.clear();
        }
        book.lasts = lasts;
        Ok(())
    })
}

/// The answers of one person that count now.
pub(crate) fn kept(dir: &Path, person: &str, now: u64) -> Result<Vec<Kept>> {
    let book = read(dir)?;
    if book.answers.is_empty() {
        return Ok(Vec::new());
    }
    let apps = crate::app_install::list_installed_apps(dir)?;
    let theirs = |kept: &Kept| kept.principal_id == person && kept.stands(&apps, now);
    Ok(book.answers.into_iter().filter(theirs).collect())
}

/// Forgets one answer of this person. What a running app got from it ends in
/// the Runtime, which the caller tells next.
pub(crate) fn take_back(dir: &Path, person: &str, id: &str, now: u64) -> Result<Option<Kept>> {
    edit(dir, now, |book| {
        let at = book
            .answers
            .iter()
            .position(|kept| kept.principal_id == person && kept.id == id);
        Ok(at.map(|at| book.answers.remove(at)))
    })
}

/// "Allow after all": a no of this person becomes a yes from now on.
pub(crate) fn allow_after_all(dir: &Path, person: &str, id: &str, now: u64) -> Result<bool> {
    edit(dir, now, |book| {
        let theirs = |kept: &&mut Kept| kept.principal_id == person && kept.id == id;
        let Some(kept) = book.answers.iter_mut().find(theirs) else {
            return Ok(false);
        };
        kept.allowed = true;
        kept.answered_at = now;
        kept.used_at = now;
        Ok(true)
    })
}

/// Every permission of this Home ends, so no kept answer counts any more.
pub fn forget_all(dir: &Path) -> Result<()> {
    if read(dir).is_ok_and(|book| book.answers.is_empty()) {
        return Ok(());
    }
    edit_or_start_over(dir, |book| book.answers.clear())
}

fn note_use(dir: &Path, id: &str, now: u64) -> Result<()> {
    edit(dir, now, |book| {
        if let Some(kept) = book.answers.iter_mut().find(|kept| kept.id == id) {
            // Also after the clock was put back.
            kept.used_at = now;
        }
        Ok(())
    })
}

/// A right that a running app got from a kept yes.
struct InUse {
    token: TokenId,
    dir: PathBuf,
    id: String,
    used_at: u64,
}

/// By the run of the app.
static IN_USE: Mutex<BTreeMap<String, Vec<InUse>>> = Mutex::new(BTreeMap::new());

fn in_use() -> std::sync::MutexGuard<'static, BTreeMap<String, Vec<InUse>>> {
    IN_USE.lock().unwrap_or_else(|err| err.into_inner())
}

/// The Runtime gave this run a right because of the kept answer `id`.
pub(crate) fn given(run: &str, token: TokenId, dir: &Path, id: &str, now: u64) {
    in_use().entry(run.into()).or_default().push(InUse {
        token,
        dir: dir.into(),
        id: id.into(),
        used_at: now,
    });
    remember_use(dir, id, now);
}

/// Whether this run has the right because of the kept answer `id`, and it did
/// not end unused.
pub(crate) fn stands_on(run: &str, token: &TokenId, id: &str, now: u64) -> bool {
    let rights = in_use();
    let mut of_run = rights.get(run).into_iter().flatten();
    of_run.any(|right| right.token == *token && right.id == id && !unused(right.used_at, now))
}

pub(crate) fn run_ended(run: &str) {
    in_use().remove(run);
}

/// Whether the yes behind this right ended because nobody used it. Asked
/// before every use, so an app that runs for months keeps none by running.
pub(crate) fn ended_unused(run: &str, token: &TokenId, now: u64) -> bool {
    let rights = in_use();
    let mut of_run = rights.get(run).into_iter().flatten();
    of_run.any(|right| right.token == *token && unused(right.used_at, now))
}

/// The app used this right. Written down once a day, which is all that the
/// page and the end by itself need.
pub(crate) fn used(run: &str, token: &TokenId, now: u64) {
    let noted = {
        let mut rights = in_use();
        let mut of_run = rights.get_mut(run).into_iter().flatten();
        let right = of_run.find(|right| right.token == *token);
        right
            .filter(|right| right.used_at / DAY != now / DAY)
            .map(|right| {
                right.used_at = now;
                (right.dir.clone(), right.id.clone())
            })
    };
    if let Some((dir, id)) = noted {
        remember_use(&dir, &id, now);
    }
}

fn remember_use(dir: &Path, id: &str, now: u64) {
    let (dir, id) = (dir.to_path_buf(), id.to_owned());
    let note = move || {
        if let Err(error) = note_use(&dir, &id, now) {
            tracing::warn!(%error, "the use of a kept answer was not written down");
        }
    };
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => drop(runtime.spawn_blocking(note)),
        Err(_) => note(),
    }
}

fn empty() -> Book {
    Book {
        schema: SCHEMA.into(),
        lasts: Lasts::default(),
        answers: Vec::new(),
    }
}

#[cfg(unix)]
fn read_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("the kept answers are no plain file"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(not(unix))]
fn read_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    std::fs::symlink_metadata(path)?;
    Err(std::io::ErrorKind::Unsupported.into())
}

fn read(dir: &Path) -> Result<Book> {
    let bytes = match read_bytes(&dir.join(FILE)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(empty()),
        bytes => bytes?,
    };
    ensure!(bytes.len() <= MAX_BYTES, "too many kept answers");
    let book: Book = serde_json::from_slice(&bytes)?;
    ensure!(book.schema == SCHEMA, "unknown list of kept answers");
    ensure!(book.answers.len() <= MAX_ANSWERS, "too many kept answers");
    Ok(book)
}

static LOCKS: crate::auth_state_files::HomeMutexes = std::sync::OnceLock::new();

/// Changes the list under its locks. An error from `change` writes nothing.
/// What no longer counts is dropped on the way.
fn edit<T>(dir: &Path, now: u64, change: impl FnOnce(&mut Book) -> Result<T>) -> Result<T> {
    locked(dir, |path| {
        let mut book = read(dir).context(UNREADABLE)?;
        let before = serde_json::to_vec(&book)?;
        if let Ok(apps) = crate::app_install::list_installed_apps(dir) {
            book.answers.retain(|kept| kept.stands(&apps, now));
        }
        let done = change(&mut book)?;
        if serde_json::to_vec(&book)? != before {
            save(path, &book)?;
        }
        Ok(done)
    })
}

/// As `edit`, and a list that cannot be read is replaced. Only for a change
/// that leaves no answer.
fn edit_or_start_over(dir: &Path, change: impl FnOnce(&mut Book)) -> Result<()> {
    locked(dir, |path| {
        let mut book = read(dir).unwrap_or_else(|_| empty());
        change(&mut book);
        save(path, &book)
    })
}

fn save(path: &Path, book: &Book) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(book)?;
    ensure!(bytes.len() <= MAX_BYTES, TOO_MANY);
    crate::auth_state_files::write_secret_json_atomic(path, book)
}

fn locked<T>(dir: &Path, work: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    use crate::{auth_state_files as custody, host_lock::FileLock};
    let _guard = custody::home_mutex(&LOCKS, dir)
        .lock()
        .map_err(|_| anyhow::anyhow!("the lock of the kept answers failed"))?;
    let path = dir.join(FILE);
    let parent = path.parent().unwrap_or(dir);
    custody::ensure_regular_auth_parent(dir, parent)?;
    let lock = custody::open_regular_lock_file(&path.with_extension("json.lock"), "kept answers")?;
    let _lock = FileLock::exclusive(lock)?;
    work(&path)
}

#[cfg(all(test, unix))]
#[path = "app_answers/tests.rs"]
mod tests;
