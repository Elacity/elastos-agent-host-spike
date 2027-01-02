//! One person's photos: which there are, when they were taken, and a small
//! picture of each.
//!
//! **Where.** What Home knows about the photos stands in one list, and the
//! small pictures stand 64 to a file, in Library's own place of the person's
//! root. Both are written by the call that writes the photos themselves, so
//! they are locked with the same key. While a root has no key yet, nothing of
//! this is written; the pictures then last until Home stops.
//!
//! **When.** The files are the truth. A look at the folders finds new, changed
//! and missing photos, and [`Shelf::make`] works through what is new. A photo
//! that is deleted takes its picture along *before* the file goes, so a stop in
//! between leaves no picture without its photo. Everything here can be made
//! again; whatever cannot be read is dropped and made again.
//!
//! **Who reads.** Home gives the bytes of a photo to the photo reader, a process
//! that is shut in, and never looks into them itself.
//!
//! While Home is locked there is no list and no picture, in memory either.

use super::*;
use crate::photo_reader::{About, Reader, Shown, Want, LARGEST};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const PLACE: &str = ".AppData/LocalHost/.Runtime/Library/Photos";
const LIST: &str = "list.json";
const LIST_SCHEMA: &str = "elastos.library.photos/v1";
/// Small pictures in one file. A screen of photos is in one or two of them, and
/// the start of Home looks at 300 files more for 20,000 photos, not 20,000.
const TOGETHER: usize = 64;
/// How long new pictures wait for the disk, and the list, which is larger.
const SAVE_PICTURES: Duration = Duration::from_secs(2);
const SAVE_LIST: Duration = Duration::from_secs(20);
/// Small pictures in memory for a root without a key.
const MOST_IN_MEMORY: usize = 64 * 1024 * 1024;
/// Smaller pictures are signs and buttons. Their folder shows them.
const LEAST_SIDE: u32 = 96;
/// How long a page waits for news before it asks again.
const LONGEST_WAIT: Duration = Duration::from_secs(25);
/// The folders are looked at again when a page asks, but not more often.
const LOOK_AGAIN: Duration = Duration::from_secs(10);
/// A reader for a single photo stays this long for the next one.
const READER_STAYS: Duration = Duration::from_secs(30);
/// The most photos of one answer.
pub(crate) const MOST_AT_ONCE: usize = 500;
/// Folders in folders. The start of Home goes no deeper.
const DEEPEST: usize = 32;

const NAMES: [&str; 9] = [
    "jpg", "jpeg", "jpe", "jfif", "png", "gif", "webp", "heic", "heif",
];

fn is_photo_name(name: &str) -> bool {
    let kind = name.rsplit_once('.').map(|parts| parts.1.to_lowercase());
    kind.is_some_and(|kind| NAMES.contains(&kind.as_str()))
}

/// Why a question about photos has no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    NotFound,
    /// The photos changed since the page counted them.
    Changed,
    /// This file has no place for a turn.
    CannotTurn,
    /// The photo reader does not start on this computer.
    NoReader,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotFound => say!("server.this_photo_is_not_there_any_more"),
            Self::Changed => say!("server.your_photos_changed_home_looks_again"),
            Self::CannotTurn => say!("server.home_cannot_turn_this_kind_of_photo"),
            Self::NoReader => say!("server.home_cannot_open_photos_on_this_computer"),
        })
    }
}

impl std::error::Error for Refused {}

/// The file on the disk: how long it is and when it changed. A photo is read
/// again when one of them is new.
type Stamp = (u64, u64);
/// Names the content of a photo. Two copies share one small picture.
type Id = String;
type Jpeg = Arc<[u8]>;

#[derive(Clone, Debug, Default)]
struct Photo {
    stamp: Stamp,
    /// The clock on the wall when it was taken, and whether the camera says so.
    at: i64,
    sure: bool,
    id: Id,
    /// The Library file revision (`rev:<sha256>`) of the bytes that were read.
    revision: String,
    size: u64,
    about: About,
    /// The file of small pictures that has its picture.
    pack: Option<u32>,
    /// Home itself put the file here and its content is the same. The next look
    /// takes the new stamp as it is.
    moved: bool,
}

/// One line of the list on the disk: the place, the stamp, the time, the
/// content, what the file says about itself, and the pack.
type Row = (
    String,
    Stamp,
    (i64, bool),
    (Id, u64),
    (Shown, String, u32, u32, Option<i64>, bool),
    Option<u32>,
);

/// Counts what the reader learned since, for this kind of computer. A file that
/// could not be shown is tried again when this is another number.
const READS: u32 = 1 + if cfg!(target_os = "macos") { 1_000 } else { 0 };

#[derive(Serialize, Deserialize)]
struct List {
    schema: String,
    reads: u32,
    photos: Vec<Row>,
    #[serde(default)]
    revisions: Vec<String>,
}

/// The small pictures of one file, each with the content it belongs to.
#[derive(Default)]
struct Pack {
    number: u32,
    pictures: Vec<(Id, Jpeg)>,
    saved: bool,
}

#[derive(Default)]
struct Book {
    /// By place below the person's root, such as `Pictures/cat.jpg`.
    photos: BTreeMap<String, Photo>,
    /// The places that Photos shows and their times, newest first.
    order: Arc<Vec<(String, i64)>>,
    /// Changes with `order`, and counts the pictures made.
    version: u64,
    made: u64,
    /// Whom to read next: first what a person looks at, then from the end.
    wanted: Vec<String>,
    queue: Vec<String>,
    /// The pack that still grows, and those that no disk keeps.
    open: Pack,
    in_memory: BTreeMap<u32, Arc<Vec<(Id, Jpeg)>>>,
    next_pack: u32,
    list_changed: bool,
    looked: Option<Instant>,
}

pub(crate) struct Shelf {
    data_dir: PathBuf,
    principal: String,
    root: String,
    /// Whether the root has a key, so that anything may be written.
    keeps: AtomicBool,
    book: Mutex<Book>,
    /// Held while files move or the folders are looked at.
    tree: Arc<tokio::sync::Mutex<()>>,
    news: tokio::sync::watch::Sender<(u64, u64)>,
    making: AtomicBool,
    again: AtomicBool,
    call: tokio::sync::Notify,
    /// Home is locked, or the shelf was put away. Nothing more is written.
    over: AtomicBool,
    no_reader: AtomicBool,
    no_heic: AtomicBool,
}

