//! The addresses that two owners swap, for a connection module that needs them.
//!
//! A module of version 1 finds other Homes by itself. One that cannot, because
//! nobody else takes part, exports one more table: Home gives it the notes it
//! wrote before, stores what it writes, and asks it what the owner wants to see
//! or change. Home understands the questions and the answers, and has its own
//! sentence for each refusal; the notes belong to the module alone.
//! The contract is in `docs/CONNECTION_MODULE.md`.
use anyhow::{ensure, Context};
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;

const SCHEMA: &str = "elastos.connection-module.notes/v1";
const VERSION: u32 = 1;
pub(crate) const ENTRY: &str = "elastos_carrier_lines_v1";
/// What a module may write down, and what Home reads of an answer.
const MAX_NOTES: usize = 256 * 1024;
const MAX_ANSWER: usize = 64 * 1024;
const MAX_LINES: usize = 256;
const MAX_TEXT: usize = 4096;
const MAX_NAME: usize = 64;

type Keep = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> i32;
type Hear = unsafe extern "C" fn(*mut c_void, *const u8, usize);

/// The second table of a module.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct LinesV1 {
    size: u32,
    version: u32,
    open: Option<unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut c_void, Keep) -> i32>,
    ask: Option<unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut c_void, Hear) -> i32>,
}

pub(crate) type Entry = unsafe extern "C" fn() -> *const LinesV1;

/// What the owner does with the addresses.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Question {
    List {},
    /// A new address for one other person. `outside` is where this computer
    /// is found from outside the house, or empty.
    Make {
        name: String,
        outside: String,
    },
    /// An address that nobody has used yet, once more.
    Show {
        id: String,
    },
    /// The address that another owner made.
    Add {
        name: String,
        text: String,
    },
    Remove {
        id: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    Waiting,
    Searching,
    Connected,
    Away,
    Taken,
    Ended,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Line {
    pub id: String,
    pub name: String,
    pub state: State,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Addresses {
    /// The port at which this computer waits for the other Homes.
    pub port: u16,
    pub outside: String,
    pub lines: Vec<Line>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Refusal {
    Name,
    Outside,
    Text,
    Own,
    Known,
    Full,
    Gone,
    NotSaved,
    /// No module with addresses is in use.
    #[serde(skip)]
    NotInUse,
    /// The module said nothing, or nothing that Home understands.
    #[serde(other)]
    NoAnswer,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Name => say!("server.write_a_name_with_1_to_64_letters"),
            Self::Outside => say!("server.write_where_this_computer_is_found_from"),
            Self::Text => say!("server.this_address_is_not_complete_copy_all_of_it"),
            Self::Own => say!("server.this_is_an_address_of_your_own_home_give_it"),
            Self::Known => say!("server.this_address_is_in_your_list_already"),
            Self::Full => say!("server.there_is_no_room_for_more_addresses_remove"),
            Self::Gone => say!("server.this_address_was_used_or_removed_look_at_the"),
            Self::NotSaved => say!("server.home_could_not_save_the_change_so_nothing"),
            Self::NotInUse => say!("server.the_connection_in_use_now_has_no_addresses"),
            Self::NoAnswer => say!("server.the_module_gave_no_answer_in_time_look_at_the"),
        })
    }
}
impl std::error::Error for Refusal {}

/// A later version may write more here, and Undo brings this one back.
#[derive(Serialize, Deserialize)]
struct Saved {
    schema: String,
    publisher_did: String,
    name: String,
    notes: String,
    #[serde(flatten)]
    more: serde_json::Map<String, serde_json::Value>,
}

/// The notes of one module on this Home. They belong to its publisher and its
/// name, so a newer version of the module finds them, and so does the same
/// module when it is installed again.
pub(crate) struct Notes {
    path: PathBuf,
    data: PathBuf,
    saved: Saved,
}

