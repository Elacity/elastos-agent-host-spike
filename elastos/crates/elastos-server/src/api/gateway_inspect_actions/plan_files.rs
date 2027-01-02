//! The one place that decides which files of the owner a plan may name.
//!
//! A plan names them as Home names them. The card says the name and the place.
//! After the owner's yes, only those names open, and only while they are still
//! the same files. A live ask of the agent stays on the agent's own folder.

use std::path::Path;

use elastos_common::held_path::{FileMark, HeldName, NameKind};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::super::store::{
    read_inspect_action_record, InspectActionRequestRecord, AGENT_PLAN_KIND,
};

const OWNER: &str = "localhost://Users/self/";
const OWN: &str = "localhost://UsersAI/self/";
const NOT_NAMED: &str = "plan_file_not_named";
const LINK: &str = "plan_file_link";
const MOVED: &str = "plan_file_moved";
const NOT_THERE: &str = "plan_file_not_there";
const FOLDER: &str = "plan_file_folder";
const UNSEEN: &str = "plan_file_unseen";
pub(crate) const OLDER: &str = "plan_file_older";
pub(super) const REPLACED: &str = "plan_file_replaced";
pub(super) const TOO_LARGE: &str = "plan_file_too_large";
const UNPROTECTED: &str = "principal_root_protection_required";

/// A place a plan may name: the agent's own folder, or the owner's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Named {
    Own { rest: String },
    Owner { rest: String },
}

/// The name a plan step uses, when it is a file step Home can show.
pub(crate) fn path_of(step: &Value) -> Option<&str> {
    if step["scheme"] != "localhost" {
        return None;
    }
    if !matches!(step["operation"].as_str(), Some("read" | "write")) {
        return None;
    }
    step["request"]["path"].as_str()
}

fn straight(rest: &str) -> bool {
    !rest.is_empty()
        && rest
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.contains('%'))
}

/// One part of an owner's file name that the card can show as it stands and
/// that the disk keeps under exactly this name. Hidden parts stay closed.
fn plain_part(part: &str) -> bool {
    let shown_as_is = format!("{part:?}") == format!("\"{part}\"");
    shown_as_is
        && part.trim() == part
        && !part.starts_with('.')
        && !part.ends_with('.')
        && !part.contains(['*', '?', ':', '#'])
}

/// Whether this address leads into a person's folder, however it is spelled.
fn leads_to_a_person(path: &str) -> bool {
    elastos_common::localhost::rooted_localhost_uri(path.trim())
        .is_some_and(|uri| uri == "localhost://Users" || uri.starts_with("localhost://Users/"))
}

fn computer_path(path: &str) -> bool {
    path.starts_with('/')
        || path.starts_with("file:")
        || path.contains('\\')
        || path.as_bytes().get(1) == Some(&b':')
}

/// The place this path names, or none when Home does not take it.
pub(crate) fn named(path: &str) -> Option<Named> {
    if computer_path(path) {
        return None;
    }
    let owner = |rest: &&str| straight(rest) && rest.split('/').all(plain_part);
    if let Some(rest) = path.strip_prefix(OWNER).filter(owner) {
        return Some(Named::Owner {
            rest: rest.to_string(),
        });
    }
    if let Some(rest) = path.strip_prefix(OWN).filter(|rest| straight(rest)) {
        return Some(Named::Own {
            rest: rest.to_string(),
        });
    }
    None
}

fn odd_part(path: &str) -> bool {
    path.split('/')
        .any(|part| matches!(part, "." | "..") || part.contains('%'))
}

/// Refuses a file step whose path is a computer path, another person's root,
/// or not a name Home uses for the owner.
pub(crate) fn check_step(step: &Value) -> anyhow::Result<()> {
    let Some(path) = path_of(step) else {
        let other = step["request"]["path"].as_str();
        if step["scheme"] == "localhost" && other.is_some_and(leads_to_a_person) {
            anyhow::bail!("an agent plan names a file as Home names it");
        }
        return Ok(());
    };
    if named(path).is_some() {
        return Ok(());
    }
    if computer_path(path) || leads_to_a_person(path) || odd_part(path) {
        anyhow::bail!("an agent plan names a file as Home names it");
    }
    Ok(())
}

fn name_and_place(rest: &str) -> (&str, &str) {
    match rest.rsplit_once('/') {
        Some((place, name)) => (name, place),
        None => (rest, ""),
    }
}