type Shelves = Mutex<HashMap<(PathBuf, String), Arc<Shelf>>>;
static SHELVES: std::sync::LazyLock<Shelves> = std::sync::LazyLock::new(Default::default);

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Home is locked: every list and picture in memory goes, and the reader that
/// had the last photo.
pub(crate) fn forget(data_dir: &Path) {
    if let Ok(mut desk) = DESK.try_lock() {
        *desk = None;
    }
    let home = crate::auth_state_files::home_key(data_dir);
    locked(&SHELVES).retain(|(of, _), shelf| {
        let gone = *of == home;
        if gone {
            shelf.put_away();
        }
        !gone
    });
}

fn known(data_dir: &Path, principal: &str) -> Option<Arc<Shelf>> {
    let home = crate::auth_state_files::home_key(data_dir);
    locked(&SHELVES)
        .get(&(home, principal.to_string()))
        .cloned()
}

#[cfg(test)]
pub(crate) fn is_known_for_test(data_dir: &Path, principal: &str) -> bool {
    known(data_dir, principal).is_some()
}

fn refuse_a_locked_home(data_dir: &Path, principal: &str) -> anyhow::Result<bool> {
    let context = LibraryContext::existing(data_dir, principal)?;
    let has_key = context.protection_key_id(data_dir)?.is_some();
    if has_key && crate::auth::reads::archive_key_state(data_dir)?.locked {
        return Err(crate::home_key_custody::HomeLockedError.into());
    }
    Ok(has_key)
}

/// The shelf of this person, read from the disk the first time.
fn open(data_dir: &Path, principal: &str) -> anyhow::Result<Arc<Shelf>> {
    if let Some(shelf) = known(data_dir, principal) {
        return Ok(shelf);
    }
    let keeps = refuse_a_locked_home(data_dir, principal)?;
    let context = LibraryContext::existing(data_dir, principal)?;
    let shelf = Shelf {
        data_dir: data_dir.to_path_buf(),
        principal: principal.to_string(),
        root: context.root().to_string(),
        keeps: AtomicBool::new(keeps),
        book: Mutex::default(),
        tree: Arc::default(),
        news: tokio::sync::watch::Sender::new((0, 0)),
        making: AtomicBool::new(false),
        again: AtomicBool::new(false),
        call: tokio::sync::Notify::new(),
        over: AtomicBool::new(false),
        no_reader: AtomicBool::new(false),
        no_heic: AtomicBool::new(!cfg!(target_os = "macos")),
    };
    // A page may still know the version of an earlier run.
    let start = SystemTime::now().duration_since(UNIX_EPOCH);
    locked(&shelf.book).version = start.map_or(1, |start| start.as_millis() as u64);
    shelf.load(&context);
    shelf.tell();
    let home = crate::auth_state_files::home_key(data_dir);
    let key = (home, principal.to_string());
    let shelf = locked(&SHELVES)
        .entry(key)
        .or_insert_with(|| Arc::new(shelf))
        .clone();
    // Home may have been locked meanwhile.
    if let Err(error) = refuse_a_locked_home(data_dir, principal) {
        forget(data_dir);
        return Err(error);
    }
    Ok(shelf)
}

// -- the disk ---------------------------------------------------------------

