//! The installer runs without Home. The icon runs without Python. Both read the
//! same rule and recovery text. Only the file operations need a native version.

use std::collections::BTreeMap;
use std::fs::{self, File, Metadata, TryLockError};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use super::{disk_is_full, look, me, with_room};
use crate::release::Json;
use crate::words;

#[derive(Deserialize)]
struct Rule {
    requests: [String; 2],
    approval: String,
    status: String,
    lock: String,
    schema: String,
    journals: Vec<String>,
    restart_journals: Vec<String>,
    journal_phases: Vec<String>,
    journal_files: Vec<String>,
    restart_phases: Vec<String>,
    plan_hashes: Vec<String>,
    record_limit: u64,
    journal_limit: u64,
}

fn installer<T: serde::de::DeserializeOwned>(marker: &str) -> Result<T, String> {
    let script = include_str!("../../../../../scripts/install.sh");
    let (_, source) = script.split_once(marker).ok_or(words::INTERRUPTED)?;
    T::deserialize(&mut serde_json::Deserializer::from_str(source))
        .map_err(|_| words::INTERRUPTED.to_owned())
}

fn private(found: &Metadata) -> bool {
    found.is_file() && found.uid() == me() && found.nlink() == 1 && found.mode() & 0o7777 == 0o600
}

// An error or short read must never count as an older Home's cut request.
fn record(path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let file = match File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let before = file.metadata()?;
    if !private(&before) || before.len() > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    (&file).take(limit + 1).read_to_end(&mut bytes)?;
    let end = file.metadata()?;
    if bytes.len() as u64 != before.len()
        || before.len() != end.len()
        || before.modified()? != end.modified()?
        || !private(&end)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(bytes))
}

fn is_hex(value: &Value, length: usize) -> bool {
    let is = |text: &str| text.len() == length && text.bytes().all(|b| b.is_ascii_hexdigit());
    value.as_str().is_some_and(is)
}

/// A file's SHA-256, and permissions that let nobody else write to it.
fn is_file_state(digest: &Value, mode: &Value) -> bool {
    is_hex(digest, 64) && mode.as_u64().is_some_and(|mode| mode & !0o755 == 0)
}

fn cut_queue(bytes: &[u8], error: &serde_json::Error) -> bool {
    bytes.iter().all(|b| *b == 0)
        || (bytes.trim_ascii_start().starts_with(b"{")
            && error.is_eof()
            && std::str::from_utf8(bytes)
                .err()
                .is_none_or(|e| e.error_len().is_none()))
}

/// On a full disk nothing is wrong with an update or its files.
fn said<'a>(error: &io::Error, otherwise: &'a str) -> &'a str {
    match disk_is_full(error) {
        true => words::DISK_FULL,
        false => otherwise,
    }
}

/// A folder that a removal needs for its locks. Unless it `may_be_there`, whatever
/// has its name by now is refused.
fn make(data: &Path, folder: &Path, may_be_there: bool) -> io::Result<()> {
    with_room(data, || {
        #[cfg(test)]
        super::tests::disk_has_room(data, folder)?;
        let mut new = fs::DirBuilder::new();
        new.recursive(may_be_there).mode(0o700).create(folder)
    })
}

/// The file of a lock is the first thing that a removal writes. On a full disk it
/// gets the room that Home kept in `data`.
fn lock(
    data: &Path,
    path: &Path,
    owner: bool,
    busy: &str,
    unreadable: &str,
) -> Result<File, String> {
    let open = || {
        #[cfg(test)]
        super::tests::disk_has_room(data, path)?;
        File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
    };
    let file = with_room(data, open).map_err(|error| said(&error, unreadable))?;
    let found = file.metadata().map_err(|_| unreadable)?;
    if !found.is_file()
        || found.uid() != me()
        || found.nlink() != 1
        || found.mode() & 0o022 != 0
        || (owner && !private(&found))
    {
        return Err(unreadable.into());
    }
    file.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => busy,
        TryLockError::Error(_) => unreadable,
    })?;
    Ok(file)
}

