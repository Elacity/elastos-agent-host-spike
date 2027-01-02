//! Files that a person shares with one contact.
//!
//! One share is one version of one file for one person. It has a record of its
//! own beside the publications for all contacts, and a stored copy of its own,
//! so the end of one share never takes away another. The records are kept in
//! one folder for each file. A Runtime that does not know them serves nothing
//! of what they name.

use super::*;

const SCHEMA: &str = "elastos.library.person-share/v1";
const SHARED_WITH_DIR: &str = "SharedWith";
/// What one person shares with single contacts at one time. Home reads the
/// index of it for each request of another Home, so it stays short.
const MOST_SHARES: usize = 1_000;
/// How long a share that ended answers for the request that made it.
const REMEMBER_ENDED_SECS: u64 = 7 * 24 * 60 * 60;

/// One version of one file, shared with one contact.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PersonShare {
    schema: String,
    /// Named by the request that made it, so the same request finds it again.
    share_id: String,
    pub(crate) object_uri: String,
    /// The name of the file as the message says it.
    pub(crate) name: String,
    pub(crate) size_bytes: u64,
    pub(crate) revision: String,
    pub(crate) cid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stored_root: Option<String>,
    /// The Profile of the person who can open it.
    pub(crate) person: String,
    /// The name of that person when the file was shared.
    pub(crate) person_name: String,
    pub(crate) shared_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ended_at: Option<u64>,
    #[serde(default)]
    copy_released: bool,
}

impl PersonShare {
    fn is_active(&self) -> bool {
        self.ended_at.is_none()
    }

    fn lost_its_file(&self, data_dir: &Path) -> bool {
        matches!(library_file_is_there(data_dir, &self.object_uri), Ok(false))
    }

    fn reader(&self, principal_id: &str) -> Reader {
        Reader {
            principal_id: principal_id.to_string(),
            reader: reader_name(principal_id, &self.person),
            cid: self.cid.clone(),
            file_uri: self.object_uri.clone(),
        }
    }
}

/// One line of the index: who shared what with whom. The contact stands there
/// as a digest, since the index is plain while the contacts are not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Reader {
    pub(super) principal_id: String,
    reader: String,
    pub(super) cid: String,
    /// As for all contacts: it is served only while the file is in its place.
    file_uri: String,
}

impl Reader {
    pub(super) fn reads(&self, cid: &str) -> bool {
        self.cid == cid
    }

    pub(super) fn has_its_file(&self, data_dir: &Path) -> bool {
        library_file_is_there(data_dir, &self.file_uri).unwrap_or(false)
    }

    pub(super) fn is_from(&self, principal_id: &str) -> bool {
        self.principal_id == principal_id
    }

    pub(super) fn is(&self, principal_id: &str, profile_did: &str) -> bool {
        self.is_from(principal_id) && self.reader == reader_name(principal_id, profile_did)
    }
}

fn reader_name(principal_id: &str, profile_did: &str) -> String {
    let named = format!("elastos.library.reader/v1\n{principal_id}\n{profile_did}");
    hex::encode(Sha256::digest(named.as_bytes()))
}

fn index_key(principal_id: &str, share_id: &str) -> String {
    hex::encode(Sha256::digest(format!("{principal_id}\n{share_id}")))
}

fn all_shares_uri(context: &LibraryContext<'_>) -> String {
    let root = context.root();
    format!("{root}/{LIBRARY_RUNTIME_DIR}/{SHARED_WITH_DIR}")
}

fn shares_uri(context: &LibraryContext<'_>, object_uri: &str) -> String {
    let file = hex::encode(Sha256::digest(object_uri.as_bytes()));
    format!("{}/{file}", all_shares_uri(context))
}

fn share_uri(context: &LibraryContext<'_>, object_uri: &str, share_id: &str) -> String {
    format!("{}/{share_id}.json", shares_uri(context, object_uri))
}

/// Where the note of the copy of an ended share lies. While a copy is made, its
/// note is at [`storing_note_uri`], as for a publication.
fn ended_note_uri(context: &LibraryContext<'_>, share_id: &str) -> String {
    let root = context.root();
    format!("{root}/{LIBRARY_RUNTIME_DIR}/Retained/{share_id}.json")
}