/// Packs as they lie in their file: for each picture the content it belongs
/// to, its length, and the picture.
fn write_pack(pictures: &[(Id, Jpeg)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (id, picture) in pictures {
        bytes.extend_from_slice(id.as_bytes());
        bytes.extend((picture.len() as u32).to_be_bytes());
        bytes.extend_from_slice(picture);
    }
    bytes
}

const ID_LENGTH: usize = 32;

fn read_pack(mut bytes: &[u8]) -> Option<Vec<(Id, Jpeg)>> {
    let mut pictures = Vec::with_capacity(TOGETHER);
    while !bytes.is_empty() {
        let id = std::str::from_utf8(bytes.get(..ID_LENGTH)?).ok()?;
        let length = bytes.get(ID_LENGTH..ID_LENGTH + 4)?.try_into().ok()?;
        let end = ID_LENGTH + 4 + u32::from_be_bytes(length) as usize;
        pictures.push((id.to_string(), bytes.get(ID_LENGTH + 4..end)?.into()));
        bytes = &bytes[end..];
    }
    Some(pictures)
}

mod stored;

// -- which photos there are -------------------------------------------------

impl Photo {
    fn in_trash(place: &str) -> bool {
        place.starts_with(".Trash/")
    }

    /// Whether Photos shows it.
    fn listed(&self, place: &str) -> bool {
        let about = &self.about;
        let a_sign = about.width > 0 && about.width.min(about.height) < LEAST_SIDE;
        !Self::in_trash(place) && !a_sign
    }

    fn waits(&self) -> bool {
        let shown = matches!(self.about.shown, Shown::Whole | Shown::Part);
        self.about.shown == Shown::Waiting || (shown && self.pack.is_none())
    }

    /// An older list did not keep the revision of what was read, and one more
    /// look at the same bytes brings it. What was never read has none: it is too
    /// large or cannot be opened, and each look would try the whole file again.
    fn lacks_its_revision(&self) -> bool {
        self.revision.is_empty() && !self.id.is_empty() && !self.waits()
    }
}

/// The clock on the wall at a time that the disk counts from 1970.
fn wall_clock(seconds: u64) -> i64 {
    let time = i64::try_from(seconds).unwrap_or(0);
    // SAFETY: both pointers are valid for the call, which only writes `parts`.
    let parts = unsafe {
        let mut parts: libc::tm = std::mem::zeroed();
        libc::localtime_r(&time, &mut parts);
        parts
    };
    time + parts.tm_gmtoff
}

impl Shelf {
    fn settle_order(&self, book: &mut Book) {
        let mut order: Vec<(&String, i64)> = book
            .photos
            .iter()
            .filter(|(place, photo)| photo.listed(place))
            .map(|(place, photo)| (place, photo.at))
            .collect();
        order.sort_by(|one, other| other.1.cmp(&one.1).then_with(|| other.0.cmp(one.0)));
        let same = order.len() == book.order.len()
            && order
                .iter()
                .zip(book.order.iter())
                .all(|(new, old)| (new.0, new.1) == (&old.0, old.1));
        if !same {
            let order = order
                .into_iter()
                .map(|one| (one.0.clone(), one.1))
                .collect();
            book.order = Arc::new(order);
            book.version += 1;
        }
    }

    /// Looks at the folders: what is new, what changed, what is gone.
    fn look_at_folders(&self) -> anyhow::Result<()> {
        let mut found = BTreeMap::new();
        let mut unread = Vec::new();
        let root = library_target_from_root(&self.data_dir, &self.root, &self.root)?;
        if object_kind(&self.data_dir, &root)?.is_some() {
            self.walk(&root, 0, &mut found, &mut unread)?;
        }
        let mut book = locked(&self.book);
        let kept = |place: &str| {
            unread
                .iter()
                .any(|folder: &String| place.starts_with(folder))
        };
        let missing: Vec<String> = book
            .photos
            .keys()
            .filter(|place| !found.contains_key(*place) && !kept(place))
            .cloned()
            .collect();
        let mut gone: Vec<(Id, Option<u32>)> = Vec::new();
        for place in missing {
            if let Some(photo) = book.photos.remove(&place) {
                gone.push((photo.id, photo.pack));
                book.list_changed = true;
            }
        }
        for (place, stamp) in found {
            let name = place.rsplit('/').next().unwrap_or_default();
            let guess = elastos_photo::time_in_name(name).unwrap_or_else(|| wall_clock(stamp.1));
            let new = Photo {
                stamp,
                at: guess,
                ..Photo::default()
            };
            match book.photos.get_mut(&place) {
                Some(photo) if photo.stamp == stamp => photo.moved = false,
                Some(photo) if photo.moved => {
                    (photo.stamp, photo.moved) = (stamp, false);
                    book.list_changed = true;
                }
                Some(photo) => {
                    let old = std::mem::replace(photo, new);
                    gone.push((old.id, old.pack));
                    book.list_changed = true;
                }
                None => {
                    book.photos.insert(place, new);
                    book.list_changed = true;
                }
            }
        }
        self.drop_pictures(&mut book, gone)?;
        let mut queue: Vec<(bool, i64, String)> = book
            .photos
            .iter()
            .filter(|(_, photo)| photo.waits())
            .map(|(place, photo)| (!Photo::in_trash(place), photo.at, place.clone()))
            .collect();
        queue.sort();
        book.queue = queue.into_iter().map(|one| one.2).collect();
        book.looked = Some(Instant::now());
        Ok(())
    }

    fn walk(
        &self,
        folder: &LibraryTarget,
        depth: usize,
        found: &mut BTreeMap<String, Stamp>,
        unread: &mut Vec<String>,
    ) -> anyhow::Result<()> {
        for entry in held(&self.data_dir, &folder.path)?.entries()? {
            let Some(name) = entry.name.to_str() else {
                continue;
            };
            // Hidden files stay hidden. Trash is looked at for its pictures.
            if name.starts_with('.') && !(depth == 0 && name == ".Trash") {
                continue;
            }
            let below = LibraryTarget {
                localhost_root: self.root.clone(),
                uri: format!("{}/{name}", folder.uri),
                path: folder.path.join(name),
            };
            if crate::provider_resource::in_agent_signing_custody(&below.uri)
                || crate::app_data::in_an_apps_folder(&below.uri, &below.path)
            {
                continue;
            }
            let place = below.uri[self.root.len() + 1..].to_string();
            match entry.kind {
                NameKind::Folder if depth < DEEPEST => {
                    let read = self.walk(&below, depth + 1, found, unread);
                    if read.is_err() {
                        unread.push(format!("{place}/"));
                    }
                }
                NameKind::File if is_photo_name(name) => {
                    found.insert(place, (entry.size, entry.modified.unwrap_or(0)));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Takes the pictures of these photos away, unless another photo has the
    /// same content.
    fn drop_pictures(&self, book: &mut Book, gone: Vec<(Id, Option<u32>)>) -> anyhow::Result<()> {
        let mut by_pack: BTreeMap<u32, BTreeSet<Id>> = BTreeMap::new();
        for (id, pack) in gone {
            if let Some(pack) = pack {
                by_pack.entry(pack).or_default().insert(id);
            }
        }
        if by_pack.is_empty() {
            return Ok(());
        }
        let still: BTreeSet<&Id> = book.photos.values().map(|photo| &photo.id).collect();
        for ids in by_pack.values_mut() {
            ids.retain(|id| !still.contains(id));
        }
        by_pack.retain(|_, ids| !ids.is_empty());
        let context = LibraryContext::existing(&self.data_dir, &self.principal)?;
        for (number, ids) in by_pack {
            let file = format!("{number}.pack");
            if book.open.number == number && !book.open.pictures.is_empty() {
                book.open.pictures.retain(|(id, _)| !ids.contains(id));
                match book.open.pictures.is_empty() {
                    true => self.remove(&file)?,
                    false if self.keeps.load(Ordering::Acquire) => {
                        self.write(&context, &file, &write_pack(&book.open.pictures))?;
                        book.open.saved = true;
                    }
                    false => {}
                }
                continue;
            }
            let left = |pack: &[(Id, Jpeg)]| -> Vec<(Id, Jpeg)> {
                pack.iter()
                    .filter(|(id, _)| !ids.contains(id))
                    .cloned()
                    .collect()
            };
            if let Some(pack) = book.in_memory.remove(&number) {
                let left = left(&pack);
                if !left.is_empty() {
                    book.in_memory.insert(number, Arc::new(left));
                }
                continue;
            }
            // A pack that cannot be read goes whole. Its photos are read again.
            let left = self.pack(&context, book, number).map(|pack| left(&pack));
            match left {
                Ok(left) if !left.is_empty() => self.write(&context, &file, &write_pack(&left))?,
                other => {
                    self.remove(&file)?;
                    if other.is_err() {
                        self.read_pack_again(book, number);
                    }
                }
            }
        }
        Ok(())
    }

    fn read_pack_again(&self, book: &mut Book, number: u32) {
        let photos = book
            .photos
            .iter_mut()
            .filter(|one| one.1.pack == Some(number));
        let mut again = Vec::new();
        for (place, photo) in photos {
            photo.pack = None;
            again.push(place.clone());
        }
        book.queue.extend(again);
        book.list_changed = true;
    }

    // -- making the pictures ------------------------------------------------

    /// Something may be new. Whoever makes pictures already looks once more.
    fn wake(self: &Arc<Self>) {
        self.again.store(true, Ordering::Release);
        if self.over.load(Ordering::Acquire) || self.making.swap(true, Ordering::AcqRel) {
            self.call.notify_one();
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            self.making.store(false, Ordering::Release);
            return;
        };
        let shelf = self.clone();
        runtime.spawn(async move {
            loop {
                if let Err(error) = shelf.make().await {
                    if !shelf.over.load(Ordering::Acquire) {
                        tracing::warn!(error = %format!("{error:#}"), "photos wait for their pictures");
                    }
                    shelf.again.store(false, Ordering::Release);
                }
                shelf.making.store(false, Ordering::Release);
                // Between the last look and the line above somebody may have
                // called, and found a maker at work.
                let called = shelf.again.load(Ordering::Acquire);
                if !called || shelf.making.swap(true, Ordering::AcqRel) {
                    return;
                }
            }
        });
    }

    async fn blocking<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(&Self) -> anyhow::Result<T> + Send + 'static,
    ) -> anyhow::Result<T> {
        let shelf = self.clone();
        tokio::task::spawn_blocking(move || work(&shelf)).await?
    }

    async fn look_once(self: &Arc<Self>) -> anyhow::Result<()> {
        self.again.store(false, Ordering::Release);
        let _tree = self.tree.clone().lock_owned().await;
        self.blocking(|shelf| {
            shelf.look_at_folders()?;
            shelf.save(false)
        })
        .await
    }

    async fn make(self: &Arc<Self>) -> anyhow::Result<()> {
        let mut reader = None;
        let (mut pictures, mut list) = (Instant::now(), Instant::now());
        loop {
            anyhow::ensure!(!self.over.load(Ordering::Acquire), "Home is locked");
            if self.again.load(Ordering::Acquire) {
                self.look_once().await?;
            }
            let Some(place) = self.next() else {
                self.blocking(|shelf| shelf.save(false)).await?;
                // The list is long. Somebody who brings in photos one by one
                // does not have it written for each of them.
                let left = SAVE_LIST.saturating_sub(list.elapsed());
                match tokio::time::timeout(left, self.call.notified()).await {
                    Ok(()) => continue,
                    Err(_) => return self.blocking(|shelf| shelf.save(true)).await,
                }
            };
            self.make_one(&mut reader, place).await?;
            let full = locked(&self.book).open.pictures.len() >= TOGETHER;
            if full || pictures.elapsed() >= SAVE_PICTURES {
                let with_list = list.elapsed() >= SAVE_LIST;
                self.blocking(move |shelf| shelf.save(with_list)).await?;
                pictures = Instant::now();
                if with_list {
                    list = Instant::now();
                }
            }
        }
    }

    fn next(&self) -> Option<String> {
        let mut book = locked(&self.book);
        loop {
            let place = book.wanted.pop().or_else(|| book.queue.pop())?;
            if book.photos.get(&place).is_some_and(Photo::waits) {
                return Some(place);
            }
        }
    }

    /// Reads one photo. An error stops the work; a photo that cannot be shown
    /// is no error.
    async fn make_one(
        self: &Arc<Self>,
        reader: &mut Option<Reader>,
        place: String,
    ) -> anyhow::Result<()> {
        let at = place.clone();
        let read = self.blocking(move |shelf| shelf.bytes_of(&at)).await?;
        let (photo, bytes) = match read {
            Found::Gone => return Ok(()),
            Found::Unshown(photo, shown) => {
                let about = About {
                    shown,
                    ..About::default()
                };
                self.record(&place, photo, about, Vec::new());
                return Ok(());
            }
            Found::Bytes(photo, bytes) => (photo, bytes),
        };
        if self.share(&place, &photo) {
            return Ok(());
        }
        if reader.is_none() {
            let started = Reader::start().await;
            self.no_reader.store(started.is_err(), Ordering::Release);
            let started = started.context("the photo reader does not start")?;
            self.no_heic.store(!started.draws_heic, Ordering::Release);
            *reader = Some(started);
        }
        let working = reader.as_mut().context("no photo reader")?;
        let (about, picture) = match working.read(Want::Small, &bytes).await {
            Ok(answer) => answer,
            Err(error) => {
                // This photo ended the reader. The next one gets a new reader.
                tracing::warn!(%error, "a photo could not be read");
                *reader = None;
                let about = About {
                    shown: Shown::Damaged,
                    ..About::default()
                };
                (about, Vec::new())
            }
        };
        self.record(&place, photo, about, picture);
        Ok(())
    }

    /// The bytes of a photo as the person has them.
    fn bytes_of(&self, place: &str) -> anyhow::Result<Found> {
        let Some(mut photo) = locked(&self.book).photos.get(place).cloned() else {
            return Ok(Found::Gone);
        };
        // The file on the disk is packed as text: a third longer, and a head.
        if photo.stamp.0 > (LARGEST / 3 * 4 + 64 * 1024) as u64 {
            return Ok(Found::Unshown(photo, Shown::TooLarge));
        }
        let context = LibraryContext::existing(&self.data_dir, &self.principal)?;
        let uri = format!("{}/{place}", self.root);
        let target = library_target_from_root(&self.data_dir, &self.root, &uri)?;
        let bytes = match read_library_file_bytes_in_context(&self.data_dir, &context, &target) {
            Ok(bytes) => bytes,
            Err(error) if error.is::<crate::home_key_custody::HomeLockedError>() => {
                return Err(error)
            }
            Err(error) => {
                let missing = object_kind(&self.data_dir, &target)?.is_none();
                if missing {
                    return Ok(Found::Gone);
                }
                tracing::warn!(error = %format!("{error:#}"), "a photo cannot be opened");
                return Ok(Found::Unshown(photo, Shown::Damaged));
            }
        };
        let digest = hex::encode(Sha256::digest(&bytes));
        photo.size = bytes.len() as u64;
        photo.id = digest[..ID_LENGTH].to_string();
        photo.revision = format!("rev:{digest}");
        Ok(match bytes.len() > LARGEST {
            true => Found::Unshown(photo, Shown::TooLarge),
            false => Found::Bytes(photo, bytes),
        })
    }

    /// Another photo with the same content is read already, such as the one that
    /// this is a copy of.
    fn share(&self, place: &str, photo: &Photo) -> bool {
        let mut book = locked(&self.book);
        let mut others = book.photos.values();
        let same = others.find(|other| other.id == photo.id && other.about.shown != Shown::Waiting);
        let Some(same) = same.filter(|same| !same.waits()).cloned() else {
            return false;
        };
        let Some(mine) = book.photos.get_mut(place) else {
            return true;
        };
        if mine.stamp == photo.stamp {
            *mine = Photo {
                stamp: mine.stamp,
                ..same
            };
            book.made += 1;
            book.list_changed = true;
        }
        true
    }

    fn record(&self, place: &str, read: Photo, about: About, picture: Vec<u8>) {
        let mut book = locked(&self.book);
        // The file may have gone or changed while it was read.
        let there = book.photos.get(place).map(|photo| photo.stamp);
        if there != Some(read.stamp) || self.over.load(Ordering::Acquire) {
            return;
        }
        let mut photo = read;
        // A camera that never was given the time says 1970 or 1980.
        let since = 20 * 365 * 86_400;
        let until = wall_clock(now_ts()) + 86_400;
        if let Some(taken) = about.taken.filter(|taken| (since..until).contains(taken)) {
            (photo.at, photo.sure) = (taken, true);
        }
        photo.about = about;
        photo.pack = None;
        if !picture.is_empty() {
            // A pack that was filled up elsewhere is not opened again.
            if book.open.pictures.is_empty() {
                book.open.number = book.next_pack;
                book.next_pack += 1;
            }
            let number = book.open.number;
            photo.pack = Some(number);
            book.open.pictures.push((photo.id.clone(), picture.into()));
            book.open.saved = false;
        }
        book.photos.insert(place.to_string(), photo);
        book.made += 1;
        book.list_changed = true;
    }
}

enum Found {
    Gone,
    Unshown(Photo, Shown),
    Bytes(Photo, Vec<u8>),
}

// -- what a page asks -------------------------------------------------------

/// One small picture for each photo that was asked for, when there is one.
pub(crate) type Pictures = Vec<Option<Jpeg>>;

impl Shelf {
    fn row(&self, place: &str, photo: &Photo) -> Value {
        let mut row = json!({
            "id": format!("{}/{place}", self.root),
            "name": place.rsplit('/').next().unwrap_or_default(),
            // Another content has another mark, so a page knows an old picture.
            "mark": photo.id.get(..12).unwrap_or_default(),
            "at": photo.at,
            "sure": photo.sure,
            "shown": if photo.waits() { Shown::Waiting } else { photo.about.shown },
            "media_type": photo.about.media_type,
            "width": photo.about.width,
            "height": photo.about.height,
            "size": photo.size,
            "can_turn": photo.about.can_turn && !Photo::in_trash(place),
        });
        if !photo.revision.is_empty() {
            row["revision"] = json!(photo.revision);
        }
        row
    }

    /// How many photos there are in each month, and how far Home is.
    fn sums(&self) -> Value {
        // What was told, and not what is on its way: a page waits for the next.
        let (version, made) = *self.news.borrow();
        let book = locked(&self.book);
        let mut months: Vec<(String, usize)> = Vec::new();
        for (_, at) in book.order.iter() {
            let (year, month) = elastos_photo::month_of(*at);
            let month = format!("{year:04}-{month:02}");
            match months.last_mut() {
                Some((last, count)) if *last == month => *count += 1,
                _ => months.push((month, 1)),
            }
        }
        let waiting = |one: &&(String, i64)| book.photos.get(&one.0).is_some_and(Photo::waits);
        json!({
            "at": version,
            "made": made,
            "total": book.order.len(),
            "waiting": book.order.iter().filter(waiting).count(),
            "looked": book.looked.is_some(),
            "can_draw": !self.no_reader.load(Ordering::Acquire),
            // A page that knows this asks an iPhone for photos that can be drawn.
            "heic": !self.no_heic.load(Ordering::Acquire),
            "months": months,
        })
    }

    /// The small pictures at these places. A pack that cannot be read is made
    /// again.
    fn pictures_and_rows(&self, places: &[String]) -> anyhow::Result<(Vec<Value>, Pictures)> {
        let context = LibraryContext::existing(&self.data_dir, &self.principal)?;
        let mut book = locked(&self.book);
        let mut packs: BTreeMap<u32, HashMap<Id, Jpeg>> = BTreeMap::new();
        let numbers: BTreeSet<u32> = places
            .iter()
            .filter_map(|place| book.photos.get(place)?.pack)
            .collect();
        for number in numbers {
            match self.pack(&context, &book, number) {
                Ok(pack) => {
                    packs.insert(number, pack.iter().cloned().collect());
                }
                Err(error) if error.is::<crate::home_key_custody::HomeLockedError>() => {
                    return Err(error)
                }
                Err(error) => {
                    tracing::warn!(error = %format!("{error:#}"), "small pictures are made again");
                    let _ = self.remove(&format!("{number}.pack"));
                    self.read_pack_again(&mut book, number);
                }
            }
        }
        let mut pictures = Vec::with_capacity(places.len());
        let mut wanted = Vec::new();
        for place in places {
            let picture = book.photos.get(place).and_then(|photo| {
                let picture = packs.get(&photo.pack?)?.get(&photo.id)?;
                Some(picture.clone())
            });
            if picture.is_none() {
                let photo = book.photos.get_mut(place);
                if let Some(photo) = photo.filter(|photo| photo.pack.is_some() || photo.waits()) {
                    photo.pack = None;
                    wanted.push(place.clone());
                }
            }
            pictures.push(picture);
        }
        // What a person looks at comes first, from the top.
        wanted.reverse();
        book.wanted.extend(wanted);
        let excess = book.wanted.len().saturating_sub(4 * MOST_AT_ONCE);
        book.wanted.drain(..excess);
        // Pair the picture with the revision under the same book lock.
        let row = |place: &String| match book.photos.get(place) {
            Some(photo) => self.row(place, photo),
            None => json!({ "id": format!("{}/{place}", self.root), "shown": Shown::Damaged }),
        };
        Ok((places.iter().map(row).collect(), pictures))
    }

    fn place_of(&self, uri: &str) -> Option<String> {
        let place = uri.strip_prefix(&self.root)?.strip_prefix('/')?;
        let known = locked(&self.book).photos.contains_key(place);
        known.then(|| place.to_string())
    }
}

async fn open_async(data_dir: &Path, principal: &str) -> anyhow::Result<Arc<Shelf>> {
    if let Some(shelf) = known(data_dir, principal) {
        return Ok(shelf);
    }
    let (data_dir, principal) = (data_dir.to_path_buf(), principal.to_string());
    tokio::task::spawn_blocking(move || open(&data_dir, &principal)).await?
}

/// The shelf for these photos. A page may name one that came a moment ago, so
/// Home looks at the folders again for one that it does not know.
async fn open_for(data_dir: &Path, principal: &str, uris: &[String]) -> anyhow::Result<Arc<Shelf>> {
    let shelf = open_async(data_dir, principal).await?;
    let new = |uri: &String| uri.starts_with(&shelf.root) && shelf.place_of(uri).is_none();
    let looked = locked(&shelf.book).looked.is_some();
    if !looked || uris.iter().any(new) {
        shelf.look_once().await?;
    }
    Ok(shelf)
}

/// Which months have photos. With `since`, a version and a count that a page
/// knows, the answer waits for something new.
pub(crate) async fn months(
    data_dir: &Path,
    principal: &str,
    since: Option<(u64, u64)>,
) -> anyhow::Result<Value> {
    let shelf = open_async(data_dir, principal).await?;
    let looked = locked(&shelf.book).looked;
    if looked.is_none_or(|looked| looked.elapsed() > LOOK_AGAIN) {
        // The first look is worth waiting for: without it there is nothing.
        if looked.is_none() {
            shelf.look_once().await?;
        }
        shelf.wake();
    }
    if let Some(since) = since {
        let mut news = shelf.news.subscribe();
        let new = news.wait_for(|now| *now != since);
        let _ = tokio::time::timeout(LONGEST_WAIT, new).await;
        anyhow::ensure!(
            !shelf.over.load(Ordering::Acquire),
            crate::home_key_custody::HomeLockedError
        );
    }
    let sums = shelf.clone();
    Ok(tokio::task::spawn_blocking(move || sums.sums()).await?)
}

/// A part of the photos in their order, with the small pictures that are there.
pub(crate) async fn part(
    data_dir: &Path,
    principal: &str,
    at: Option<u64>,
    from: usize,
    most: usize,
) -> anyhow::Result<(Value, Pictures)> {
    let shelf = open_async(data_dir, principal).await?;
    let working = shelf.clone();
    let answer = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let (places, version, total) = {
            let book = locked(&working.book);
            if at.is_some_and(|at| at != book.version) {
                return Err(Refused::Changed.into());
            }
            let places = book.order.iter().skip(from).take(most.min(MOST_AT_ONCE));
            let places: Vec<String> = places.map(|one| one.0.clone()).collect();
            (places, book.version, book.order.len())
        };
        let (rows, pictures) = working.rows(&places)?;
        let part = json!({"at": version, "from": from, "total": total, "photos": rows});
        Ok((part, pictures))
    })
    .await??;
    shelf.wake_for(&answer.1);
    Ok(answer)
}

/// The same for photos that a page names itself, such as those of one folder.
pub(crate) async fn named(
    data_dir: &Path,
    principal: &str,
    uris: Vec<String>,
) -> anyhow::Result<(Value, Pictures)> {
    let shelf = open_for(data_dir, principal, &uris).await?;
    let working = shelf.clone();
    let answer = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let uris = uris.iter().take(MOST_AT_ONCE);
        let places: Vec<String> = uris.filter_map(|uri| working.place_of(uri)).collect();
        let (rows, pictures) = working.rows(&places)?;
        Ok((json!({ "photos": rows }), pictures))
    })
    .await??;
    shelf.wake_for(&answer.1);
    Ok(answer)
}