impl Notes {
    fn path(data: &Path, publisher_did: &str, name: &str) -> PathBuf {
        use sha2::{Digest, Sha256};
        let owner = Sha256::digest(format!("{publisher_did}\n{name}"));
        data.join("ElastOS/System/Auth/connection-notes")
            .join(format!("{}.json", hex::encode(&owner[..16])))
    }

    /// The owner starts with an empty list, because these notes cannot be
    /// read. The file gets another name and stays on this computer.
    pub(crate) fn set_aside(data: &Path, publisher_did: &str, name: &str) -> anyhow::Result<()> {
        let path = Self::path(data, publisher_did, name);
        let free = |number: &u32| {
            let aside = path.with_extension(format!("unreadable-{number}"));
            std::fs::symlink_metadata(&aside)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                .then_some(aside)
        };
        let aside = (1..=1000u32).find_map(|number| free(&number));
        std::fs::rename(&path, aside.context("no name is free")?)?;
        Ok(())
    }

    /// No notes yet is not the same as notes that cannot be read.
    pub(crate) fn of(data: &Path, publisher_did: &str, name: &str) -> anyhow::Result<Self> {
        let path = Self::path(data, publisher_did, name);
        let saved = match std::fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Saved {
                schema: SCHEMA.into(),
                publisher_did: publisher_did.into(),
                name: name.into(),
                notes: String::new(),
                more: serde_json::Map::new(),
            },
            found => {
                let found = found?;
                ensure!(
                    found.is_file() && found.len() <= 2 * MAX_NOTES as u64,
                    "the notes are not a small regular file"
                );
                let saved: Saved = serde_json::from_slice(&std::fs::read(&path)?)?;
                ensure!(
                    saved.schema == SCHEMA
                        && saved.publisher_did == publisher_did
                        && saved.name == name
                        && !saved.notes.is_empty(),
                    "the notes have another form or another owner"
                );
                saved
            }
        };
        Ok(Self {
            path,
            data: data.into(),
            saved,
        })
    }

    fn store(&self, notes: &str) -> anyhow::Result<()> {
        ensure!(
            !notes.is_empty() && notes.len() <= MAX_NOTES,
            "too large, or empty"
        );
        let parent = self.path.parent().context("the notes have no folder")?;
        crate::auth_state_files::ensure_regular_auth_parent(&self.data, parent)?;
        crate::auth_state_files::write_secret_json_atomic(
            &self.path,
            &Saved {
                schema: SCHEMA.into(),
                publisher_did: self.saved.publisher_did.clone(),
                name: self.saved.name.clone(),
                notes: notes.into(),
                more: self.saved.more.clone(),
            },
        )
    }
}

/// What a running module stores its notes with. Leaked, as its other half in
/// `connection_module` is: a thread of the module may outlive its stop.
struct Keeper {
    notes: Notes,
    open: Arc<AtomicBool>,
    one: std::sync::Mutex<()>,
}

unsafe extern "C" fn keep(context: *mut c_void, text: *const u8, len: usize) -> i32 {
    if context.is_null() || text.is_null() || len > MAX_NOTES {
        return 1;
    }
    // SAFETY: `context` is the leaked `Keeper` of `open`, and the contract
    // gives `len` readable bytes at `text` for this call.
    let (keeper, text) = unsafe {
        (
            &*context.cast::<Keeper>(),
            std::slice::from_raw_parts(text, len),
        )
    };
    let _one = keeper.one.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(text) = std::str::from_utf8(text) else {
        return 1;
    };
    if !keeper.open.load(Ordering::Acquire) {
        return 1;
    }
    match keeper.notes.store(text) {
        Ok(()) => 0,
        Err(error) => {
            tracing::warn!("the notes of the connection module cannot be stored: {error:#}");
            1
        }
    }
}