/// The note names the copy for the next start. Of a share that has ended, it
/// says that the copy has to go.
fn copy_note(share: &PersonShare) -> LibraryPublishRecord {
    LibraryPublishRecord {
        schema: "elastos.library.publish-record/v1".to_string(),
        object_uri: share.object_uri.clone(),
        cid: share.cid.clone(),
        published_at: share.shared_at,
        unpublished_at: share.ended_at,
        shared_at: None,
        share_policy: None,
        share_grants: Vec::new(),
        content_security: default_publish_content_security(),
        receipt: Value::Null,
        availability: json!({"status": "storing"}),
        listing_uri: None,
        quorum_listing_confirmation: None,
        revision: Some(share.revision.clone()),
        publication_id: Some(share.share_id.clone()),
        stored_root: share.stored_root.clone(),
        size_bytes: Some(share.size_bytes),
    }
}

/// The one name of the object at `uri`, which its records are found by.
pub(crate) fn object_uri(context: &LibraryContext<'_>, uri: &str) -> anyhow::Result<String> {
    clean_library_uri(context.root(), uri)
        .map_err(|_| library_unsupported("not_allowed_here", PUBLISH_NOT_ALLOWED_HERE))
}

/// The active shares of one file, the newest first.
pub(crate) fn of_file(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    object_uri: &str,
) -> anyhow::Result<Vec<PersonShare>> {
    let folder = shares_uri(context, object_uri);
    let kept = read_runtime_json_dir_in_context::<PersonShare>(data_dir, context, &folder)?;
    Ok(newest_first(kept))
}

fn newest_first(kept: Vec<PersonShare>) -> Vec<PersonShare> {
    let mut active: Vec<_> = kept.into_iter().filter(PersonShare::is_active).collect();
    active.sort_by(|a, b| {
        let newer = b.shared_at.cmp(&a.shared_at);
        newer.then_with(|| a.share_id.cmp(&b.share_id))
    });
    active
}

/// The names of the people who can open one file, for a list of files. A file
/// whose shares cannot be read is still listed.
pub(super) fn names(data_dir: &Path, context: &LibraryContext<'_>, uri: &str) -> Vec<String> {
    let shares = of_file(data_dir, context, uri).unwrap_or_default();
    let mut seen = BTreeSet::new();
    let people = shares.into_iter();
    let people = people.filter(|share| seen.insert(share.person.clone()));
    people.map(|share| share.person_name).collect()
}

/// Every active share of this person, the newest first.
pub(crate) fn all(
    data_dir: &Path,
    context: &LibraryContext<'_>,
) -> anyhow::Result<Vec<PersonShare>> {
    let folder = all_shares_uri(context);
    let files = match rooted_localhost_fs_path(data_dir, &folder).map(fs::read_dir) {
        Some(Ok(entries)) => entries
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .collect(),
        _ => Vec::new(),
    };
    let mut kept = Vec::new();
    for file in files {
        let folder = format!("{folder}/{file}");
        kept.extend(read_runtime_json_dir_in_context::<PersonShare>(
            data_dir, context, &folder,
        )?);
    }
    Ok(newest_first(kept))
}

/// The lines of the index for `principal_id`, from their records alone.
pub(super) fn readers_of(
    data_dir: &Path,
    principal_id: &str,
) -> anyhow::Result<Vec<(String, Reader)>> {
    let Ok(context) = LibraryContext::existing(data_dir, principal_id) else {
        // The publish records of this person say why.
        return Ok(Vec::new());
    };
    let shares = all(data_dir, &context)?.into_iter();
    Ok(shares
        .filter(|share| !share.lost_its_file(data_dir))
        .map(|share| {
            let key = index_key(principal_id, &share.share_id);
            (key, share.reader(principal_id))
        })
        .collect())
}

fn set_index(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    share: &PersonShare,
) -> anyhow::Result<PublishedIndexWrite> {
    let principal_id = context.principal_id();
    let key = index_key(principal_id, &share.share_id);
    update_published_index(data_dir, |index| {
        if share.is_active() {
            let reader = share.reader(principal_id);
            index.kept_for.note_reader(&reader);
            index.people.insert(key, reader);
        } else {
            index.people.remove(&key);
        }
    })
}