impl Shelf {
    fn rows(&self, places: &[String]) -> anyhow::Result<(Vec<Value>, Pictures)> {
        let missing_rev: Vec<String> = {
            let book = locked(&self.book);
            places
                .iter()
                .filter(|place| {
                    let photo = book.photos.get(place.as_str());
                    photo.is_some_and(Photo::lacks_its_revision)
                })
                .cloned()
                .collect()
        };
        if !missing_rev.is_empty() {
            if let Ok(context) = LibraryContext::existing(&self.data_dir, &self.principal) {
                for place in missing_rev {
                    let uri = format!("{}/{place}", self.root);
                    let Ok(target) = library_target_from_root(&self.data_dir, &self.root, &uri)
                    else {
                        continue;
                    };
                    if let Ok(bytes) =
                        read_library_file_bytes_in_context(&self.data_dir, &context, &target)
                    {
                        let digest = hex::encode(Sha256::digest(&bytes));
                        let mut book = locked(&self.book);
                        if let Some(photo) = book.photos.get_mut(&place) {
                            if photo.revision.is_empty() && photo.id == digest[..ID_LENGTH] {
                                photo.revision = format!("rev:{digest}");
                                book.list_changed = true;
                            }
                        }
                    }
                }
            }
        }
        self.pictures_and_rows(places)
    }