/// How the card names this path, or none when these words would not say it.
pub(crate) fn card_place(path: &str) -> Option<String> {
    match named(path)? {
        Named::Own { rest } => Some(format!("{rest:?} in the agent's own folder")),
        Named::Owner { rest } => {
            let (name, place) = name_and_place(&rest);
            let name = format!("{name:?}");
            if place.is_empty() {
                Some(format!(say!("server.name_in_your_folder"), name = name))
            } else {
                Some(format!(
                    say!("server.name_in_place"),
                    name = name,
                    place = place
                ))
            }
        }
    }
}

/// Whether this step reads or writes a file of the owner.
pub(crate) fn names_owner_file(step: &Value) -> bool {
    path_of(step).is_some_and(|path| matches!(named(path), Some(Named::Owner { .. })))
}

fn scoped_owner_uri(data_dir: &Path, owner_id: &str, path: &str) -> anyhow::Result<String> {
    let root = crate::auth::principal_stored_localhost_root(Some(data_dir), owner_id)
        .map_err(|why| anyhow::anyhow!(why))?;
    if !root.starts_with("localhost://Users/") {
        anyhow::bail!("the owner has no folder of a person");
    }
    let rest = path
        .strip_prefix("localhost://Users/self")
        .ok_or_else(|| anyhow::anyhow!("not an owner file"))?;
    Ok(format!("{root}{rest}"))
}

fn disk_path(data_dir: &Path, uri: &str) -> anyhow::Result<std::path::PathBuf> {
    elastos_common::localhost::rooted_localhost_fs_path(data_dir, uri)
        .ok_or_else(|| anyhow::anyhow!("invalid principal-root object path"))
}

fn folder_holds_a_link(disk: &Path) -> anyhow::Result<()> {
    let folder = if disk.is_dir() {
        disk
    } else {
        disk.parent().unwrap_or(disk)
    };
    for entry in std::fs::read_dir(folder)? {
        let kind = entry?.path().symlink_metadata()?;
        if kind.file_type().is_symlink() {
            anyhow::bail!("principal-root object path rejects symlink components");
        }
    }
    Ok(())
}

/// What stood at the name of an owner's file when the plan was handed in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Seen {
    /// This file, in this folder.
    File { folder: u64, file: FileMark },
    /// No file yet, in this folder.
    Nothing { folder: u64 },
    /// Home could not look at it then, so no later look matches.
    Unknown,
    /// A folder. A plan opens only files.
    Folder,
    /// The folder that the file is in was missing.
    NoFolder,
    /// A link at this name or on the way to it.
    Link,
    /// An earlier Home stored this plan without a look at the file.
    Older,
}

/// Marks every step of a plan that names a file of the owner. Such a plan
/// keeps what its steps find off the disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OwnerFiles {
    /// Makes the bound digest say nothing about the file to the agent.
    salt: String,
    /// The owner's file of this step as it was when the plan was handed in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seen: Option<Seen>,
}

impl OwnerFiles {
    /// The mark of the step `at` of `steps`, when the plan names an owner's file.
    pub(crate) fn of_step(
        data_dir: &Path,
        owner_id: &str,
        steps: &[Value],
        at: usize,
    ) -> Option<Self> {
        if !steps.iter().any(names_owner_file) {
            return None;
        }
        let step = steps.get(at)?;
        let seen = path_of(step)
            .filter(|_| names_owner_file(step))
            .map(|path| seen_now(data_dir, owner_id, path));
        Some(Self {
            salt: format!("{:032x}", rand::random::<u128>()),
            seen,
        })
    }

    /// What the binding of the step covers.
    pub(crate) fn bound(&self) -> String {
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        hex::encode(Sha256::digest(bytes))
    }
}

/// Whether this step belongs to a plan that names a file of the owner.
pub(crate) fn keeps_private(record: &InspectActionRequestRecord) -> bool {
    record.kind == AGENT_PLAN_KIND
        && (record.owner_files.is_some() || names_owner_file(&record.request))
}

