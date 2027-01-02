//! What Home does around a part that runs. The program itself runs in a closed
//! process of its own ([`Boxes`]); it has no file, no clock and no other part
//! there. It asks for each of them, and here Home answers for the doors that
//! the owner opened. A closed door answers with nothing.

use std::collections::BTreeSet;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::sheet::{self, Ability, Entry, Portrait, MAX_CARRIED};

/// The largest program of a part.
pub const MAX_PROGRAM: usize = 8 * 1024 * 1024;
/// How often one call may turn to other parts.
const MOST_CALLS: u32 = 64;
/// How often one call may ask Home for anything at all.
pub const MOST_ASKED: u32 = 4096;
const MAX_FILES: usize = 256;
/// Names that Home reads in a folder. A larger folder shows none of them, so a
/// part never takes a part of it for the whole.
const MOST_NAMES: usize = 100_000;

/// A way out of its own memory that a part's program asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Door {
    Folder,
    Clock,
    Others,
}

/// The same few words for every part, whoever made it and wherever it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Trouble {
    NotAllowed,
    Unknown,
    WrongInput,
    NoAnswer,
}

/// What a part's program has to do now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Work {
    Describe,
    Act {
        /// The name of the ability.
        ability: String,
        action: String,
        input: Vec<Entry>,
    },
}

/// What a program that runs asks Home for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Ask {
    Names,
    Read {
        name: String,
    },
    Now,
    Known,
    Find {
        wanted: Ability,
    },
    Act {
        handle: String,
        action: String,
        input: Vec<Entry>,
    },
}

/// Home's answer to one [`Ask`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Answer {
    Names(Vec<String>),
    File(#[serde(with = "sheet::carried::maybe")] Option<Vec<u8>>),
    Now(u64),
    Known(Vec<Ability>),
    /// The handle and the label of each part.
    Found(Vec<(String, String)>),
    Acted(Result<Vec<Entry>, Trouble>),
}

/// What came of the work.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Done {
    Described {
        portrait: Portrait,
        doors: Vec<Door>,
    },
    /// The error text is the part's own.
    Acted(Result<Vec<Entry>, String>),
}

/// The closed processes that parts run in. Home's server brings them. The
/// caller waits, and `home` answers what the program asks for meanwhile.
pub trait Boxes: Send + Sync {
    /// `Err` says why the program came to no end of its own.
    fn run(
        &self,
        program: &[u8],
        work: Work,
        home: &mut dyn FnMut(Ask) -> Option<Answer>,
    ) -> Result<Done, String>;
}

/// The other parts, as one program sees them.
pub(crate) trait Others: Send + Sync {
    fn known(&self) -> Vec<Ability>;
    /// The handle and the label of each part with this ability.
    fn find(&self, wanted: Ability) -> Vec<(String, String)>;
    fn act(&self, handle: &str, action: &str, input: Vec<Entry>) -> Result<Vec<Entry>, Trouble>;
}

/// What is behind the doors of one call. A closed door answers with nothing.
#[derive(Default)]
pub(crate) struct Behind {
    /// Opened before the call, so the program gets this one folder, also when
    /// another one stands under its name meanwhile.
    pub folder: Option<Folder>,
    pub clock: bool,
    pub others: Option<Arc<dyn Others>>,
}

/// Home's side of one call.
struct Answering {
    behind: Behind,
    asked: u32,
    turned: u32,
    /// Why the program heard less than there is. Its answer is worth nothing then.
    failed: Option<String>,
}

impl Answering {
    fn new(behind: Behind) -> Self {
        Self {
            behind,
            asked: 0,
            turned: 0,
            failed: None,
        }
    }