    fn wake_for(self: &Arc<Self>, pictures: &Pictures) {
        if pictures.iter().any(Option::is_none) && !locked(&self.book).wanted.is_empty() {
            self.wake();
        }
    }
}

/// Where a photo stands in the order, for a page that opens at it, and which
/// version of the order that is.
pub(crate) async fn place_in_order(
    data_dir: &Path,
    principal: &str,
    uri: &str,
) -> anyhow::Result<(u64, Option<usize>)> {
    let shelf = open_async(data_dir, principal).await?;
    let place = shelf.place_of(uri).ok_or(Refused::NotFound)?;
    let (at, order) = {
        let book = locked(&shelf.book);
        (book.version, book.order.clone())
    };
    Ok((at, order.iter().position(|other| other.0 == place)))
}

/// The reader for single photos, and when it was used last.
static DESK: tokio::sync::Mutex<Option<(Reader, Instant)>> = tokio::sync::Mutex::const_new(None);

async fn read_now(want: Want, bytes: &[u8]) -> anyhow::Result<(About, Vec<u8>)> {
    let new = async || {
        Reader::start().await.map_err(|error| {
            tracing::warn!(%error, "the photo reader does not start");
            Refused::NoReader
        })
    };
    let mut desk = DESK.lock().await;
    let kept = desk.take().map(|kept| kept.0);
    let waited = kept.is_some();
    let mut reader = match kept {
        Some(reader) => reader,
        None => new().await?,
    };
    let mut answer = reader.read(want, bytes).await;
    if waited && answer.is_err() {
        // It may have ended while it waited for this photo.
        reader = new().await?;
        answer = reader.read(want, bytes).await;
    }
    if answer.is_ok() {
        *desk = Some((reader, Instant::now()));
        tokio::spawn(async {
            tokio::time::sleep(READER_STAYS).await;
            let mut desk = DESK.lock().await;
            if desk
                .as_ref()
                .is_some_and(|desk| desk.1.elapsed() >= READER_STAYS)
            {
                *desk = None;
            }
        });
    }
    answer
}