fn seen_at(data_dir: &Path, disk: &Path) -> Seen {
    use std::io::{ErrorKind, Result};
    let look = || -> Result<Seen> {
        let relative = disk.strip_prefix(data_dir).map_err(std::io::Error::other)?;
        let folder = HeldName::hold(data_dir, relative.parent().unwrap_or(relative))?;
        match folder.kind()? {
            Some(NameKind::Folder) => {}
            Some(NameKind::Link) => return Ok(Seen::Link),
            _ => return Ok(Seen::NoFolder),
        }
        let Some(folder) = folder.mark()?.map(|mark| mark.written().0) else {
            return Ok(Seen::Unknown);
        };
        let held = HeldName::hold(data_dir, relative)?;
        Ok(match held.kind()? {
            None => Seen::Nothing { folder },
            Some(NameKind::File) => match held.mark()? {
                Some(file) => Seen::File { folder, file },
                None => Seen::Unknown,
            },
            Some(NameKind::Folder) => Seen::Folder,
            Some(NameKind::Link) => Seen::Link,
            Some(NameKind::Other) => Seen::Unknown,
        })
    };
    look().unwrap_or_else(|error| match error.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => Seen::NoFolder,
        // HeldName refuses a linked folder itself. OS errors have a number.
        ErrorKind::PermissionDenied if error.raw_os_error().is_none() => Seen::Link,
        _ => Seen::Unknown,
    })
}

fn seen_now(data_dir: &Path, owner_id: &str, path: &str) -> Seen {
    let files = crate::api::gateway::home_launch_auth_data_dir(data_dir);
    let disk = scoped_owner_uri(&files, owner_id, path).and_then(|uri| disk_path(&files, &uri));
    disk.map_or(Seen::Unknown, |disk| seen_at(&files, &disk))
}

/// Whether this named owner file is still the one the yes named.
fn still_there(data_dir: &Path, owner_id: &str, path: &str, operation: &str) -> anyhow::Result<()> {
    let files = crate::api::gateway::home_launch_auth_data_dir(data_dir);
    let data_dir = files.as_path();
    let uri = scoped_owner_uri(data_dir, owner_id, path)?;
    let disk = disk_path(data_dir, &uri)?;
    crate::object_store::guard_components(data_dir, &disk)?;
    folder_holds_a_link(&disk)?;
    if operation != "read" {
        return Ok(());
    }
    let kind = std::fs::symlink_metadata(&disk)?;
    if kind.file_type().is_symlink() {
        anyhow::bail!("principal-root object path rejects symlink components");
    }
    if !kind.is_file() {
        anyhow::bail!("the file is not there");
    }
    Ok(())
}

/// What dispatch needs to run a named owner file as the owner.
pub(crate) struct OwnerFile {
    pub(crate) path: String,
    pub(crate) operation: String,
    seen: Seen,
}

fn seen_of(record: &InspectActionRequestRecord) -> Seen {
    let Some(files) = record.owner_files.as_ref() else {
        return Seen::Older;
    };
    files.seen.clone().unwrap_or(Seen::Unknown)
}

/// The owner file this step names, when this very step was stored with that
/// name and that operation for this owner.
pub(crate) fn owner_file_of_step(
    data_dir: &Path,
    owner_id: &str,
    request_id: &str,
    step: &Value,
) -> Result<Option<OwnerFile>, &'static str> {
    let Some(path) = path_of(step) else {
        return Ok(None);
    };
    if !names_owner_file(step) {
        return Ok(None);
    }
    let record = read_inspect_action_record(data_dir, request_id).map_err(|_| NOT_NAMED)?;
    let stored = &record.request;
    if record.kind != AGENT_PLAN_KIND
        || record.principal_id != owner_id
        || path_of(stored) != Some(path)
        || stored["operation"] != step["operation"]
        || super::plain_step(stored, None, &Default::default()).is_none()
    {
        return Err(NOT_NAMED);
    }
    Ok(Some(OwnerFile {
        path: path.to_string(),
        operation: step["operation"].as_str().unwrap_or_default().to_string(),
        seen: seen_of(&record),
    }))
}

/// Whether the file, or the folder it is in, was already missing when the
/// plan was handed in.
fn never_there(file: &OwnerFile) -> bool {
    match file.seen {
        Seen::Nothing { .. } => file.operation == "read",
        Seen::NoFolder => true,
        _ => false,
    }
}

/// Whether this yes still opens the named owner file.
pub(crate) fn ready_owner_file(
    data_dir: &Path,
    owner_id: &str,
    file: &OwnerFile,
) -> Result<(), &'static str> {
    let looked = still_there(data_dir, owner_id, &file.path, &file.operation).map_err(|error| {
        let text = error.to_string();
        if text.contains("symlink") {
            LINK
        } else if never_there(file) {
            NOT_THERE
        } else {
            MOVED
        }
    });
    if looked == Err(LINK) {
        return looked;
    }
    match file.seen {
        Seen::Unknown => return Err(UNSEEN),
        Seen::Older => return Err(OLDER),
        _ => {}
    }
    let now = seen_now(data_dir, owner_id, &file.path);
    if file.seen == Seen::Folder && now == Seen::Folder {
        return Err(FOLDER);
    }
    looked?;
    let opens = matches!(file.seen, Seen::File { .. } | Seen::Nothing { .. });
    if !opens || now != file.seen {
        return Err(REPLACED);
    }
    Ok(())
}