    /// At most so many questions, and fewer to other parts. `None` ends the call.
    fn answer(&mut self, ask: Ask) -> Option<Answer> {
        if self.failed.is_some() {
            return None;
        }
        self.asked += 1;
        if self.asked > MOST_ASKED {
            self.failed = Some("it asked Home too many things".into());
            return None;
        }
        if matches!(ask, Ask::Known | Ask::Find { .. } | Ask::Act { .. }) {
            self.turned += 1;
        }
        let open = self.failed.is_none();
        let folder = self.behind.folder.as_ref().filter(|_| open);
        let others = self.behind.others.as_ref();
        let others = others.filter(|_| open && self.turned <= MOST_CALLS);
        match ask {
            Ask::Names => match folder.map(Folder::names) {
                None => Some(Answer::Names(Vec::new())),
                Some(Ok(names)) => Some(Answer::Names(names)),
                // An empty list would look like an empty folder.
                Some(Err(error)) => {
                    self.failed = Some(format!("its folder cannot be read now: {error}"));
                    None
                }
            },
            Ask::Read { name } => Some(Answer::File(folder.and_then(|it| it.read(&name)))),
            Ask::Now => Some(Answer::Now(if self.behind.clock { now() } else { 0 })),
            Ask::Known => Some(Answer::Known(
                others.map(|it| it.known()).unwrap_or_default(),
            )),
            Ask::Find { wanted } => {
                let others = others.filter(|_| wanted.check().is_ok());
                Some(Answer::Found(
                    others.map(|it| it.find(wanted)).unwrap_or_default(),
                ))
            }
            Ask::Act {
                handle,
                action,
                input,
            } => Some(Answer::Acted(match others {
                Some(others) => others.act(&handle, &action, input),
                None => Err(Trouble::NoAnswer),
            })),
        }
    }
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as u64)
}

/// A plain file name: no folder, no hidden file, nothing that leads elsewhere.
fn plain_file(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('.')
        && !name.contains(['/', '\\', ':', '\0'])
}

/// The one folder that the owner connected to a part.
pub(crate) struct Folder {
    #[cfg(unix)]
    held: File,
    #[cfg(not(unix))]
    at: std::path::PathBuf,
}

impl Folder {
    /// The folder at `path`. The owner's choice was kept without links in it, so
    /// one that stands there now is not followed.
    #[cfg(unix)]
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let below = path.strip_prefix("/");
        let below = below.map_err(|_| std::io::Error::other("this is no whole path"))?;
        let held = elastos_common::held_path::HeldName::hold(Path::new("/"), below)?.open()?;
        match held.metadata()?.is_dir() {
            true => Ok(Self { held }),
            false => Err(std::io::ErrorKind::NotADirectory.into()),
        }
    }

    #[cfg(not(unix))]
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let at = path.canonicalize()?;
        Ok(Self { at })
    }

    /// The first names in order, not the first that the disk happens to give.
    fn names(&self) -> std::io::Result<Vec<String>> {
        let mut sorted: BTreeSet<String> = BTreeSet::new();
        self.each_name(&mut |name| {
            if plain_file(&name) {
                sorted.insert(name);
                if sorted.len() > MAX_FILES {
                    sorted.pop_last();
                }
            }
        })?;
        Ok(sorted.into_iter().collect())
    }

    #[cfg(unix)]
    fn each_name(&self, take: &mut dyn FnMut(String)) -> std::io::Result<()> {
        use std::os::fd::IntoRawFd;
        // A list of its own, so that it begins at the first name each time.
        let list = open_at(&self.held, ".", libc::O_DIRECTORY)?;
        let held = list.into_raw_fd();
        let list = unsafe { libc::fdopendir(held) };
        if list.is_null() {
            let error = std::io::Error::last_os_error();
            unsafe { libc::close(held) };
            return Err(error);
        }
        let mut read = 0;
        let mut done = Ok(());
        loop {
            let entry = unsafe { libc::readdir(list) };
            if entry.is_null() {
                break;
            }
            read += 1;
            if read > MOST_NAMES {
                done = Err(std::io::Error::other("it holds too many files"));
                break;
            }
            let name = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
            let Ok(name) = name.to_str() else { continue };
            // Some disks do not say what a name is, so each is looked at.
            if plain_file(name) && self.is_file(name) {
                take(name.to_owned());
            }
        }
        unsafe { libc::closedir(list) };
        done
    }

    #[cfg(unix)]
    fn is_file(&self, name: &str) -> bool {
        use std::os::fd::AsRawFd;
        let Ok(name) = std::ffi::CString::new(name) else {
            return false;
        };
        let mut is: libc::stat = unsafe { std::mem::zeroed() };
        let flags = libc::AT_SYMLINK_NOFOLLOW;
        let told = unsafe { libc::fstatat(self.held.as_raw_fd(), name.as_ptr(), &mut is, flags) };
        told == 0 && is.st_mode & libc::S_IFMT == libc::S_IFREG
    }

    #[cfg(not(unix))]
    fn each_name(&self, take: &mut dyn FnMut(String)) -> std::io::Result<()> {
        for (read, entry) in self.at.read_dir()?.enumerate() {
            if read > MOST_NAMES {
                return Err(std::io::Error::other("it holds too many files"));
            }
            let entry = entry?;
            if entry.file_type()?.is_file() {
                entry.file_name().into_string().map(&mut *take).ok();
            }
        }
        Ok(())
    }

    fn read(&self, name: &str) -> Option<Vec<u8>> {
        use std::io::Read;
        if !plain_file(name) {
            return None;
        }
        // A link is not followed, and a pipe does not hold the call.
        #[cfg(unix)]
        let file = open_at(&self.held, name, libc::O_NONBLOCK).ok()?;
        #[cfg(not(unix))]
        let file = {
            let path = self.at.join(name);
            let is_file = path.symlink_metadata().ok()?.is_file();
            is_file.then(|| File::open(path).ok()).flatten()?
        };
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(MAX_CARRIED as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        (bytes.len() <= MAX_CARRIED).then_some(bytes)
    }
}