async fn whole(
    data_dir: &Path,
    principal: &str,
    uri: &str,
) -> anyhow::Result<(Arc<Shelf>, String, Vec<u8>)> {
    let shelf = open_for(data_dir, principal, &[uri.to_string()]).await?;
    let place = shelf.place_of(uri).ok_or(Refused::NotFound)?;
    let at = place.clone();
    let read = move |shelf: &Shelf| {
        let context = LibraryContext::existing(&shelf.data_dir, &shelf.principal)?;
        let uri = format!("{}/{at}", shelf.root);
        let target = library_target_from_root(&shelf.data_dir, &shelf.root, &uri)?;
        read_library_file_bytes_in_context(&shelf.data_dir, &context, &target)
    };
    let bytes = shelf.blocking(read).await?;
    Ok((shelf, place, bytes))
}

/// The photo for a whole window. What a browser can draw goes as it is; an
/// iPhone's photo goes as a JPEG where this computer can read it.
pub(crate) async fn large(
    data_dir: &Path,
    principal: &str,
    uri: &str,
) -> anyhow::Result<(String, Vec<u8>)> {
    let (_, _, bytes) = whole(data_dir, principal, uri).await?;
    let kind = elastos_photo::Kind::of(&bytes);
    if kind == Some(elastos_photo::Kind::Heic) && bytes.len() <= LARGEST {
        if let Ok((_, large)) = read_now(Want::Large, &bytes).await {
            if !large.is_empty() {
                return Ok(("image/jpeg".to_string(), large));
            }
        }
    }
    let kind = kind.map_or("application/octet-stream", elastos_photo::Kind::media_type);
    Ok((kind.to_string(), bytes))
}