/// Refuses a yes to a file that is no longer the one the card was made for.
/// A file that was never there, a folder, or a link, is refused when the step runs.
pub(crate) fn check_before_yes(
    data_dir: &Path,
    record: &InspectActionRequestRecord,
) -> anyhow::Result<()> {
    let Some(path) = path_of(&record.request).filter(|_| names_owner_file(&record.request)) else {
        return Ok(());
    };
    let file = OwnerFile {
        path: path.to_string(),
        operation: record.operation.clone(),
        seen: seen_of(record),
    };
    // The check of the agent's signature answers for a record without a mark.
    if record.owner_files.is_none() {
        return Ok(());
    }
    match ready_owner_file(data_dir, &record.principal_id, &file) {
        Err(code @ (REPLACED | MOVED | UNSEEN | OLDER)) => {
            anyhow::bail!(words_for(code).unwrap_or(code))
        }
        _ => Ok(()),
    }
}

/// What the owner reads when a step ended for one of these reasons.
pub(crate) fn said_after(record: &InspectActionRequestRecord) -> Option<&'static str> {
    let code = record.result.as_ref()?["code"].as_str()?;
    if !keeps_private(record) && code != OLDER {
        return None;
    }
    words_for(code)
}

/// A plan that its agent signed, and that an earlier Home kept without a mark.
#[derive(Debug)]
pub(crate) struct Older;

impl std::fmt::Display for Older {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(words_for(OLDER).unwrap_or(OLDER))
    }
}

impl std::error::Error for Older {}

fn words_for(code: &str) -> Option<&'static str> {
    match code {
        REPLACED => Some(say!("server.this_file_was_replaced_or_changed_after_the")),
        MOVED => Some(say!("server.this_file_or_its_folder_is_no_longer_in_its")),
        UNSEEN => Some(say!("server.home_could_not_look_at_this_file_when_the")),
        OLDER => Some(say!("server.this_plan_was_made_before_home_could_hold_to")),
        NOT_THERE => Some(say!("server.the_file_is_not_there")),
        FOLDER => Some(say!("server.this_is_a_folder_a_plan_opens_only_files")),
        TOO_LARGE => Some(say!("server.this_file_is_too_long_for_a_plan")),
        _ => None,
    }
}

/// The words for the owner's note on a plan that ended.
pub(crate) fn why_not(code: &str) -> Option<&'static str> {
    match code {
        REPLACED => Some(say!("server.the_file_was_replaced_or_changed_after_the")),
        MOVED => Some(say!("server.the_file_or_its_folder_is_no_longer_in_its")),
        UNSEEN => Some(say!("server.home_could_not_look_at_the_file_when_the")),
        OLDER => Some(say!("server.the_plan_was_made_before_home_could_hold_to")),
        NOT_THERE => Some(say!("server.the_file_is_not_there_2")),
        FOLDER => Some(say!("server.this_is_a_folder_and_a_plan_opens_only_files")),
        TOO_LARGE => Some(say!("server.the_file_is_too_long_for_a_plan")),
        _ => None,
    }
}

/// The one file that a step of a private plan reads or writes.
pub(crate) struct PlanFile<'a> {
    pub(crate) data_dir: &'a Path,
    pub(crate) principal_id: &'a str,
    pub(crate) localhost_root: &'a str,
    pub(crate) uri: &'a str,
    pub(crate) path: &'a Path,
}