pub(super) struct Updates {
    rule: Rule,
    text: BTreeMap<String, String>,
    program: PathBuf,
    journal: PathBuf,
    data: PathBuf,
    controller: PathBuf,
    writer: File,
    action: Option<File>,
    /// The approval whose update was over before Home stopped. Its updater takes
    /// the status along when it ends in order, so nothing else shows it then.
    over: Option<Vec<u8>>,
}

/// A program that starts at this moment holds a copy of each open file for an
/// instant. The next try must not wait for it.
impl Drop for Updates {
    fn drop(&mut self) {
        for file in self.action.iter().chain([&self.writer]) {
            let _ = file.unlock();
        }
    }
}

impl Updates {
    pub(super) fn claim(folder: &Path, data: &Path, program: &Path) -> Result<Self, String> {
        let rule = installer("UNINSTALL_RULE = ")?;
        let text: BTreeMap<String, String> = installer("UNINSTALL_WORDS = ")?;
        let path = folder.join(super::LOCK);
        let why = text["cli.update_file_unreadable"].replace("{path}", &path.to_string_lossy());
        make(data, folder, true).map_err(|error| said(&error, &why).to_owned())?;
        let writer = lock(data, &path, false, &text["cli.update_install_busy"], &why)?;
        Ok(Self {
            rule,
            text,
            program: program.to_owned(),
            journal: folder.join(".elastos.update-journal.json"),
            data: data.to_owned(),
            controller: data.join("update-controller"),
            writer,
            action: None,
            over: None,
        })
    }

    fn problem(&self, name: &str, path: &Path, next: &str) -> String {
        let reason = self.text[name].replace("{path}", &path.to_string_lossy());
        format!("{reason} {}", self.text[next])
    }

    fn unreadable(&self, path: &Path) -> String {
        self.problem("cli.update_file_unreadable", path, "cli.update_keep_aside")
    }

    /// Never make the first lock just to refuse a stop. Once stopped, take it
    /// even on an older Home and check again before touching any release file.
    pub(super) fn check(&mut self, has_data: bool, stopped: bool) -> Result<(), String> {
        let path = self.controller.join(&self.rule.lock);
        let directory = look(&self.controller).map_err(|_| self.unreadable(&self.controller))?;
        if directory.as_ref().is_some_and(|found| !found.is_dir()) {
            return Err(self.unreadable(&self.controller));
        }
        if has_data && self.action.is_none() {
            let present = look(&path).map_err(|_| self.unreadable(&path))?.is_some();
            if !present {
                self.check_records(stopped)?;
                if !stopped {
                    return Ok(());
                }
                if directory.is_none() {
                    let busy = &self.text["cli.update_approval_busy"];
                    make(&self.data, &self.controller, false)
                        .map_err(|error| said(&error, busy).to_owned())?;
                }
            }
            self.action = Some(lock(
                &self.data,
                &path,
                true,
                &self.text["cli.update_approval_busy"],
                &self.unreadable(&path),
            )?);
        }
        if let Some(action) = &self.action {
            let held = action.metadata().map_err(|_| self.unreadable(&path))?;
            let current = look(&path).map_err(|_| self.unreadable(&path))?;
            if current.is_none_or(|now| (now.dev(), now.ino()) != (held.dev(), held.ino())) {
                return Err(self.text["cli.update_approval_busy"].clone());
            }
        }
        self.check_records(stopped)
    }

    fn waiting(&self, request: Option<&Path>) -> String {
        let missing = matches!(look(&self.program), Ok(None));
        let why = if missing {
            self.text["cli.update_missing_program"].clone()
        } else {
            self.text["cli.update_finish_first"].replace("{open}", words::OPEN_FOR_UPDATE)
        };
        if let (Some(path), Ok(None)) = (request, look(&self.journal)) {
            let next = self.problem("cli.update_request_aside", path, "cli.update_keep_aside");
            format!("{why} {next}")
        } else if missing {
            format!("{why} {}", self.text["cli.update_repair_files"])
        } else {
            why
        }
    }