/// One name in an open folder, to read, and never through a link.
#[cfg(unix)]
fn open_at(folder: &File, name: &str, more: i32) -> std::io::Result<File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    let name = std::ffi::CString::new(name)?;
    let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | more;
    match unsafe { libc::openat(folder.as_raw_fd(), name.as_ptr(), flags) } {
        -1 => Err(std::io::Error::last_os_error()),
        fd => Ok(unsafe { File::from_raw_fd(fd) }),
    }
}

/// What Home learns from a program before it runs it for anybody.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    pub portrait: Portrait,
    pub doors: Vec<Door>,
}

pub fn fingerprint(program: &[u8]) -> String {
    hex::encode(Sha256::digest(program))
}

const OTHER_THING: &str = "it answered something else than it was asked";

/// Asks a program what it can do, with every door closed. So the answer is
/// always the same for the same bytes.
pub(crate) fn look_at(boxes: &dyn Boxes, program: &[u8]) -> Result<Seen, String> {
    let mut closed = Answering::new(Behind::default());
    let mut home = |ask| closed.answer(ask);
    let seen = boxes.run(program, Work::Describe, &mut home);
    if let Some(why) = closed.failed {
        return Err(why);
    }
    match seen? {
        Done::Described { portrait, doors } => {
            portrait.check()?;
            Ok(Seen { portrait, doors })
        }
        Done::Acted(_) => Err(OTHER_THING.into()),
    }
}

/// One call. The caller has checked the input against the description; here
/// the result is held to it.
pub(crate) fn act(
    boxes: &dyn Boxes,
    program: &[u8],
    behind: Behind,
    ability: &Ability,
    action: &str,
    input: Vec<Entry>,
) -> Result<Vec<Entry>, String> {
    let gives = &ability
        .action(action)
        .ok_or("the part has no such action")?
        .gives;
    let work = Work::Act {
        ability: ability.name.clone(),
        action: action.into(),
        input,
    };
    let mut answering = Answering::new(behind);
    let done = boxes.run(program, work, &mut |ask| answering.answer(ask));
    if let Some(why) = answering.failed {
        return Err(why);
    }
    let done = done?;
    let Done::Acted(answer) = done else {
        return Err(OTHER_THING.into());
    };
    let given = answer.map_err(|why| {
        let line: String = why.chars().filter(|c| !c.is_control()).take(200).collect();
        format!("the part says: {line}")
    })?;
    sheet::fit(gives, given).map_err(|why| format!("its answer is not what it promised: {why}"))
}