impl PlanFile<'_> {
    /// Reads or writes this file for a step of a private plan. The look at the
    /// file and the read or write happen under one lock.
    pub(crate) fn used_by(
        &self,
        home: &Path,
        owner_id: &str,
        request_id: &str,
        operation: &str,
        request: &Value,
    ) -> Value {
        use crate::resource_bridge::{provider_error_result, provider_ok_result};
        let refused = |code: &str| {
            crate::resource_bridge::resource_error_response(code, "this plan cannot open that file")
        };
        let Ok(record) = read_inspect_action_record(home, request_id) else {
            return refused(NOT_NAMED);
        };
        if record.kind != AGENT_PLAN_KIND
            || record.principal_id != owner_id
            || record.operation != operation
            || !keeps_private(&record)
            || super::plain_step(&record.request, None, &Default::default()).is_none()
        {
            return refused(NOT_NAMED);
        }
        let owner_file = match owner_file_of_step(home, owner_id, request_id, &record.request) {
            Ok(owner_file) => owner_file,
            Err(code) => return refused(code),
        };
        match &owner_file {
            Some(named) => {
                let uri = scoped_owner_uri(self.data_dir, owner_id, &named.path);
                if self.principal_id != owner_id || uri.ok().as_deref() != Some(self.uri) {
                    return refused(NOT_NAMED);
                }
            }
            None => {
                let own = path_of(&record.request).and_then(|path| path.strip_prefix(OWN));
                let requester = record.requester_id.as_deref();
                let expected = own.map(|rest| format!("{}/{rest}", self.localhost_root));
                let agents = self.localhost_root.starts_with("localhost://UsersAI/");
                if !agents
                    || requester != Some(self.principal_id)
                    || expected.as_deref() != Some(self.uri)
                {
                    return refused(NOT_NAMED);
                }
            }
        }
        let same = || match &owner_file {
            Some(named) => ready_owner_file(home, owner_id, named),
            None => Ok(()),
        };
        let held = crate::object_store::HeldProtectedObject::hold(
            self.data_dir,
            self.principal_id,
            self.localhost_root,
            self.uri,
            self.path,
        );
        let Ok(held) = held else {
            return refused(same().err().unwrap_or(UNPROTECTED));
        };
        if let Err(code) = same() {
            return refused(code);
        }
        if operation == "read" {
            let opened_as = |metadata: &std::fs::Metadata| match &owner_file {
                Some(named) if !named.seen.is_opened(metadata) => Err(Replaced.into()),
                _ => Ok(()),
            };
            let most = super::MOST_FOUND_BYTES as u64;
            let bytes = match held.read_at_most(most, &opened_as) {
                Ok(bytes) => bytes,
                Err(error) if error.is::<crate::object_store::ProtectedObjectTooLarge>() => {
                    return refused(same().err().unwrap_or(TOO_LARGE));
                }
                Err(error) if error.is::<Replaced>() => return refused(REPLACED),
                Err(_) => {
                    if let Err(code) = same() {
                        return refused(code);
                    }
                    return provider_error_result("read_failed", "the file could not be read");
                }
            };
            if let Err(code) = same() {
                return refused(code);
            }
            return provider_ok_result(json!({"content": bytes, "size": bytes.len()}));
        }
        let Ok(content) = crate::resource_bridge::request_content_bytes(request) else {
            return refused("invalid_content");
        };
        match held.write(&content) {
            Ok(()) => provider_ok_result(json!({"bytes_written": content.len()})),
            Err(_) => provider_error_result("write_failed", "the file could not be written"),
        }
    }
}

#[derive(Debug)]
struct Replaced;

impl std::fmt::Display for Replaced {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(REPLACED)
    }
}

impl std::error::Error for Replaced {}

impl Seen {
    /// Whether the file that was opened is the one that was seen.
    fn is_opened(&self, metadata: &std::fs::Metadata) -> bool {
        let Seen::File { file, .. } = self else {
            return false;
        };
        #[cfg(unix)]
        {
            file.is_of(metadata)
        }
        #[cfg(not(unix))]
        {
            let _ = (file, metadata);
            false
        }
    }
}