    /// The updater can have dealt with a request before Home recorded that it was
    /// sent. Home sends no request that was made for another version than the
    /// installed one. The status, while there is one, names the last request too.
    fn update_is_over(&self, request: Option<&Json>) -> bool {
        let Some(Json::Map(request)) = request else {
            return false;
        };
        let asked = |name: &str| match request.get(name) {
            Some(Json::Plain(value)) => value.as_str(),
            _ => None,
        };
        let Some(before) = asked("current_version") else {
            return false;
        };
        let source = crate::place::source(&self.data).unwrap_or_default();
        let installed = source["installed_version"].as_str().unwrap_or_default();
        if !installed.is_empty() && installed != before {
            return true;
        }
        let path = self.controller.join(&self.rule.status);
        let Ok(Some(bytes)) = record(&path, self.rule.record_limit) else {
            return false;
        };
        let status: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        status["current_version"].as_str().is_some_and(|now| {
            now != before
                || status["id"]
                    .as_str()
                    .is_some_and(|id| asked("id") == Some(id))
        })
    }

    /// Home takes a record with these values only, and only one of this Home.
    fn can_be_finished(&self, state: &Value) -> bool {
        let says = |name: &str| state[name].as_str().unwrap_or_default();
        let restart = Some(&state["restart"]).filter(|restart| !restart.is_null());
        let entries: Vec<_> = state["entries"].as_array().into_iter().flatten().collect();
        let mut names: Vec<_> = entries
            .iter()
            .map(|entry| entry["id"].as_str().unwrap_or_default())
            .collect();
        names.sort_unstable();
        let files = &self.rule.journal_files;
        // Only an update that restarts Home always has a file from before.
        let names_its_file = |entry: &&Value| {
            let before = (&entry["original_sha256"], &entry["original_mode"]);
            is_file_state(&entry["staged_sha256"], &entry["staged_mode"])
                && (is_file_state(before.0, before.1)
                    || restart.is_none() && before.0.is_null() && before.1.is_null())
        };
        let is_a_plan = |restart: &Value| {
            let (plan, phase) = (&restart["plan"], restart["phase"].as_str());
            (self.rule.restart_phases.iter()).any(|known| phase == Some(known))
                && is_hex(&plan["request_id"], 32)
                && (self.rule.plan_hashes.iter()).all(|name| is_hex(&plan[name], 64))
        };
        is_hex(&state["transaction_id"], 32)
            && self
                .rule
                .journal_phases
                .iter()
                .any(|phase| phase == says("phase"))
            && (names == files[..] || restart.is_none() && names == files[1..])
            && entries.iter().all(names_its_file)
            && restart.is_none_or(is_a_plan)
            && self.program.file_name() == Some(says("binary_basename").as_ref())
            && self.real_data().as_deref() == Some(Path::new(says("data_dir")))
    }

    /// The data folder as Home writes it down. What is gone of it is where it was,
    /// in the last folder on the way that is there. A link that leads nowhere is no
    /// such folder: the installer could not make it.
    fn real_data(&self) -> Option<PathBuf> {
        let (mut there, mut gone) = (self.data.as_path(), Vec::new());
        while look(there).ok()?.is_none() {
            gone.push(there.file_name()?);
            there = there.parent()?;
        }
        let mut real = fs::canonicalize(there).ok()?;
        real.extend(gone.iter().rev());
        Some(real)
    }