/// Keeps one answer.
unsafe extern "C" fn hear(context: *mut c_void, text: *const u8, len: usize) {
    if context.is_null() || text.is_null() || len > MAX_ANSWER {
        return;
    }
    // SAFETY: `context` is the string of `Table::ask` below, which waits for
    // this call, and the contract gives `len` readable bytes at `text`.
    unsafe {
        let text = std::slice::from_raw_parts(text, len);
        *context.cast::<Vec<u8>>() = text.to_vec();
    }
}

/// A question on its way to the thread that makes Home's calls.
pub(crate) type Asked = (String, SyncSender<Option<Vec<u8>>>);

/// The checked table of a module.
#[derive(Clone, Copy)]
pub(crate) struct Table {
    open: unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut c_void, Keep) -> i32,
    ask: unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut c_void, Hear) -> i32,
}

impl Table {
    /// # Safety
    /// `table` is null or what a module's `ENTRY` returned.
    pub(crate) unsafe fn read(table: *const LinesV1) -> Option<Self> {
        if table.is_null() || !table.is_aligned() {
            return None;
        }
        // SAFETY: the caller's promise. The rest is read only when the head says it is there.
        let table = unsafe {
            let head = table.cast::<[u32; 2]>().read();
            if head != [std::mem::size_of::<LinesV1>() as u32, VERSION] {
                return None;
            }
            table.read()
        };
        Some(Self {
            open: table.open?,
            ask: table.ask?,
        })
    }

    /// Give the module its notes. `running` is what ends with the module.
    ///
    /// # Safety
    /// `handle` comes from this module's `start`, and this is Home's thread for it.
    pub(crate) unsafe fn open(
        self,
        handle: *mut c_void,
        notes: Notes,
        running: Arc<AtomicBool>,
    ) -> anyhow::Result<()> {
        let keeper: &'static Keeper = Box::leak(Box::new(Keeper {
            notes,
            open: running,
            one: std::sync::Mutex::new(()),
        }));
        let text = &keeper.notes.saved.notes;
        let context = std::ptr::from_ref(keeper).cast_mut().cast();
        // SAFETY: the caller's promise; the notes and the keeper are leaked.
        let opened = unsafe { (self.open)(handle, text.as_ptr(), text.len(), context, keep) };
        match opened {
            0 => Ok(()),
            1 => anyhow::bail!(NOTES_UNREAD),
            2 => anyhow::bail!(say!("server.another_program_on_this_computer_has_the_port")),
            _ => anyhow::bail!(say!("server.the_module_could_not_start_with_its_addresses")),
        }
    }

    /// # Safety
    /// As for `open`, which has succeeded for this handle.
    pub(crate) unsafe fn ask(self, handle: *mut c_void, question: &str) -> Option<Vec<u8>> {
        let mut heard = Vec::new();
        let context = (&raw mut heard).cast();
        // SAFETY: the caller's promise; `question` and `heard` live through the call.
        let status =
            unsafe { (self.ask)(handle, question.as_ptr(), question.len(), context, hear) };
        (status == 0).then_some(heard)
    }
}

pub(crate) const NOTES_UNREAD: &str = say!("server.home_cannot_read_the_addresses_of_this_module");