/// What a record of a private plan keeps of a result: how it ended and how
/// many bytes it was. Nothing that a step found is kept.
fn kept_result(result: &Value) -> Value {
    let mut kept = serde_json::Map::new();
    let status = result["status"].as_str().filter(|status| {
        matches!(
            *status,
            "ok" | "error" | "refused" | "unknown" | "unresolved" | "not_sent"
        )
    });
    if let Some(status) = status {
        kept.insert("status".to_string(), json!(status));
    }
    let code = result["code"].as_str().filter(|code| {
        *code == "instance ended"
            || (!code.is_empty()
                && code.len() <= 64
                && code
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'))
    });
    if let Some(code) = code {
        kept.insert("code".to_string(), json!(code));
    }
    if result["reason"] == LOST_IN_RESTART {
        kept.insert("reason".to_string(), json!(LOST_IN_RESTART));
    }
    let mut data = serde_json::Map::new();
    for name in ["size", "bytes_written"] {
        if let Some(count) = result["data"][name].as_u64() {
            data.insert(name.to_string(), json!(count));
        }
    }
    if !data.is_empty() {
        kept.insert("data".to_string(), Value::Object(data));
    }
    Value::Object(kept)
}

pub(crate) const LOST_IN_RESTART: &str = "a dispatch cannot survive a restart";

/// Takes out of a record what a private plan found. `true`: something was there.
pub(crate) fn keep_private(record: &mut InspectActionRequestRecord) -> bool {
    if !keeps_private(record) {
        return false;
    }
    let Some(result) = record.result.as_ref() else {
        return false;
    };
    let kept = kept_result(result);
    if &kept == result {
        return false;
    }
    record.result = Some(kept);
    true
}

/// The bytes of a record as they go to the disk.
pub(crate) fn record_bytes(record: &InspectActionRequestRecord) -> anyhow::Result<Vec<u8>> {
    if keeps_private(record) && record.result.is_some() {
        let mut kept = record.clone();
        keep_private(&mut kept);
        return Ok(serde_json::to_vec_pretty(&kept)?);
    }
    Ok(serde_json::to_vec_pretty(record)?)
}

/// Marks the steps of plans that an earlier Home stored without this mark,
/// and takes out what they found. Answers which records changed.
pub(crate) fn mark_older(
    records: &mut [(std::path::PathBuf, InspectActionRequestRecord)],
) -> Vec<usize> {
    let plans: std::collections::HashSet<String> = records
        .iter()
        .filter(|(_, record)| keeps_private(record))
        .filter_map(|(_, record)| Some(record.part.as_ref()?.plan_id.clone()))
        .collect();
    let mut changed = Vec::new();
    for (at, (_, record)) in records.iter_mut().enumerate() {
        let older = record.kind == AGENT_PLAN_KIND
            && record.owner_files.is_none()
            && (names_owner_file(&record.request)
                || record
                    .part
                    .as_ref()
                    .is_some_and(|part| plans.contains(&part.plan_id)));
        if older {
            let binding = super::super::agent_plan::agent_plan_request_binding;
            let bound =
                record.request_binding.is_some() && record.request_binding == binding(record);
            record.owner_files = Some(OwnerFiles {
                salt: format!("{:032x}", rand::random::<u128>()),
                seen: names_owner_file(&record.request).then_some(Seen::Older),
            });
            // An earlier Home kept a plain digest of each text that a card showed.
            if let Some(part) = record.part.as_mut() {
                part.shown.clear();
            }
            if bound {
                record.request_binding = binding(record);
            }
        }
        if keep_private(record) || older {
            changed.push(at);
        }
    }
    changed
}

/// Runs this one invoke as the owner, with the named file on its ceiling.
pub(crate) fn act_as_owner(
    data_dir: &Path,
    owner_id: &str,
    file: &OwnerFile,
    principal_id: &mut Option<String>,
    principal_did: &mut Option<String>,
    manifest: &mut Vec<elastos_common::AuthorityBound>,
) {
    *principal_id = Some(owner_id.to_string());
    let files = crate::api::gateway::home_launch_auth_data_dir(data_dir);
    *principal_did = crate::principal_did::of_person(&files, owner_id)
        .ok()
        .flatten();
    manifest.push(ceiling_for(&file.path, &file.operation));
}

/// Opens this step as the owner when the plan named that file and it is still
/// the same one. The first `true`: this invoke runs as the owner. The second:
/// the plan of this step names a file of the owner.
pub(crate) fn open_named_owner_file(
    data_dir: &Path,
    owner_id: &str,
    request_id: &str,
    step: &Value,
    principal_id: &mut Option<String>,
    principal_did: &mut Option<String>,
    manifest: &mut Vec<elastos_common::AuthorityBound>,
) -> Result<(bool, bool), &'static str> {
    let Some(file) = owner_file_of_step(data_dir, owner_id, request_id, step)? else {
        let private = match read_inspect_action_record(data_dir, request_id) {
            Ok(record) => keeps_private(&record),
            Err(error) => is_corrupt(&error),
        };
        let id = step["request"]["request_id"].as_str().unwrap_or_default();
        if private
            && step["scheme"] == "model"
            && !elastos_model_contract::is_private_model_request(id)
        {
            return Err(NOT_NAMED);
        }
        return Ok((false, private));
    };
    ready_owner_file(data_dir, owner_id, &file)?;
    act_as_owner(
        data_dir,
        owner_id,
        &file,
        principal_id,
        principal_did,
        manifest,
    );
    Ok((true, true))
}

/// A record that is there and cannot be read. A step without a record is
/// one that only tests send.
fn is_corrupt(error: &anyhow::Error) -> bool {
    error.is::<serde_json::Error>()
        || error
            .downcast_ref::<std::io::Error>()
            .is_some_and(|error| error.kind() != std::io::ErrorKind::NotFound)
}