/// Turns a photo to the right. The file stays the same but for the note that
/// says which way up it stands, and Library saves it as any other change.
pub(crate) async fn turn(
    data_dir: &Path,
    principal: &str,
    uri: &str,
    quarters: u8,
) -> anyhow::Result<Value> {
    let (shelf, place, bytes) = whole(data_dir, principal, uri).await?;
    if Photo::in_trash(&place) || bytes.len() > LARGEST {
        return Err(Refused::CannotTurn.into());
    }
    let (_, new) = read_now(Want::Turned(quarters), &bytes).await?;
    if new.is_empty() {
        return Err(Refused::CannotTurn.into());
    }
    let (about, picture) = read_now(Want::Small, &new).await?;
    let _tree = shelf.tree.clone().lock_owned().await;
    shelf
        .blocking(move |shelf| {
            let context = LibraryContext::existing(&shelf.data_dir, &shelf.principal)?;
            context.guard_mutation()?;
            let uri = format!("{}/{place}", shelf.root);
            let was = format!("rev:{}", hex::encode(Sha256::digest(&bytes)));
            let dir = &shelf.data_dir;
            write_library_file_bytes_in_context(
                dir,
                &context,
                &uri,
                None,
                Some(&was),
                false,
                &new,
            )?;
            // Its stamp is new, and Home knows what is in it.
            let target = library_target_from_root(dir, &shelf.root, &uri)?;
            let file = object_metadata(dir, &target.path)?;
            let stamp = (
                file.len(),
                system_time_secs(file.modified().ok()).unwrap_or(0),
            );
            let gone = {
                let mut book = locked(&shelf.book);
                let Some(photo) = book.photos.get_mut(&place) else {
                    return Err(Refused::NotFound.into());
                };
                photo.stamp = stamp;
                (photo.id.clone(), photo.pack)
            };
            let mut read = locked(&shelf.book)
                .photos
                .get(&place)
                .cloned()
                .unwrap_or_default();
            let digest = hex::encode(Sha256::digest(&new));
            read.size = new.len() as u64;
            read.id = digest[..ID_LENGTH].to_string();
            read.revision = format!("rev:{digest}");
            shelf.record(&place, read, about, picture);
            shelf.drop_pictures(&mut locked(&shelf.book), vec![gone])?;
            shelf.save(true)?;
            let book = locked(&shelf.book);
            let photo = book.photos.get(&place).ok_or(Refused::NotFound)?;
            Ok(shelf.row(&place, photo))
        })
        .await
}

// -- what Library does with files -------------------------------------------

/// What an operation of Library means for the small pictures.
enum Step {
    Nothing,
    /// New or changed content. The place of a single file is known.
    News(Option<String>),
    Moves(String),
    Goes(Vec<String>),
}

/// Follows one operation of Library, from before its first change to its end.
pub(super) struct Following {
    shelf: Option<Arc<Shelf>>,
    step: Step,
    _tree: Option<tokio::sync::OwnedMutexGuard<()>>,
}

/// The end of an operation that went to the file helper.
pub(super) async fn end(following: Option<Following>, answer: &Result<Value, ProviderError>) {
    if let Some(following) = following {
        let done = answer
            .as_ref()
            .ok()
            .filter(|answer| answer["status"] == "ok");
        following.end(done.map(|answer| &answer["data"])).await;
    }
}

impl Following {
    /// The same for a request that is still on its way to the file helper. A
    /// file that is saved may be large, so its request is not unpacked here.
    pub(super) async fn asked(data_dir: &Path, request: &Value) -> Option<Self> {
        let named = |name: &str| request[name].as_str().map(str::to_string);
        match request["op"].as_str()? {
            "write" => {
                let shelf = known(data_dir, &named("principal_id")?)?;
                Some(Self {
                    shelf: Some(shelf),
                    step: Step::News(named("uri")),
                    _tree: None,
                })
            }
            "copy"
            | "extract_archive"
            | "archive_extract_entries"
            | "rename"
            | "move"
            | "trash"
            | "restore"
            | "delete_permanently"
            | "empty_trash" => {
                let request = ObjectProviderRequest::deserialize(request).ok()?;
                Some(Self::begin(data_dir, &request).await)
            }
            _ => None,
        }
    }