/// A share that ends leaves the index before its record changes, and one that
/// starts joins it after: a crash in between serves less, never more.
fn write(data_dir: &Path, context: &LibraryContext<'_>, share: &PersonShare) -> anyhow::Result<()> {
    let uri = share_uri(context, &share.object_uri, &share.share_id);
    let _withdrawal;
    if !share.is_active() {
        _withdrawal = set_index(data_dir, context, share)?;
    }
    write_runtime_json_with_root_in_context(data_dir, context, &uri, share)?;
    if share.is_active() {
        stop_before_publish_index()?;
        set_index(data_dir, context, share)?;
    }
    Ok(())
}

/// Update readers in one index write. Return only the entries actually
/// removed so a failed move can restore exactly those readers.
fn update_readers(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    withdraw: &[PersonShare],
    keep: &[PersonShare],
) -> anyhow::Result<Vec<(String, Reader)>> {
    let mut removed = Vec::new();
    if !withdraw.is_empty() || !keep.is_empty() {
        let principal = context.principal_id();
        update_published_index(data_dir, |index| {
            for share in withdraw {
                let key = index_key(principal, &share.share_id);
                if let std::collections::btree_map::Entry::Occupied(entry) = index.people.entry(key)
                {
                    if entry.get().file_uri == share.object_uri {
                        removed.push(entry.remove_entry());
                    }
                }
            }
            // A file may have returned since the startup index was rebuilt.
            for share in keep {
                let key = index_key(principal, &share.share_id);
                index
                    .people
                    .entry(key)
                    .or_insert_with(|| share.reader(principal));
            }
        })?;
    }
    Ok(removed)
}

fn remove_records(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    shares: &[PersonShare],
) -> anyhow::Result<()> {
    for share in shares {
        let uri = share_uri(context, &share.object_uri, &share.share_id);
        remove_runtime_file(data_dir, &uri)?;
    }
    Ok(())
}

/// Keep the ended request and the stored copy when the original file is gone.
pub(super) fn end_missing(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    mut share: PersonShare,
) -> anyhow::Result<()> {
    share.ended_at = Some(now_ts());
    write(data_dir, context, &share)
}

/// A previous move may have stopped after removing the file. Its shares end, and
/// a request that is sent again hears so. They stay if Home cannot tell whether
/// the file is still there.
#[cfg(unix)]
pub(super) fn end_without_a_file(
    data_dir: &Path,
    context: &LibraryContext<'_>,
) -> anyhow::Result<()> {
    let (missing, kept): (Vec<_>, Vec<_>) = all(data_dir, context)?
        .into_iter()
        .partition(|share| share.lost_its_file(data_dir));
    update_readers(data_dir, context, &missing, &kept)?;
    for share in missing {
        end_missing(data_dir, context, share)?;
    }
    Ok(())
}

const MOVING_DIR: &str = "Moving";

/// Where the shares of a file go while it moves. It is there from before the file
/// goes until the last record is at the new name.
#[derive(Debug, Serialize, Deserialize)]
struct MovingShares {
    from_uri: String,
    to_uri: String,
    /// As their records said it at the old name. They end together, once Home finds the
    /// file at neither name.
    shares: Vec<PersonShare>,
}

fn moving_folder(context: &LibraryContext<'_>) -> String {
    let root = context.root();
    format!("{root}/{LIBRARY_RUNTIME_DIR}/{MOVING_DIR}")
}

/// Named by the new place. An earlier move to it is finished before a new one.
fn moving_uri(context: &LibraryContext<'_>, to_uri: &str) -> String {
    let file = hex::encode(Sha256::digest(to_uri.as_bytes()));
    format!("{}/{file}.json", moving_folder(context))
}