/// The ceiling this one invoke needs for the named owner file.
pub(crate) fn ceiling_for(path: &str, operation: &str) -> elastos_common::AuthorityBound {
    elastos_common::AuthorityBound {
        resource: path.to_string(),
        actions: Some(vec![match operation {
            "write" => elastos_common::AskAction::Write,
            _ => elastos_common::AskAction::Read,
        }]),
    }
}

/// Whether a model with this id runs outside this Home, also when its offer
/// does not say so: an outside service, or the model of another Home.
pub(crate) fn outside_home(offer_id: &str) -> bool {
    crate::api::model_provider_config::is_hosted_offer_id(offer_id)
        || offer_id.trim().starts_with("remote:")
}

/// Whether the question at `at` sends text of a file to a model outside this
/// Home. Text that an earlier step read can reach it through other steps too.
pub(crate) fn sends_file_text_outside(steps: &[Value], at: usize, outside: bool) -> bool {
    let Some((question, earlier)) = steps.get(..=at).and_then(<[Value]>::split_last) else {
        return false;
    };
    let read = |step: &Value| path_of(step).is_some() && step["operation"] == "read";
    let uses_earlier = question["request"]["from_steps"]
        .as_array()
        .is_some_and(|from| !from.is_empty());
    outside && super::asks_model(question) && uses_earlier && earlier.iter().any(read)
}

/// Refuses a plan that names a file of the owner, or sends file text out of
/// this Home, when the card could not say all of it in plain words.
pub(crate) fn check_card(records: &[InspectActionRequestRecord]) -> anyhow::Result<()> {
    let matters = records.iter().any(|record| {
        names_owner_file(&record.request)
            || record.model.as_ref().is_some_and(|model| model.leaves_home)
    });
    let plain = |record: &InspectActionRequestRecord| {
        super::plain_step(&record.request, record.model.as_ref(), &Default::default()).is_some()
    };
    if matters && !records.iter().all(plain) {
        anyhow::bail!("an agent plan with these files must be one that its card says in full");
    }
    if records.iter().any(keeps_private) {
        check_private(records)?;
    }
    Ok(())
}