    fn check_records(&mut self, stopped: bool) -> Result<(), String> {
        for (index, name) in self.rule.requests.iter().enumerate() {
            let path = self.controller.join(name);
            let bad = || {
                let next = if index == 1 && !matches!(look(&self.journal), Ok(None)) {
                    "cli.update_repair_pair"
                } else {
                    "cli.update_keep_aside"
                };
                self.problem("cli.update_request_unreadable", &path, next)
            };
            let Some(bytes) = record(&path, self.rule.record_limit).map_err(|_| bad())? else {
                continue;
            };
            match serde_json::from_slice::<Value>(&bytes) {
                Ok(request) if request["id"].is_string() => return Err(self.waiting(Some(&path))),
                // Only the old queue was ever written in place.
                Err(error) if index == 0 && cut_queue(&bytes, &error) => continue,
                _ => return Err(bad()),
            }
        }
        let journal = &self.journal;
        let bad = || {
            let next = match look(journal) {
                Ok(Some(item)) if !item.is_file() => "cli.update_keep_aside",
                _ => "cli.update_repair_files",
            };
            self.problem("cli.update_journal_unreadable", journal, next)
        };
        if let Some(bytes) = record(journal, self.rule.journal_limit).map_err(|_| bad())? {
            let state: Value = serde_json::from_slice(&bytes).map_err(|_| bad())?;
            // Home does not start beside a record that it cannot read.
            let restarts = !state["restart"].is_null();
            let known = match restarts {
                true => &self.rule.restart_journals,
                false => &self.rule.journals,
            };
            if !known
                .iter()
                .any(|schema| state["schema"] == schema.as_str())
                || !self.can_be_finished(&state)
            {
                return Err(bad());
            }
            if restarts {
                return Err(self.waiting(None));
            }
            return Err(words::INTERRUPTED.into());
        }
        let path = self.controller.join(&self.rule.approval);
        let bad = || self.unreadable(&path);
        let Some(bytes) = record(&path, self.rule.record_limit).map_err(|_| bad())? else {
            return Ok(());
        };
        // Json rejects repeated names, also inside the approved request.
        let Ok(Json::Map(receipt)) = serde_json::from_slice::<Json>(&bytes) else {
            return Err(bad());
        };
        let Some(Json::Plain(schema)) = receipt.get("schema") else {
            return Err(bad());
        };
        if schema.as_str() != Some(self.rule.schema.as_str()) {
            return Err(bad());
        }
        match receipt.get("queued") {
            Some(Json::Plain(Value::Bool(true))) => Ok(()),
            Some(Json::Plain(Value::Bool(false)))
                if (stopped && self.over.as_ref() == Some(&bytes))
                    || self.update_is_over(receipt.get("request")) =>
            {
                self.over = Some(bytes);
                Ok(())
            }
            Some(Json::Plain(Value::Bool(false))) => Err(self.problem(
                "cli.update_approval_pending",
                &path,
                "cli.update_keep_aside",
            )),
            _ => Err(bad()),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::place::write_whole;

    fn entry(id: &str) -> Value {
        let hash = "0f".repeat(32);
        serde_json::json!({"id": id, "original_sha256": hash, "original_mode": 0o755,
            "staged_sha256": hash, "staged_mode": 0o600})
    }

    /// The record that a cut installation in this data folder leaves.
    pub(in crate::remove) fn cut_off(data: &Path) -> Value {
        let files = [
            "runtime_binary",
            "sources",
            "release_head",
            "release_manifest",
        ];
        serde_json::json!({
            "schema": "elastos.install-transaction/v3", "transaction_id": "a".repeat(32),
            "data_dir": fs::canonicalize(data).unwrap(), "binary_basename": "elastos",
            "phase": "prepared", "entries": files.map(entry)
        })
    }

    #[test]
    fn another_file_in_place_of_the_controller_or_its_lock_stays() {
        let root = tempfile::tempdir().unwrap();
        let mut updates =
            Updates::claim(root.path(), root.path(), &root.path().join("elastos")).unwrap();
        let controller = updates.controller.clone();
        write_whole(&controller, b"mine", 0o600).unwrap();
        let why = updates.check(true, false).unwrap_err();
        assert!(why.contains("update-controller. Close Home"), "{why}");
        assert_eq!(fs::read(&controller).unwrap(), b"mine");
        fs::rename(&controller, root.path().join("saved")).unwrap();

        let lock = controller.join("owner-action.lock");
        write_whole(&lock, b"", 0o600).unwrap();
        updates.check(true, false).unwrap();
        write_whole(&lock, b"new", 0o600).unwrap();
        let why = updates.check(true, true).unwrap_err();
        assert!(why.contains("Home is saving"), "{why}");
        assert!(why.contains("then try to remove Home again."), "{why}");
        assert_eq!(fs::read(&lock).unwrap(), b"new");
        fs::rename(&lock, root.path().join("moved")).unwrap();
        assert_eq!(updates.check(true, true).unwrap_err(), why);
        assert!(!lock.exists());
    }

    #[test]
    fn the_next_try_does_not_wait_for_a_program_that_was_just_started() {
        let root = tempfile::tempdir().unwrap();
        let claim = || {
            let mut updates =
                Updates::claim(root.path(), root.path(), &root.path().join("elastos"))?;
            updates.check(true, true).map(|()| updates)
        };
        let first = claim().unwrap();
        assert!(claim().is_err());
        let _copies =
            [&first.writer, first.action.as_ref().unwrap()].map(|f| f.try_clone().unwrap());
        drop(first);
        claim().unwrap();
    }

    /// The same cases as in the test of the installer, `scripts/install-bootstrap-test.py`.
    #[test]
    fn an_update_that_is_over_holds_no_removal_when_home_never_recorded_that_it_was_sent() {
        let root = tempfile::tempdir().unwrap();
        let mut updates =
            Updates::claim(root.path(), root.path(), &root.path().join("elastos")).unwrap();
        let approval = updates.controller.join("owner-action.json");
        let status = updates.controller.join("status.json");
        let receipt = |queued: &str| {
            format!(
                r#"{{"schema":"elastos.home-update-owner/v1","queued":{queued},
                    "request":{{"id":"approved","current_version":"1","new_version":"2"}}}}"#
            )
        };
        write_whole(&approval, receipt("false").as_bytes(), 0o600).unwrap();
        let why = updates.check(true, false).unwrap_err();
        assert!(why.contains("You approved a Home update."), "{why}");
        for (body, over) in [
            (r#"{"id":null,"phase":"ready","current_version":"2"}"#, true),
            (
                r#"{"id":"approved","phase":"failed","current_version":"1"}"#,
                true,
            ),
            (
                r#"{"id":null,"phase":"ready","current_version":"1"}"#,
                false,
            ),
            (
                r#"{"id":"another","phase":"ready","current_version":"1"}"#,
                false,
            ),
            (r#"{"id":"approved"}"#, false),
            ("[]", false),
            ("{", false),
        ] {
            write_whole(&status, body.as_bytes(), 0o600).unwrap();
            match updates.check(true, false) {
                Ok(()) => assert!(over, "{body}"),
                Err(why) => {
                    assert!(!over, "{body}: {why}");
                    assert!(why.contains("You approved a Home update."), "{why}");
                }
            }
        }
        // It says nothing about an approval that nobody can read.
        let over = br#"{"id":"approved","current_version":"2"}"#;
        write_whole(&status, over, 0o600).unwrap();
        write_whole(&approval, receipt("null").as_bytes(), 0o600).unwrap();
        let why = updates.check(true, false).unwrap_err();
        assert!(why.contains("cannot check the update file"), "{why}");
        write_whole(&approval, receipt("false").as_bytes(), 0o600).unwrap();
        updates.check(true, true).unwrap();
        assert!(approval.exists());
    }

    /// A Home that ended in order left no status. The same cases as in the test of
    /// the installer.
    #[test]
    fn the_installed_version_tells_of_a_stopped_home_that_its_update_is_over() {
        let root = tempfile::tempdir().unwrap();
        let mut updates =
            Updates::claim(root.path(), root.path(), &root.path().join("elastos")).unwrap();
        let approval = br#"{"schema":"elastos.home-update-owner/v1","queued":false,
            "request":{"id":"approved","current_version":"1","new_version":"2"}}"#;
        let path = updates.controller.join("owner-action.json");
        write_whole(&path, approval, 0o600).unwrap();
        for (version, over) in [("2", true), ("1", false), ("", false)] {
            let sources = serde_json::json!({"default_source": "default",
                "sources": [{"name": "default", "installed_version": version}]});
            let place = root.path().join("sources.json");
            write_whole(&place, sources.to_string().as_bytes(), 0o600).unwrap();
            match updates.check(true, false) {
                Ok(()) => assert!(over, "{version}"),
                Err(why) => {
                    assert!(!over, "{version}: {why}");
                    assert!(why.contains("You approved a Home update."), "{why}");
                }
            }
        }
    }

    /// A start of Home and the installer refuse every other record, so no person
    /// is sent to one of them for it.
    #[test]
    fn only_a_record_that_home_can_finish_is_called_an_interrupted_update() {
        let root = tempfile::tempdir().unwrap();
        let mut updates =
            Updates::claim(root.path(), root.path(), &root.path().join("elastos")).unwrap();
        write_whole(&updates.program, b"", 0o755).unwrap();
        let v = |number: u8| format!("elastos.install-transaction/v{number}");
        let journal = updates.journal.clone();
        let rule: Rule = installer("UNINSTALL_RULE = ").unwrap();
        let mut check = |body: Value| {
            write_whole(&journal, body.to_string().as_bytes(), 0o600).unwrap();
            updates.check(true, false).unwrap_err()
        };
        let hash = "0f".repeat(32);
        let restart = serde_json::json!({
            "phase": "candidate_pending", "generation": "", "pid": null, "process_start": null,
            "plan": {
                "request_id": "b".repeat(32), "controller_sha256": hash, "launch_plan_sha256": hash,
                "support_sha256": hash, "previous_version": "2.0.1", "candidate_version": "2.0.2",
                "previous_binary_sha256": hash,
            },
        });
        let whole = |schema: &str, restarts: bool| {
            let mut body = cut_off(root.path());
            body["schema"] = schema.into();
            if restarts {
                body["restart"] = restart.clone();
                let files = body["entries"].as_array_mut().unwrap();
                files.push(entry("components"));
            }
            body
        };
        for schema in [v(1), v(3)] {
            let mut update = whole(&schema, false);
            assert_eq!(check(update.clone()), words::INTERRUPTED);
            let files = update["entries"].as_array_mut().unwrap();
            files.push(entry("components"));
            // A file that an installation brings has none from before.
            files[1]["original_sha256"] = Value::Null;
            files[1]["original_mode"] = Value::Null;
            assert_eq!(check(update), words::INTERRUPTED);
        }
        for schema in [v(2), v(4)] {
            let why = check(whole(&schema, true));
            assert!(why.contains("already in progress"), "{why}");
        }
        let fields = [
            "transaction_id",
            "data_dir",
            "binary_basename",
            "phase",
            "entries",
        ];
        let without = |schema: &str, restarts: bool, name: &str| {
            let mut body = whole(schema, restarts);
            body.as_object_mut().unwrap().remove(name).unwrap();
            body
        };
        let mut foreign = whole(&v(3), false);
        foreign["schema"] = serde_json::json!([v(3)]);
        let parts = fields
            .iter()
            .flat_map(|name| [without(&v(3), false, name), without(&v(4), true, name)]);
        // Nor from one with a value that Home does not take: no name, another
        // Home's, a word that no version writes, or not the files of a release.
        let files = whole(&v(3), false)["entries"].clone();
        let twice = [files.as_array().unwrap().as_slice(), &[files[0].clone()]].concat();
        let strange = [
            ("transaction_id", serde_json::json!("a")),
            ("transaction_id", serde_json::json!("g".repeat(32))),
            ("data_dir", serde_json::json!("/data")),
            ("binary_basename", serde_json::json!("other")),
            ("phase", serde_json::json!("done")),
            ("entries", Value::Null),
            ("entries", serde_json::json!([])),
            ("entries", serde_json::json!([{ "id": 1 }])),
            ("entries", serde_json::json!(twice)),
        ];
        let values = strange.iter().flat_map(|(name, value)| {
            [(v(3), false), (v(4), true)].map(|(schema, restarts)| {
                let mut body = whole(&schema, restarts);
                body[*name] = value.clone();
                body
            })
        });
        // A hash or permissions of a file that no version writes.
        let (short, open) = (serde_json::json!("0f"), serde_json::json!(0o777));
        let files = [
            ("staged_sha256", &short),
            ("staged_sha256", &Value::Null),
            ("staged_mode", &open),
            ("staged_mode", &short),
            ("original_sha256", &short),
            ("original_sha256", &Value::Null),
            ("original_mode", &open),
            ("original_mode", &Value::Null),
        ];
        let files = files.iter().flat_map(|(name, value)| {
            [(v(3), false), (v(4), true)].map(|(schema, restarts)| {
                let mut body = whole(&schema, restarts);
                body["entries"][1][*name] = (*value).clone();
                body
            })
        });
        // An update that restarts Home brings five files, each with one from
        // before, and its plan says which.
        let mut plans: Vec<_> = ["plan", "phase"]
            .map(|name| ("/restart", name))
            .into_iter()
            .chain([("/restart/plan", "request_id")])
            .chain((rule.plan_hashes.iter()).map(|name| ("/restart/plan", name.as_str())))
            .map(|(place, name)| {
                let mut body = whole(&v(4), true);
                body.pointer_mut(place).unwrap()[name] = "claimed".into();
                body
            })
            .collect();
        let mut four = whole(&v(4), true);
        four["entries"].as_array_mut().unwrap().pop();
        let mut fresh = whole(&v(4), true);
        fresh["entries"][1]["original_sha256"] = Value::Null;
        fresh["entries"][1]["original_mode"] = Value::Null;
        plans.extend([four, fresh]);
        for body in [
            serde_json::json!({}),
            serde_json::json!([]),
            without(&v(4), true, "schema"),
            whole(&v(5), false),
            whole(&v(5), true),
            whole(&v(3), true),
            whole(&v(4), false),
            foreign,
        ]
        .into_iter()
        .chain(parts)
        .chain(values)
        .chain(files)
        .chain(plans)
        {
            let why = check(body.clone());
            assert!(why.contains("cannot read the whole update journal at"));
            assert!(why.contains(&*journal.to_string_lossy()), "{why}");
            assert!(why.contains("Keep all update files for repair."), "{why}");
            assert!(!why.contains("Start Home") && !why.contains("again"));
            assert_eq!(fs::read(&journal).unwrap(), body.to_string().as_bytes());
        }
        // The data folder is gone, or the one around it as well. Its own record is
        // still for the installer, and that of another folder is not.
        let real = root.path().join("real");
        fs::create_dir_all(real.join("share/gone")).unwrap();
        let linked = root.path().join("linked");
        std::os::unix::fs::symlink(&real, &linked).unwrap();
        let (own, other) = (cut_off(&real.join("share/gone")), cut_off(root.path()));
        let mut beside = own.clone();
        let place = fs::canonicalize(&real).unwrap().join("share/other");
        beside["data_dir"] = serde_json::json!(place);
        updates.data = linked.join("share/gone");
        // Last, a link that leads nowhere: no installer can go on there.
        for (removed, finishes) in [
            (None, true),
            (Some("share/gone"), true),
            (Some("share"), true),
            (Some(""), false),
        ] {
            if let Some(removed) = removed {
                fs::remove_dir(real.join(removed)).unwrap();
            }
            for (body, finishes) in [(&own, finishes), (&other, false), (&beside, false)] {
                let body = body.to_string();
                write_whole(&journal, body.as_bytes(), 0o600).unwrap();
                let why = updates.check(false, false).unwrap_err();
                assert_eq!(why == words::INTERRUPTED, finishes, "{removed:?}: {why}");
                assert_eq!(
                    why.contains("cannot read the whole update journal at"),
                    !finishes
                );
                assert_eq!(fs::read(&journal).unwrap(), body.as_bytes());
            }
        }
        // The Runtime reads exactly these.
        let runtime = include_str!("../../../elastos-server/src/install_transaction.rs");
        for (schemas, with) in [(&rule.journals, false), (&rule.restart_journals, true)] {
            for schema in schemas {
                assert!(runtime.contains(&format!("(\"{schema}\", {with})")));
            }
        }
        let read = runtime.matches("(\"elastos.install-transaction/v").count();
        assert_eq!(read, rule.journals.len() + rule.restart_journals.len());
        let phases = runtime.split_once("\nenum Phase {\n").unwrap().1;
        let phases = phases.split_once("\n}").unwrap().0.to_lowercase();
        let phases: Vec<_> = phases.lines().map(|line| line.trim()).collect();
        assert_eq!(phases.join(""), rule.journal_phases.join(",") + ",");
        let phases = runtime.split_once("\npub(crate) enum RestartPhase {\n");
        let phases = phases.unwrap().1.split_once("\n}").unwrap().0;
        let phases = phases.lines().map(str::trim);
        let phases = phases.filter(|line| !line.starts_with("//"));
        let known: Vec<_> = (rule.restart_phases.iter())
            .map(|phase| phase.replace('_', "") + ",")
            .collect();
        assert_eq!(phases.map(str::to_lowercase).collect::<Vec<_>>(), known);
        let (_, plan) = runtime.split_once("struct RestartPlan {\n").unwrap();
        let plan = plan.split_once("\n}").unwrap().0;
        let hashes = plan.lines().filter_map(|line| {
            let name = line
                .trim()
                .strip_prefix("pub ")?
                .strip_suffix(": String,")?;
            name.ends_with("_sha256").then_some(name)
        });
        assert_eq!(hashes.collect::<Vec<_>>(), rule.plan_hashes);
        let (_, one) = runtime.split_once("\nstruct Entry {\n").unwrap();
        for field in [
            "original_sha256",
            "original_mode",
            "staged_sha256",
            "staged_mode",
        ] {
            assert!(one.split_once("\n}").unwrap().0.contains(field), "{field}");
        }
        assert_eq!(rule.journal_files.len(), 5);
        for name in &rule.journal_files {
            assert!(runtime.contains(&format!("=> \"{name}\",")), "{name}");
        }
        // And it opens no record without these.
        let (_, journal) = runtime.split_once("\nstruct Journal {\n").unwrap();
        let (needed, _) = journal.split_once("    #[serde(default").unwrap();
        let needed: Vec<_> = needed
            .lines()
            .filter_map(|line| Some(line.trim().split_once(':')?.0))
            .collect();
        assert_eq!(needed[0], "schema");
        assert_eq!(needed[1..], fields);
    }

    #[test]
    fn only_a_whole_private_queue_file_can_be_treated_as_a_cut_request() {
        let root = tempfile::tempdir().unwrap();
        let mut updates =
            Updates::claim(root.path(), root.path(), &root.path().join("elastos")).unwrap();
        let request = updates.controller.join("request.json");
        let outside = root.path().join("mine");
        write_whole(&outside, b"{", 0o600).unwrap();
        fs::create_dir(&updates.controller).unwrap();
        std::os::unix::fs::symlink(&outside, &request).unwrap();
        assert!(updates.check(true, false).is_err());
        fs::remove_file(&request).unwrap();
        fs::hard_link(&outside, &request).unwrap();
        assert!(updates.check(true, false).is_err());
        write_whole(&request, &vec![0; 256 * 1024 + 1], 0o600).unwrap();
        assert!(updates.check(true, false).is_err());
        for body in [
            b"personal notes".as_slice(),
            b"\"my notes",
            b"[1,",
            b"{\xff notes}",
            b"{\"id\":\"\xff",
        ] {
            write_whole(&request, body, 0o600).unwrap();
            let why = updates.check(true, false).unwrap_err();
            assert!(
                why.contains("cannot read") && why.contains("request.json"),
                "{why}"
            );
            assert_eq!(fs::read(&request).unwrap(), body);
        }
        for cut in [b"".as_slice(), &[0; 64], b"{\"id\": \"\xe2", b"{"] {
            write_whole(&request, cut, 0o600).unwrap();
            updates.check(true, false).unwrap();
        }
        assert_eq!(fs::read(&outside).unwrap(), b"{");

        let active = updates.controller.join("active-request.json");
        write_whole(&active, br#"{"id":"waiting"}"#, 0o600).unwrap();
        let why = updates.check(true, false).unwrap_err();
        assert!(why.contains("program is missing") && why.contains("active-request.json"));
        write_whole(&updates.journal, b"{}", 0o600).unwrap();
        let why = updates.check(true, false).unwrap_err();
        assert!(why.contains("program is missing") && why.contains("Keep all update files"));
        assert!(!why.contains("Move that item"));
        fs::rename(request, active).unwrap();
        let why = updates.check(true, true).unwrap_err();
        assert!(why.contains("Keep the request and the update journal together"));
        assert!(!why.contains("Move that item"));
        assert!(!updates.controller.join("owner-action.lock").exists());
    }
}