    /// A photo that is deleted takes its small picture along before it goes.
    pub(super) async fn begin(data_dir: &Path, request: &ObjectProviderRequest) -> Self {
        use ObjectProviderRequest as Op;
        let step = match request {
            Op::Write { uri, .. } => Step::News(Some(uri.clone())),
            Op::Copy { .. } | Op::ExtractArchive { .. } | Op::ArchiveExtractEntries { .. } => {
                Step::News(None)
            }
            Op::Rename { uri, .. }
            | Op::Move { uri, .. }
            | Op::Trash { uri, .. }
            | Op::Restore { uri, .. } => Step::Moves(uri.clone()),
            Op::DeletePermanently { uri, .. } => Step::Goes(vec![uri.clone()]),
            Op::EmptyTrash { .. } => Step::Goes(Vec::new()),
            _ => Step::Nothing,
        };
        let principal = request.principal_id();
        let mut shelf = match step {
            Step::Nothing => None,
            _ => known(data_dir, principal),
        };
        if let (Step::Goes(_) | Step::Moves(_), None) = (&step, &shelf) {
            // There may be pictures from an earlier run of Home.
            shelf = open_async(data_dir, principal).await.ok();
        }
        let tree = match (&shelf, &step) {
            (Some(shelf), Step::Moves(_) | Step::Goes(_)) => {
                Some(shelf.tree.clone().lock_owned().await)
            }
            _ => None,
        };
        if let (Some(shelf), Step::Goes(uris)) = (&shelf, &step) {
            let uris = uris.clone();
            let gone = shelf.blocking(move |shelf| shelf.goes(&uris)).await;
            if let Err(error) = gone {
                tracing::warn!(error = %format!("{error:#}"), "all small pictures go");
                let _ = shelf.blocking(Shelf::lose_everything).await;
            }
        }
        Self {
            shelf,
            step,
            _tree: tree,
        }
    }

    /// `answer` is what the operation gave back, `None` when it was refused.
    pub(super) async fn end(self, answer: Option<&Value>) {
        let (Some(shelf), Some(answer)) = (self.shelf, answer) else {
            return;
        };
        match self.step {
            Step::Nothing | Step::Goes(_) => {}
            Step::News(place) => shelf.changed(place.as_deref()),
            Step::Moves(from) => {
                if let Some(to) = answer["object"]["uri"].as_str() {
                    let to = to.to_string();
                    let moved = shelf.blocking(move |shelf| shelf.moves(&from, &to)).await;
                    if let Err(error) = moved {
                        tracing::warn!(error = %format!("{error:#}"), "moved photos are read again");
                    }
                }
            }
        }
        drop(self._tree);
        shelf.wake_if_somebody_looked();
    }
}

/// A file was saved in Library by another way than an operation.
pub(super) fn news(data_dir: &Path, principal: &str, uri: &str) {
    if let Some(shelf) = known(data_dir, principal) {
        shelf.changed(Some(uri));
        shelf.wake_if_somebody_looked();
    }
}

impl Shelf {
    /// Pictures are made for a person who opened Photos since Home started.
    fn wake_if_somebody_looked(self: &Arc<Self>) {
        if locked(&self.book).looked.is_some() {
            self.wake();
        }
    }

    /// The same length and the same second do not make it the same photo.
    fn changed(&self, uri: Option<&str>) {
        let place = uri.and_then(|uri| self.place_of(uri.trim().trim_end_matches('/')));
        let mut book = locked(&self.book);
        if let Some(photo) = place.and_then(|place| book.photos.get_mut(&place)) {
            photo.stamp = (0, 0);
        }
    }

    /// Takes the photos at or below these places out, with their pictures. No
    /// place means everything in Trash.
    fn goes(&self, uris: &[String]) -> anyhow::Result<()> {
        let prefix = format!("{}/", self.root);
        let below = |uri: &String| {
            let uri = clean_library_uri(&self.root, uri).ok()?;
            uri.strip_prefix(&prefix).map(str::to_string)
        };
        let folders: Vec<String> = match uris {
            [] => vec![".Trash".to_string()],
            uris => uris.iter().filter_map(below).collect(),
        };
        let mut book = locked(&self.book);
        let goes = |place: &String| {
            folders.iter().any(|folder| {
                let rest = place.strip_prefix(folder.as_str());
                rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            })
        };
        let places: Vec<String> = book
            .photos
            .keys()
            .filter(|place| goes(place))
            .cloned()
            .collect();
        if places.is_empty() {
            return Ok(());
        }
        let gone = places
            .iter()
            .filter_map(|place| book.photos.remove(place))
            .map(|photo| (photo.id, photo.pack))
            .collect();
        book.list_changed = true;
        self.drop_pictures(&mut book, gone)?;
        drop(book);
        self.save(true)
    }

    fn lose_everything(&self) -> anyhow::Result<()> {
        let mut book = locked(&self.book);
        *book = Book {
            version: book.version + 1,
            ..Book::default()
        };
        self.start_afresh();
        drop(book);
        self.tell();
        Ok(())
    }

    /// The pictures go along with their photos.
    fn moves(&self, from: &str, to: &str) -> anyhow::Result<()> {
        let from = clean_library_uri(&self.root, from)?;
        let to = clean_library_uri(&self.root, to)?;
        let start = self.root.len() + 1;
        let (Some(from), Some(to)) = (from.get(start..), to.get(start..)) else {
            return Ok(());
        };
        let mut book = locked(&self.book);
        let places: Vec<String> = book
            .photos
            .range(from.to_string()..)
            .take_while(|(place, _)| place.starts_with(from))
            .map(|(place, _)| place.clone())
            .collect();
        let mut gone = Vec::new();
        for place in places {
            let rest = &place[from.len()..];
            if !(rest.is_empty() || rest.starts_with('/')) {
                continue;
            }
            let new = format!("{to}{rest}");
            if let Some(mut photo) = book.photos.remove(&place) {
                photo.moved = true;
                // A name that no longer ends like a photo is no photo.
                match is_photo_name(&new) {
                    true => drop(book.photos.insert(new, photo)),
                    false => gone.push((photo.id, photo.pack)),
                }
            }
        }
        book.list_changed = true;
        self.drop_pictures(&mut book, gone)?;
        let nobody_looked = book.looked.is_none();
        drop(book);
        self.save(nobody_looked)
    }
}

#[cfg(test)]
#[path = "photos/tests.rs"]
mod tests;