/// A plan with a file of the owner uses only the owner's and the agent's
/// files, and names a file of the owner that it writes only once.
fn check_private(records: &[InspectActionRequestRecord]) -> anyhow::Result<()> {
    let mut owners: Vec<(String, Option<u64>, bool)> = Vec::new();
    for record in records {
        let step = &record.request;
        if super::asks_model(step) {
            continue;
        }
        let Some(place) = path_of(step).and_then(named) else {
            anyhow::bail!("an agent plan with a file of the owner uses only the owner's and the agent's files");
        };
        let Named::Owner { rest } = place else {
            continue;
        };
        let writes = record.operation == "write";
        let name = rest.to_lowercase();
        let number = match seen_of(record) {
            Seen::File { file, .. } => Some(file.written().0),
            _ => None,
        };
        let again = owners.iter().find(|(other, other_number, wrote)| {
            (*wrote || writes)
                && (other.to_lowercase() == name || (number.is_some() && *other_number == number))
        });
        match again {
            Some((other, _, _)) if *other != rest && other.to_lowercase() == name => {
                anyhow::bail!("an agent plan names a file of the owner that it writes only once, and names that differ only in upper and lower case count as one");
            }
            Some(_) => {
                anyhow::bail!("an agent plan names a file of the owner that it writes only once");
            }
            None => owners.push((rest, number, writes)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(path: &str) -> Value {
        json!({"scheme": "localhost", "operation": "read", "request": {"path": path}})
    }

    #[test]
    fn a_plan_may_name_the_owners_file_as_home_names_it() {
        let path = "localhost://Users/self/Documents/Q4/report-a.txt";
        assert_eq!(
            named(path),
            Some(Named::Owner {
                rest: "Documents/Q4/report-a.txt".into()
            })
        );
        check_step(&read(path)).unwrap();
        assert_eq!(
            card_place(path).as_deref(),
            Some("\"report-a.txt\" in Documents/Q4")
        );
    }

    #[test]
    fn a_computer_path_is_refused() {
        for path in [
            "/Users/alice/Documents/report-a.txt",
            "file:///Users/alice/Documents/report-a.txt",
            "C:\\Users\\alice\\Documents\\report-a.txt",
        ] {
            assert!(named(path).is_none(), "{path}");
            assert!(check_step(&read(path)).is_err(), "{path}");
        }
    }

    #[test]
    fn another_persons_root_is_refused() {
        let path = "localhost://Users/abcd/Documents/report-a.txt";
        assert!(named(path).is_none());
        assert!(check_step(&read(path)).is_err());
    }

    #[test]
    fn an_owners_file_has_one_plain_spelling() {
        for path in [
            "localhost://Users/self/Documents/report-a.txt ",
            "localhost://Users/self/ Documents/report-a.txt",
            "localhost://Users/self/Documents\nReads: x/report-a.txt",
            "localhost://Users/self/Documents/\u{202e}txt.a",
            "localhost://Users/self/Documents/*",
            "localhost://Users/self/.AppData/notes/a",
            "localhost://Users/self/.appdata/notes/a",
            "Users/self/Documents/report-a.txt",
            "localhost:// Users/self/Documents/report-a.txt",
        ] {
            assert!(named(path).is_none(), "{path:?}");
            assert!(check_step(&read(path)).is_err(), "{path:?}");
        }
        let delete = json!({"scheme": "localhost", "operation": "delete",
            "request": {"path": "localhost://Users/self/Documents/report-a.txt"}});
        assert!(check_step(&delete).is_err());
    }

    #[test]
    fn a_step_opens_only_the_file_and_the_operation_that_it_was_stored_with() {
        let dir = tempfile::tempdir().unwrap();
        let folder = read("localhost://Users/self/Documents/Q4");
        let report = read("localhost://Users/self/Documents/Q4/report-a.txt");
        let created = super::super::super::submit_pending_agent_plan(
            dir.path(),
            "person:local:owner",
            "agent:v2:0123456789abcdef0123456789abcdef",
            "capsule:agent-host",
            "session:agent-1",
            &json!({ "steps": [folder, report] }),
            crate::auth::now_ts(),
        )
        .unwrap();
        let id = created["request_ids"][0].as_str().unwrap();
        let open = |owner: &str, step: &Value| {
            owner_file_of_step(dir.path(), owner, id, step).map(|file| file.is_some())
        };
        assert_eq!(open("person:local:owner", &folder), Ok(true));
        assert_eq!(open("person:local:owner", &report), Err(NOT_NAMED));
        assert_eq!(open("person:local:other", &folder), Err(NOT_NAMED));
        let mut write = folder.clone();
        write["operation"] = json!("write");
        assert_eq!(open("person:local:owner", &write), Err(NOT_NAMED));
        let third = read("localhost://Users/self/Documents/Q3/report-c.txt");
        assert_eq!(open("person:local:owner", &third), Err(NOT_NAMED));
    }

    #[cfg(unix)]
    #[test]
    fn a_look_tells_a_missing_folder_a_link_and_a_failed_look_apart() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let at = |rest: &str| seen_at(dir.path(), &dir.path().join(rest));
        std::fs::create_dir(dir.path().join("real")).unwrap();
        std::fs::write(dir.path().join("real/a.txt"), b"A").unwrap();
        symlink("real", dir.path().join("way")).unwrap();
        symlink("a.txt", dir.path().join("real/end")).unwrap();
        assert_eq!(at("none/a.txt"), Seen::NoFolder);
        assert_eq!(at("none/deeper/a.txt"), Seen::NoFolder);
        assert_eq!(at("real/a.txt/b.txt"), Seen::NoFolder);
        assert_eq!(at("real/a.txt/b/c.txt"), Seen::NoFolder);
        assert_eq!(at("way/a.txt"), Seen::Link);
        assert_eq!(at("way/deeper/a.txt"), Seen::Link);
        assert_eq!(at("real/end"), Seen::Link);
        assert_eq!(at("real"), Seen::Folder);
        assert_eq!(at(&format!("real/{}", "n".repeat(300))), Seen::Unknown);
    }

    #[test]
    fn owner_file_text_to_an_outside_model_is_marked() {
        let steps = [
            read("localhost://Users/self/Documents/Q4/report-a.txt"),
            json!({"scheme": "model", "operation": "ask",
                "request": {"question": "Sum up.", "from_steps": [1]}}),
        ];
        assert!(sends_file_text_outside(&steps, 1, true));
        assert!(!sends_file_text_outside(&steps, 1, false));
        assert!(!sends_file_text_outside(&steps, 0, true));
        let own = [
            read("localhost://UsersAI/self/Documents/task.txt"),
            steps[1].clone(),
        ];
        assert!(sends_file_text_outside(&own, 1, true));
        assert!(outside_home("model:openrouter"));
        assert!(outside_home("remote:grant:near"));
        assert!(!outside_home("near"));
    }
}