/// What a module's answer says to the owner, when it has the form that Home knows.
pub(crate) fn understand(answer: &[u8]) -> Result<Addresses, Refusal> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Answer {
        Refused { error: Refusal },
        Fine(Addresses),
    }
    let shown = match serde_json::from_slice(answer) {
        Ok(Answer::Refused { error }) => return Err(error),
        Ok(Answer::Fine(shown)) => shown,
        Err(error) => {
            tracing::warn!("the connection module's answer has another form: {error}");
            return Err(Refusal::NoAnswer);
        }
    };
    let plain = |text: &str, most: usize| {
        text.chars().count() <= most && !text.chars().any(char::is_control)
    };
    let fine = shown.lines.len() <= MAX_LINES
        && plain(&shown.outside, MAX_TEXT)
        && shown.line_id.iter().all(|id| plain(id, MAX_NAME))
        && shown.text.iter().all(|text| plain(text, MAX_TEXT))
        && shown
            .lines
            .iter()
            .all(|line| plain(&line.name, MAX_NAME) && plain(&line.id, MAX_NAME));
    fine.then_some(shown).ok_or(Refusal::NoAnswer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_come_back_for_the_same_module_and_a_damaged_file_is_not_an_empty_one() {
        let home = tempfile::tempdir().unwrap();
        let data = home.path();
        let notes = Notes::of(data, "did:key:maker", "line").unwrap();
        assert_eq!(notes.saved.notes, "");
        notes.store("first").unwrap();
        assert!(notes.store("").is_err());
        assert!(notes.store(&"x".repeat(MAX_NOTES + 1)).is_err());
        let again = |publisher, name| Notes::of(data, publisher, name).map(|n| n.saved.notes);
        assert_eq!(again("did:key:maker", "line").unwrap(), "first");
        assert_eq!(again("did:key:other", "line").unwrap(), "");
        assert_eq!(again("did:key:maker", "other").unwrap(), "");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&notes.path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "the notes hold secrets");
        }
        for damaged in ["", "{}", "{\"schema\":"] {
            std::fs::write(&notes.path, damaged).unwrap();
            assert!(again("did:key:maker", "line").is_err(), "{damaged}");
        }
        std::fs::remove_file(&notes.path).unwrap();
        std::fs::create_dir(&notes.path).unwrap();
        assert!(again("did:key:maker", "line").is_err());
    }

    /// Undo brings this version back. A later one may have written more beside
    /// the four fields, and that must still be there after this one stores.
    #[test]
    fn a_later_version_of_the_saved_notes_keeps_what_it_wrote() {
        let home = tempfile::tempdir().unwrap();
        let data = home.path();
        let notes = Notes::of(data, "did:key:maker", "line").unwrap();
        notes.store("first").unwrap();
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&notes.path).unwrap()).unwrap();
        value["colour"] = serde_json::json!("green");
        std::fs::write(&notes.path, serde_json::to_vec(&value).unwrap()).unwrap();
        let again = Notes::of(data, "did:key:maker", "line").unwrap();
        again.store("second").unwrap();
        let kept: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&notes.path).unwrap()).unwrap();
        assert_eq!(kept["colour"], "green");
        assert_eq!(kept["notes"], "second");
    }

    #[test]
    fn home_shows_only_answers_of_the_form_it_knows() {
        let fine = r#"{"port":23000,"outside":"","lines":[{"id":"ab","name":"Ben","state":"waiting"}],"text":"direct-line:x"}"#;
        let shown = understand(fine.as_bytes()).unwrap();
        assert_eq!(shown.lines[0].state, State::Waiting);
        assert_eq!(shown.text.as_deref(), Some("direct-line:x"));
        let with_id = |id: &str| fine.replace(r#""text""#, &format!(r#""line_id":"{id}","text""#));
        let valid = "a".repeat(64);
        let shown = understand(with_id(&valid).as_bytes()).unwrap();
        assert_eq!(shown.line_id.as_deref(), Some(valid.as_str()));
        for (answer, why) in [
            (with_id("a\\nb"), Refusal::NoAnswer),
            (with_id(&"a".repeat(65)), Refusal::NoAnswer),
            (r#"{"error":"known"}"#.to_owned(), Refusal::Known),
            (r#"{"error":"not_saved"}"#.into(), Refusal::NotSaved),
            (r#"{"error":"of tomorrow"}"#.into(), Refusal::NoAnswer),
            (String::new(), Refusal::NoAnswer),
            (fine.replace("waiting", "fine"), Refusal::NoAnswer),
            (fine.replace("Ben", "B\\nn"), Refusal::NoAnswer),
            (fine.replace("Ben", &"B".repeat(65)), Refusal::NoAnswer),
            (fine.replace("23000", "230000"), Refusal::NoAnswer),
        ] {
            assert_eq!(understand(answer.as_bytes()).unwrap_err(), why, "{answer}");
        }
    }
}