/// Whether Library's own file is there. A look that fails says neither.
fn is_there(data_dir: &Path, uri: &str) -> anyhow::Result<bool> {
    let path =
        rooted_localhost_fs_path(data_dir, uri).ok_or_else(|| anyhow!("invalid Library path"))?;
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Goes on with a move that stopped: the shares follow their file. Where the file
/// had not left its old name, its records there are right, and only the note goes.
/// Where it is gone from both, its shares end. The answer is whether it had left.
fn finish_move(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    note_uri: &str,
) -> anyhow::Result<bool> {
    let mut note: MovingShares =
        read_runtime_json_with_root_in_context(data_dir, context, note_uri)?;
    let at = |uri: &str, share: &PersonShare| share_uri(context, uri, &share.share_id);
    let mut ended = note.shares.iter().any(|share| !share.is_active());
    // The records go after the file did, so one that is gone says that it went. A
    // file at the old name is another one then.
    let mut gone = Vec::new();
    for share in &note.shares {
        gone.push(!is_there(data_dir, &at(&note.from_uri, share))?);
    }
    let left = ended || gone.contains(&true) || !library_file_is_there(data_dir, &note.from_uri)?;
    if left {
        if !ended && !library_file_is_there(data_dir, &note.to_uri)? {
            // The note says so before the first record does. After a stop between two
            // records all shares end, whatever has one of the names by then.
            let now = now_ts();
            for share in &mut note.shares {
                share.ended_at = Some(now);
            }
            write_runtime_json_with_root_in_context(data_dir, context, note_uri, &note)?;
            ended = true;
        }
        if !ended {
            remove_records(data_dir, context, &note.shares)?;
        }
        for mut share in note.shares {
            // The request can come again for either name, and it stays ended.
            if ended {
                write(data_dir, context, &share)?;
            }
            let recorded = at(&note.to_uri, &share);
            // The move wrote this one before it stopped. It counts as it is there, since
            // it may have ended, and it may not be served yet. A damaged one serves nobody.
            if !ended && is_there(data_dir, &recorded)? {
                let Ok(there) =
                    read_runtime_json_with_root_in_context(data_dir, context, &recorded)
                else {
                    continue;
                };
                share = there;
            }
            share.object_uri = note.to_uri.clone();
            write(data_dir, context, &share)?;
        }
    }
    remove_runtime_file(data_dir, note_uri)?;
    Ok(left)
}

/// An earlier move to or from one of these names may have stopped before the shares
/// followed their file. They do so before anything else gets the name, or is done with
/// it. A note that cannot be read does not hold up what the person does now. The answer
/// is the new name of a file that had left one of these.
pub(super) fn finish_moves_of(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uris: &[&str],
) -> Option<String> {
    let of_these = |uri: &String| uris.contains(&uri.as_str());
    let finish = |note_uri: &str| -> anyhow::Result<Option<String>> {
        let note: MovingShares =
            read_runtime_json_with_root_in_context(data_dir, context, note_uri)?;
        if !of_these(&note.from_uri) && !of_these(&note.to_uri) {
            return Ok(None);
        }
        let left = finish_move(data_dir, context, note_uri)?;
        Ok((left && of_these(&note.from_uri)).then_some(note.to_uri))
    };
    let wait = |error: anyhow::Error| {
        tracing::warn!(%error, "library: shares wait to follow their file");
    };
    let mut new_name = None;
    let notes = moving_notes(data_dir, context).map_err(wait);
    for note_uri in notes.unwrap_or_default() {
        let found = finish(&note_uri).map_err(wait).unwrap_or_default();
        new_name = found.or(new_name);
    }
    new_name
}

/// Before a new file gets the name `uri`: the shares of the one that was there follow
/// it, or end with it.
pub(super) fn free_the_name(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
) -> anyhow::Result<()> {
    if !library_file_is_there(data_dir, uri)? {
        finish_moves_of(data_dir, context, &[uri]);
    }
    Ok(())
}

fn moving_notes(data_dir: &Path, context: &LibraryContext<'_>) -> anyhow::Result<Vec<String>> {
    let folder = moving_folder(context);
    let names = runtime_json_names(data_dir, &folder)?.into_iter();
    Ok(names.map(|name| format!("{folder}/{name}")).collect())
}

/// The caller holds `PUBLICATIONS`. A move that cannot be finished now keeps its note,
/// and the answer names the file that its shares wait to follow.
pub(super) fn finish_moves(
    data_dir: &Path,
    context: &LibraryContext<'_>,
) -> anyhow::Result<Vec<String>> {
    let mut waiting = Vec::new();
    for note_uri in moving_notes(data_dir, context)? {
        if let Err(error) = finish_move(data_dir, context, &note_uri) {
            tracing::warn!(%error, "library: shares wait to follow their file");
            let note: anyhow::Result<MovingShares> =
                read_runtime_json_with_root_in_context(data_dir, context, &note_uri);
            waiting.extend(note.ok().map(|note| note.to_uri));
        }
    }
    Ok(waiting)
}

/// Whether a share with one person still has the copy that a note names, which it
/// pinned under its own id: an active share, also while its file moves, or with
/// `ended_too` one that kept the copy because its file was gone. A record that
/// cannot be read could be that one.
#[cfg(unix)]
pub(super) fn names_copy(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    share_id: &str,
    ended_too: bool,
) -> anyhow::Result<bool> {
    if share_id.is_empty() || !share_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Ok(false);
    }
    let folder = all_shares_uri(context);
    let path = rooted_localhost_fs_path(data_dir, &folder)
        .ok_or_else(|| anyhow!("invalid Library path"))?;
    match fs::read_dir(path) {
        Ok(files) => {
            for file in files {
                let file = file?;
                // Home keeps the records of a file in a folder. Whatever else a
                // program of the computer left here names no copy.
                if !file.file_type()?.is_dir() {
                    continue;
                }
                let file = file.file_name().to_string_lossy().into_owned();
                let uri = format!("{folder}/{file}/{share_id}.json");
                if !is_there(data_dir, &uri)? {
                    continue;
                }
                let share: PersonShare =
                    read_runtime_json_with_root_in_context(data_dir, context, &uri)
                        .context("the record of a share is unreadable")?;
                if share.is_active() || ended_too {
                    return Ok(true);
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    for note_uri in moving_notes(data_dir, context)? {
        let note: MovingShares =
            read_runtime_json_with_root_in_context(data_dir, context, &note_uri)?;
        let has =
            |share: &PersonShare| share.share_id == share_id && (share.is_active() || ended_too);
        if note.shares.iter().any(has) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Withdraw every reader before the file moves. Clear every old record before
/// writing the first new one so a failed write leaves the old name free. A note
/// names the shares from before the file goes, so a stop loses none of them.
pub(super) fn follow_file(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    from_uri: &str,
    to_uri: &str,
    move_file: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    finish_moves_of(data_dir, context, &[from_uri, to_uri]);
    let shares = of_file(data_dir, context, from_uri)?;
    if shares.is_empty() {
        return move_file();
    }
    let note_uri = moving_uri(context, to_uri);
    let note = MovingShares {
        from_uri: from_uri.to_string(),
        to_uri: to_uri.to_string(),
        shares: shares.clone(),
    };
    write_runtime_json_with_root_in_context(data_dir, context, &note_uri, &note)?;
    let removed = update_readers(data_dir, context, &shares, &[])?;
    let moved = move_file();
    if moved.is_err() && !matches!(library_file_is_there(data_dir, from_uri), Ok(false)) {
        if !removed.is_empty() {
            if let Err(error) =
                update_published_index(data_dir, |index| index.people.extend(removed))
            {
                tracing::warn!(%error, "library: readers could not be restored after a failed move");
            }
        }
        // The file is where it was, and so are its records.
        if matches!(library_file_is_there(data_dir, from_uri), Ok(true)) {
            drop_copy_note(data_dir, &note_uri);
        }
        return moved;
    }
    remove_records(data_dir, context, &shares)?;
    moved?;
    for mut share in shares {
        share.object_uri = to_uri.to_string();
        stop_before_new_publish_record()?;
        write(data_dir, context, &share)?;
    }
    drop_copy_note(data_dir, &note_uri);
    Ok(())
}

/// What Home shows of a file before a person shares it.
#[derive(Debug, Clone)]
pub(crate) struct FileToShare {
    pub(crate) uri: String,
    pub(crate) name: String,
    pub(crate) size_bytes: u64,
    pub(crate) mime: String,
    pub(crate) revision: String,
}

/// The file at `uri` as it is now, or why it cannot be shared.
pub(crate) fn file_to_share(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
) -> anyhow::Result<FileToShare> {
    read_to_share(data_dir, context, uri, None).map(|(file, _)| file)
}

fn read_to_share(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
    if_revision: Option<&str>,
) -> anyhow::Result<(FileToShare, Vec<u8>)> {
    let target = library_target_in_context(data_dir, context, &object_uri(context, uri)?)?;
    let (bytes, revision) = read_publish_source(data_dir, context, &target, if_revision)?;
    let object = library_object_in_context(data_dir, context, &target.uri)?;
    // Protected content opens with a right somebody bought, not with a share.
    let metadata = object.metadata.as_ref();
    if metadata.is_some_and(|metadata| metadata["protected_content"].is_object()) {
        return Err(library_unsupported(
            "protected",
            say!("server.protected_files_cant_be_shared"),
        ));
    }
    let file = FileToShare {
        uri: target.uri,
        name: object.name,
        size_bytes: bytes.len() as u64,
        mime: object.mime,
        revision,
    };
    Ok((file, bytes))
}

pub(crate) struct NewShare<'a> {
    pub(crate) request_id: &'a str,
    pub(crate) uri: &'a str,
    pub(crate) if_revision: Option<&'a str>,
    pub(crate) person: &'a str,
    pub(crate) person_name: &'a str,
}

/// Lets one contact open the version of a file that is there now. The same
/// request, or the same version for the same person again, is one share. A
/// share that has ended stays ended for its request. The answer says whether
/// this call made it.
pub(crate) async fn share(
    data_dir: &Path,
    registry: &ProviderRegistry,
    context: &LibraryContext<'_>,
    new: NewShare<'_>,
) -> anyhow::Result<(PersonShare, bool)> {
    context.guard_mutation()?;
    if crate::carrier::is_trusted_source_runtime(data_dir) {
        // Such a Home answers every reader of what it has stored.
        return Err(library_refusal(
            "for_everybody",
            say!("server.this_home_serves_everybody"),
        ));
    }
    let _serialized = PUBLICATIONS.lock().await;
    let principal_id = context.principal_id();
    let uri = &object_uri(context, new.uri)?;
    finish_moves_of(data_dir, context, &[uri]);
    let share_id = {
        let asked = format!("{principal_id}\n{}\n{}", new.request_id, new.person);
        hex::encode(Sha256::digest(asked.as_bytes()))[..32].to_string()
    };
    let folder = shares_uri(context, uri);
    let kept = read_runtime_json_dir_in_context::<PersonShare>(data_dir, context, &folder)?;
    if let Some(made) = kept.iter().find(|share| share.share_id == share_id) {
        return match made.is_active() {
            true => Ok((made.clone(), false)),
            false => Err(library_refusal(
                "withdrawn",
                say!("server.this_file_is_no_longer_shared_with_this"),
            )),
        };
    }
    let (file, bytes) = read_to_share(data_dir, context, uri, new.if_revision)?;
    let same = |share: &&PersonShare| {
        share.is_active() && share.person == new.person && share.revision == file.revision
    };
    if let Some(shared) = kept.iter().find(same) {
        return Ok((shared.clone(), false));
    }
    let index = {
        let _guard = PUBLISHED_INDEX_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        load_published_index(data_dir)?
    };
    let shared = index.people.values();
    if shared.filter(|reader| reader.is_from(principal_id)).count() >= MOST_SHARES {
        return Err(library_refusal(
            "too_many_shares",
            say!("server.stop_sharing_something_first"),
        ));
    }
    let mut share = PersonShare {
        schema: SCHEMA.to_string(),
        share_id,
        object_uri: file.uri,
        name: file.name,
        size_bytes: file.size_bytes,
        revision: file.revision,
        cid: String::new(),
        stored_root: None,
        person: new.person.to_string(),
        person_name: new.person_name.to_string(),
        shared_at: now_ts(),
        ended_at: None,
        copy_released: false,
    };
    // The note names the copy until the record does, as for a publication.
    let note = storing_note_uri(context, &share.share_id);
    note_stored_copy(data_dir, context, &note, &copy_note(&share))
        .map_err(|_| library_refusal("unavailable", PUBLISH_UNAVAILABLE))?;
    let request = local_pin_request(context, &share.name, &share.share_id, &bytes);
    drop(bytes);
    // M0R3-F6: the pin and its record are one step for a pool's Stop.
    let pin_and_record = crate::protected_content_runtime::lock_host_share_writes().await;
    let copy = pin_on_this_home(registry, request).await?;
    share.cid = copy.cid;
    share.stored_root = copy.stored_root;
    share.shared_at = now_ts();
    stop_before_new_publish_record()?;
    write(data_dir, context, &share)?;
    drop_copy_note(data_dir, &note);
    drop(pin_and_record);
    tell(data_dir, context, "share_with_person", &share.object_uri);
    Ok((share, true))
}

/// Ends what one person can open of one file: every version that was shared
/// with them. It works for a file that is gone, too. The answer is how many
/// shares ended.
pub(crate) async fn stop(
    data_dir: &Path,
    registry: &Arc<ProviderRegistry>,
    context: &LibraryContext<'_>,
    uri: &str,
    person: &str,
) -> anyhow::Result<usize> {
    let shares = |share: &PersonShare| share.person == person;
    end(data_dir, registry, context, uri, shares).await
}

/// Ends one share whose message was never sent. A new request can share the
/// file again.
pub(crate) async fn undo(
    data_dir: &Path,
    registry: &Arc<ProviderRegistry>,
    context: &LibraryContext<'_>,
    unsent: &PersonShare,
) -> anyhow::Result<()> {
    let shares = |share: &PersonShare| share.share_id == unsent.share_id;
    end(data_dir, registry, context, &unsent.object_uri, shares).await?;
    let uri = share_uri(context, &unsent.object_uri, &unsent.share_id);
    remove_runtime_file(data_dir, &uri)
}

async fn end(
    data_dir: &Path,
    registry: &Arc<ProviderRegistry>,
    context: &LibraryContext<'_>,
    uri: &str,
    ends: impl Fn(&PersonShare) -> bool,
) -> anyhow::Result<usize> {
    context.guard_mutation()?;
    let _serialized = PUBLICATIONS.lock().await;
    let uri = object_uri(context, uri)?;
    // The person may still see the file at the name that it had before a stopped move.
    let uri = &finish_moves_of(data_dir, context, &[&uri]).unwrap_or(uri);
    let folder = shares_uri(context, uri);
    let mut kept = read_runtime_json_dir_in_context::<PersonShare>(data_dir, context, &folder)?;
    let (now, mut ended) = (now_ts(), 0);
    // Nobody gets anything any more before Home looks after the first copy.
    for share in kept.iter_mut().filter(|share| share.is_active()) {
        if ends(share) {
            share.ended_at = Some(now);
            write(data_dir, context, share)?;
            ended += 1;
        }
    }
    for share in &mut kept {
        let Some(ended_at) = share.ended_at else {
            continue;
        };
        if share.copy_released {
            if now.saturating_sub(ended_at) > REMEMBER_ENDED_SECS {
                let uri = share_uri(context, uri, &share.share_id);
                remove_runtime_file(data_dir, &uri)?;
            }
            continue;
        }
        // The next start releases what Home cannot release now. The share has
        // ended all the same when this cannot be written down.
        let note = ended_note_uri(context, &share.share_id);
        if share.stored_root.is_some() {
            if let Err(error) = note_stored_copy(data_dir, context, &note, &copy_note(share)) {
                tracing::warn!(%error, "library: only another Stop releases this copy");
            }
        }
        // Also a copy that Home could not release an earlier time.
        let copy = StoredCopy {
            object_uri: &share.object_uri,
            cid: &share.cid,
            root: share.stored_root.as_deref(),
            id: Some(&share.share_id),
        };
        let (released, _) = release_stored_copy(data_dir, registry, context, copy).await;
        share.copy_released = share.stored_root.is_none() || released == Some(true);
        write(data_dir, context, share)?;
        if share.copy_released && share.stored_root.is_some() {
            drop_copy_note(data_dir, &note);
        }
    }
    if ended > 0 {
        tell(data_dir, context, "stop_sharing_with_person", uri);
    }
    // A share that still waits to follow its file comes back with it, so it has not ended.
    for note_uri in moving_notes(data_dir, context)? {
        let note: anyhow::Result<MovingShares> =
            read_runtime_json_with_root_in_context(data_dir, context, &note_uri);
        // One that cannot be read brings nothing back.
        let Ok(note) = note else { continue };
        if note.from_uri != *uri && note.to_uri != *uri {
            continue;
        }
        for share in note.shares.iter().filter(|share| share.is_active()) {
            let recorded = share_uri(context, &note.to_uri, &share.share_id);
            // What stands at the new name was ended above only if that name was asked for.
            if ends(share) && (note.to_uri != *uri || !is_there(data_dir, &recorded)?) {
                bail!("a share still waits to follow its file");
            }
        }
    }
    Ok(ended)
}

/// Every open window of Library hears of it. What was done stays done when it
/// does not.
fn tell(data_dir: &Path, context: &LibraryContext<'_>, operation: &str, uri: &str) {
    let object = library_object_in_context(data_dir, context, uri).ok();
    let details = json!({ "object": object });
    if let Err(error) = append_library_event_in_context(data_dir, context, operation, uri, details)
    {
        tracing::warn!(%error, "library: a share changed and no window heard of it");
    }
}

/// Every file of this person that somebody else can open: what is shared with
/// single people, and with all contacts.
pub(crate) fn everything_shared(
    data_dir: &Path,
    context: &LibraryContext<'_>,
) -> anyhow::Result<Vec<SharedFile>> {
    let mut files = std::collections::BTreeMap::<String, SharedFile>::new();
    let mut file = |uri: &str, size_bytes: u64, at: u64| {
        let here = library_target_in_context(data_dir, context, uri)
            .and_then(|target| object_kind(data_dir, &target));
        let name = uri.rsplit('/').next().unwrap_or_default().to_string();
        let shared = files.entry(uri.to_string()).or_insert(SharedFile {
            uri: uri.to_string(),
            name,
            size_bytes,
            here: matches!(here, Ok(Some(_))),
            shared_at: at,
            for_all_contacts: false,
            people: Vec::new(),
        });
        shared.shared_at = shared.shared_at.max(at);
        uri.to_string()
    };
    let mut open_to_all = Vec::new();
    for record in plain_publish_records_in_context(data_dir, context)? {
        if record_is_published(&record) {
            let size = record.size_bytes.unwrap_or_default();
            open_to_all.push(file(&record.object_uri, size, record.published_at));
        }
    }
    let shares = all(data_dir, context)?;
    for share in &shares {
        file(&share.object_uri, share.size_bytes, share.shared_at);
    }
    for uri in open_to_all {
        files
            .entry(uri)
            .and_modify(|file| file.for_all_contacts = true);
    }
    for share in shares {
        let uri = share.object_uri.clone();
        files.entry(uri).and_modify(|file| file.people.push(share));
    }
    let mut files: Vec<_> = files.into_values().collect();
    files.sort_by(|a, b| {
        b.shared_at
            .cmp(&a.shared_at)
            .then_with(|| a.uri.cmp(&b.uri))
    });
    Ok(files)
}

/// One file that somebody else can open.
#[derive(Debug, Clone)]
pub(crate) struct SharedFile {
    pub(crate) uri: String,
    pub(crate) name: String,
    pub(crate) size_bytes: u64,
    /// The file is still where it was.
    pub(crate) here: bool,
    pub(crate) shared_at: u64,
    pub(crate) for_all_contacts: bool,
    pub(crate) people: Vec<PersonShare>,
}

/// Every active share of this person, for a list that says who can open what.
/// Unlike [`all`], it says when a record or a folder could not be read: the second
/// value is whether these are all, so a shorter list is never taken for the whole one.
pub(crate) fn open_to_people(
    data_dir: &Path,
    principal_id: &str,
) -> anyhow::Result<(Vec<PersonShare>, bool)> {
    let context = LibraryContext::existing(data_dir, principal_id)?;
    let all = all_shares_uri(&context);
    let (mut kept, mut whole) = (Vec::new(), true);
    let mut noted = |error: anyhow::Error| {
        tracing::warn!(%error, "library: a share with one person cannot be read");
        whole = false;
    };
    for file in names_in(data_dir, &all)? {
        let folder = format!("{all}/{file}");
        let names = names_in(data_dir, &folder).unwrap_or_else(|error| {
            noted(error);
            Vec::new()
        });
        for name in names.iter().filter(|name| name.ends_with(".json")) {
            let uri = format!("{folder}/{name}");
            match read_runtime_json_with_root_in_context(data_dir, &context, &uri) {
                Ok(share) => kept.push(share),
                Err(error) => noted(error),
            }
        }
    }
    Ok((newest_first(kept), whole))
}

fn names_in(data_dir: &Path, folder: &str) -> anyhow::Result<Vec<String>> {
    let path = rooted_localhost_fs_path(data_dir, folder)
        .ok_or_else(|| anyhow!("invalid Library path"))?;
    let entries = match fs::read_dir(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let name = |entry: std::io::Result<std::fs::DirEntry>| {
        entry.map(|entry| entry.file_name().to_string_lossy().to_string())
    };
    let names = entries.map(name).collect::<std::io::Result<Vec<_>>>()?;
    // A file that the computer leaves beside the records is none of them.
    Ok(names
        .into_iter()
        .filter(|name| !name.starts_with('.'))
        .collect())
}
