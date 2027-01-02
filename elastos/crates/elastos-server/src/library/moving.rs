//! How a file or folder of a person gets to another place: rename, move, copy,
//! Trash and restore. An encrypted file is bound to its address, so each file is
//! saved anew at its new place and then taken away at the old one. The disk
//! decides who gets a name, and a note finishes what a stop left.

use super::*;
use elastos_common::held_path::FileMark;
use elastos_runtime::provider::dispatch::DispatchFence;

/// Library moves files only in the folders of a person or an agent.
pub(crate) fn in_a_persons_folders(uri: &str) -> bool {
    let place = elastos_common::localhost::parse_localhost_uri(uri);
    matches!(place, Some(("Users" | "UsersAI", _)))
}

/// The helper that saves and deletes there for an app may lock nothing in its box
/// on Linux. While Home holds this, it does so and Library moves nothing.
pub(crate) async fn no_move_during(
    operation: &str,
    uri: &str,
) -> Option<tokio::sync::MutexGuard<'static, ()>> {
    match matches!(operation, "write" | "delete") && in_a_persons_folders(uri) {
        true => Some(PUBLICATIONS.lock().await),
        false => None,
    }
}

/// A save or a delete takes far less. A helper that is silent for so long is ended.
const HELPER_OF_APPS_ANSWERS_IN: std::time::Duration = std::time::Duration::from_secs(120);
const HELPER_OF_APPS_ENDED: &str = say!("server.the_helper_that_saves_the_files_of_apps_did");

/// Asks a provider for an app. A save or a delete in a person's folders has its
/// `turn` of [`no_move_during`] until the helper has answered or has ended, also
/// when the app was stopped or its caller has left: the helper still does it.
pub(crate) async fn send_raw_between_moves(
    registry: &Arc<ProviderRegistry>,
    data_dir: Option<&Path>,
    turn: Option<tokio::sync::MutexGuard<'static, ()>>,
    scheme: &str,
    request: &Value,
) -> Result<Value, ProviderError> {
    use tracing::{instrument::WithSubscriber as _, Instrument as _};
    let Some(turn) = turn else {
        return registry.send_raw(scheme, request).await;
    };
    let fence = DispatchFence::current();
    let (registry, scheme, request) = (registry.clone(), scheme.to_string(), request.clone());
    let data_dir = data_dir.map(Path::to_owned);
    let asked = async move {
        let _turn = turn;
        let helper = registry.get(&scheme).await;
        let answer = async {
            let answer = registry.send_raw(&scheme, &request);
            match fence {
                Some(fence) => fence.scope(answer).await,
                None => answer.await,
            }
        };
        if let Ok(answer) = tokio::time::timeout(HELPER_OF_APPS_ANSWERS_IN, answer).await {
            return answer;
        }
        // It may still save, so the turn ends only when it is gone.
        tracing::error!("Local apps are off. {HELPER_OF_APPS_ENDED}");
        if let Some(home) = data_dir {
            crate::local_apps::set_local_apps_refusal(&home, Some(HELPER_OF_APPS_ENDED.into()));
        }
        if let Some(helper) = helper {
            if let Err(error) = helper.shutdown().await {
                tracing::warn!(%error, "the helper of the apps did not stop by itself");
            }
        }
        let refusal = crate::local_apps::marked_local_apps_refusal(HELPER_OF_APPS_ENDED);
        Err(ProviderError::Provider(refusal))
    };
    let asked = asked.instrument(tracing::Span::current());
    tokio::spawn(asked.with_current_subscriber())
        .await
        .map_err(|error| ProviderError::Provider(format!("the save task failed: {error}")))?
}

/// Whether `at` is what an interrupted move of this very object left there: a
/// folder with nothing in it but folders and links, each of them a `known` one.
fn only_left_links(
    data_dir: &Path,
    at: &LibraryTarget,
    known: impl Fn(&str) -> anyhow::Result<bool>,
) -> anyhow::Result<bool> {
    let mut folders = vec![String::new()];
    let mut links = 0;
    while let Some(folder) = folders.pop() {
        let path = at.path.join(folder.trim_start_matches('/'));
        let held = held(data_dir, &path)?;
        if held.kind()? != Some(NameKind::Folder) || folder.matches('/').count() > MAX_LINK_DEPTH {
            return Ok(false);
        }
        for entry in held.entries()? {
            let place = format!("{folder}/{}", entry.name.to_string_lossy());
            match entry.kind {
                NameKind::Folder => folders.push(place),
                NameKind::Link if known(&place)? => links += 1,
                _ => return Ok(false),
            }
        }
    }
    Ok(links > 0)
}

/// Whether everything of `from` has a free place in `to`. A folder joins a folder,
/// and a file that is there already is the same one: a stop came before the old
/// one was removed. So is a link that says the same. A link in a folder has its
/// own rule and replaces nothing.
fn nothing_is_in_the_way(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    from: &LibraryTarget,
    to: &LibraryTarget,
) -> anyhow::Result<bool> {
    let mut places = vec![String::new()];
    while let Some(place) = places.pop() {
        let at = |target: &LibraryTarget| {
            library_target_in_context(data_dir, context, &format!("{}{place}", target.uri))
        };
        let (old, new) = (at(from)?, at(to)?);
        let free = match (object_kind(data_dir, &old)?, object_kind(data_dir, &new)?) {
            (Some(NameKind::Link), _) if !place.is_empty() => true,
            (Some(NameKind::Link), Some(NameKind::Link)) => {
                let says = |link: &LibraryTarget| -> anyhow::Result<PathBuf> {
                    Ok(held(data_dir, &link.path)?.link_text()?)
                };
                says(&old)? == says(&new)?
            }
            (Some(_), None) => true,
            (Some(NameKind::Folder), Some(NameKind::Folder)) => {
                let entries = folder_entries(data_dir, &old)?.into_iter();
                places.extend(entries.map(|(name, _)| format!("{place}/{name}")));
                true
            }
            (Some(NameKind::File), Some(NameKind::File)) => {
                let read = |file| read_library_file_bytes_in_context(data_dir, context, file);
                matches!((read(&old), read(&new)), (Ok(old), Ok(new)) if old == new)
            }
            _ => false,
        };
        if !free {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether restoring `from` to `to` finishes an interrupted move of this object.
pub(super) fn finishes_a_move(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    record: Option<&LibraryTrashRecord>,
    from: &LibraryTarget,
    to: &LibraryTarget,
) -> anyhow::Result<bool> {
    let Some(record) = record else {
        return Ok(false);
    };
    // A link that did come along is in Trash. One with its name is another one.
    let left = |place: &str| -> anyhow::Result<bool> {
        let along = held(data_dir, &from.path.join(place.trim_start_matches('/')))
            .and_then(|link| Ok(link.kind()?));
        Ok(record.left_links.iter().any(|link| link == place) && !matches!(along, Ok(Some(_))))
    };
    Ok((put_there_by(data_dir, record, to)?
        || (record.original_uri == to.uri && only_left_links(data_dir, to, left)?))
        && nothing_is_in_the_way(data_dir, context, from, to)?)
}

/// Whether this move put there what is at `to` now. The note says which file that
/// is before the file is there. A stop may come before it says so of a folder, or
/// the disk does not tell folders apart: only an empty one is joined then.
fn put_there_by(
    data_dir: &Path,
    record: &LibraryTrashRecord,
    to: &LibraryTarget,
) -> anyhow::Result<bool> {
    if record.restored_to.as_ref() != Some(&to.uri) {
        return Ok(false);
    }
    Ok(match (&record.put_there, object_kind(data_dir, to)?) {
        (_, None) => false,
        (Some(put_there), _) => what_is_at(data_dir, to)?.as_ref() == Some(put_there),
        (None, Some(NameKind::Folder)) => folder_entries(data_dir, to)?.is_empty(),
        (None, Some(kind)) => kind == NameKind::Link,
    })
}

/// Whether Home cannot call this item in Trash a whole one that the person knows.
/// A folder may be only a part: its note does not say that the move there or back
/// ended. It may as well be whole, so nobody is told that a file is missing or that
/// this is the only one. Of an item whose note cannot be read nobody knows whether
/// an earlier yes was for it. Empty Trash leaves both.
pub(super) fn is_a_part(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    in_trash: &LibraryTarget,
    note: &anyhow::Result<Option<LibraryTrashRecord>>,
) -> anyhow::Result<bool> {
    let Some(kind) = object_kind(data_dir, in_trash)? else {
        return Ok(false);
    };
    Ok(match note {
        Err(_) => true,
        // A try that stopped at an earlier place may have left files there.
        Ok(Some(note)) if note.restored_to.is_some() || !note.stopped_in.is_empty() => {
            kind == NameKind::Folder && holds_something(data_dir, context.root(), in_trash)?
        }
        Ok(_) => false,
    })
}

/// A file, or a link that did not come along.
fn holds_something(data_dir: &Path, root: &str, folder: &LibraryTarget) -> anyhow::Result<bool> {
    for (name, kind) in folder_entries(data_dir, folder)? {
        if kind != NameKind::Folder {
            return Ok(true);
        }
        let child = format!("{}/{name}", folder.uri);
        let child = library_target_from_root(data_dir, root, &child)?;
        if holds_something(data_dir, root, &child)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Which file or folder is there. A file that is saved again is another one, and
/// a folder stays the same whatever comes into it. `None` where the disk does not
/// know, and that is never the same one.
pub(super) fn what_is_at(data_dir: &Path, at: &LibraryTarget) -> anyhow::Result<Option<String>> {
    if object_kind(data_dir, at)? == Some(NameKind::Folder) {
        return folder_itself(data_dir, at);
    }
    Ok(held(data_dir, &at.path)?.mark()?.map(which_file))
}

fn which_file(mark: FileMark) -> String {
    format!("{:?}", mark.written())
}

/// The note, when `to` is the new place of the whole move.
fn note_of_whole<'a>(
    note: Option<&'a LibraryTrashRecord>,
    to: &LibraryTarget,
) -> Option<&'a LibraryTrashRecord> {
    note.filter(|note| note.restored_to.as_ref() == Some(&to.uri))
}

/// Saves the file at its new place. When it is the whole move, the note says which
/// file it is before it is there, or it does not come there.
fn create_moved_file(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    note: Option<&LibraryTrashRecord>,
    to: &LibraryTarget,
    bytes: &[u8],
) -> anyhow::Result<()> {
    let Some(note) = note_of_whole(note, to) else {
        // The move already withdrew missing shares before taking the index lock.
        return context
            .write(data_dir, &to.uri, &to.path, bytes, true)
            .map_err(or_name_is_taken);
    };
    let made = context.create_noted(data_dir, &to.uri, &to.path, bytes, &|mark, save| {
        let mut note = note.clone();
        note.put_there = Some(which_file(mark));
        let (uri, path, bytes) = trash_record_file(data_dir, context, &note)?;
        save(&uri, &path, &bytes)
    });
    made.map_err(or_name_is_taken)
}

/// Writes down which folder was made at the new place of the whole move, before
/// anything goes from the old one. A note that cannot be written does not hold it up.
fn note_the_folder(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    note: Option<&LibraryTrashRecord>,
    to: &LibraryTarget,
) {
    let Some(mut note) = note_of_whole(note, to).cloned() else {
        return;
    };
    let noted = what_is_at(data_dir, to).and_then(|there| {
        note.put_there = there;
        write_trash_record_in_context(data_dir, context, &note)
    });
    if let Err(error) = noted {
        tracing::warn!(%error, "Library did not note what a move put at its new place");
    }
}

#[cfg(test)]
thread_local! {
    /// As on a disk that does not know when a folder was made.
    pub(super) static DISK_KNOWS_NO_BIRTH: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

/// Which file or folder this is: its number on the disk and the moment it was
/// made. `None` where the disk does not know that moment.
fn folder_itself(data_dir: &Path, folder: &LibraryTarget) -> anyhow::Result<Option<String>> {
    #[cfg(test)]
    if DISK_KNOWS_NO_BIRTH.get() {
        return Ok(None);
    }
    let metadata = object_metadata(data_dir, &folder.path)?;
    #[cfg(unix)]
    let number = std::os::unix::fs::MetadataExt::ino(&metadata);
    #[cfg(not(unix))]
    let number = 0;
    let made = held(data_dir, &folder.path)?.made().unwrap_or_default();
    Ok(made.map(|made| format!("{number}:{made}")))
}

/// The note of a rename or move. A file is there twice for a moment, and a folder
/// goes file by file: every file in it opens before the first one moves. The new
/// place is written into the note first, so that the same request finishes what a
/// stop left.
pub(super) fn move_note(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    from: &LibraryTarget,
) -> anyhow::Result<Option<LibraryTrashRecord>> {
    match object_kind(data_dir, from)? {
        Some(NameKind::Folder) => {
            every_file_opens_in_context(data_dir, context, from, ("moved", "move"))?;
        }
        Some(NameKind::File) => {}
        _ => return Ok(None),
    }
    let folder = folder_itself(data_dir, from)?;
    let noted = read_trash_record_in_context(data_dir, context, &from.uri).ok();
    // Without an identity it may be the note of another one, whose move has ended.
    let noted = noted.filter(|note| folder.is_some() && note.folder == folder);
    Ok(Some(noted.unwrap_or_else(|| LibraryTrashRecord {
        schema: LIBRARY_TRASH_RECORD_SCHEMA.to_string(),
        trash_uri: from.uri.clone(),
        original_uri: from.uri.clone(),
        original_name: from.uri.rsplit('/').next().unwrap_or_default().to_string(),
        trashed_at: now_ts(),
        left_links: Vec::new(),
        restored_to: None,
        put_there: None,
        stopped_in: BTreeSet::new(),
        folder,
    })))
}

/// Where in `parent` a stopped move of this folder began to put it.
pub(super) fn begun_in(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    note: Option<&LibraryTrashRecord>,
    from: &LibraryTarget,
    parent: &LibraryTarget,
) -> anyhow::Result<Option<String>> {
    let Some(place) = note.and_then(|note| note.restored_to.as_ref()) else {
        return Ok(None);
    };
    let place = library_target_in_context(data_dir, context, place)?;
    let begun = library_uri_parent(&place.uri)? == parent.uri
        && finishes_a_move(data_dir, context, note, from, &place)?;
    Ok(begun.then_some(place.uri))
}

/// Whether both names are one entry on a disk that folds letter case.
pub(super) fn same_disk_entry(
    data_dir: &Path,
    from: &LibraryTarget,
    to: &LibraryTarget,
) -> anyhow::Result<bool> {
    if from.uri == to.uri {
        return Ok(false);
    }
    let Some(from_mark) = held(data_dir, &from.path)?.mark()? else {
        return Ok(false);
    };
    let Ok(to_held) = held(data_dir, &to.path) else {
        return Ok(false);
    };
    if to_held.kind()?.is_none() {
        return Ok(false);
    }
    Ok(to_held.mark()?.is_some_and(|mark| mark == from_mark))
}

pub(super) fn move_or_finish(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    from: &LibraryTarget,
    to_uri: &str,
    note: Option<LibraryTrashRecord>,
) -> anyhow::Result<LeftLinks> {
    let moved = move_library_object_in_context(data_dir, context, &from.uri, to_uri, note.as_ref());
    let Some(note) = note else {
        return moved;
    };
    let nothing_moved = || -> anyhow::Result<bool> {
        let to = library_target_in_context(data_dir, context, to_uri)?;
        let never_begun = note.restored_to.is_none() && note.stopped_in.is_empty();
        Ok(never_begun && object_kind(data_dir, &to)?.is_none())
    };
    // The note is needed again when the links do not come along.
    let over = match &moved {
        Ok(left) => left.links.is_empty(),
        Err(_) => nothing_moved()?,
    };
    if over {
        // One that stays names a folder that is gone, so it is never used.
        let _ = remove_trash_record_in_context(data_dir, context, &from.uri);
    }
    moved
}

pub(super) fn move_library_object_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    from_uri: &str,
    to_uri: &str,
    trashed: Option<&LibraryTrashRecord>,
) -> anyhow::Result<LeftLinks> {
    let from = library_target_in_context(data_dir, context, from_uri)?;
    let to = library_target_in_context(data_dir, context, to_uri)?;
    if crate::provider_resource::is_agent_signing_custody_ancestor(&from.uri)
        || crate::provider_resource::is_agent_signing_custody_ancestor(&to.uri)
    {
        bail!(say!("server.this_folder_holds_an_agents_signing_key_and_2"));
    }
    let Some(kind) = object_kind(data_dir, &from)? else {
        bail!("library source object not found");
    };
    // A restore also finishes a move that ended before its links came along.
    let begun = object_kind(data_dir, &to)?.is_some();
    let folder = kind == NameKind::Folder;
    let noted = trashed.is_some_and(|one| one.restored_to.as_ref() == Some(&to.uri));
    // A second try joins nothing at a place that holds nothing of this object. The
    // person is told why the move failed, also when the note cannot be written.
    let forget_the_place = || {
        let Some(mut record) = trashed.cloned() else {
            return;
        };
        if noted {
            (record.restored_to, record.put_there) = (None, None);
        }
        if let Err(error) = write_trash_record_in_context(data_dir, context, &record) {
            tracing::warn!(%error, "Library kept the note of a move that did not happen");
        }
    };
    if begun && !finishes_a_move(data_dir, context, trashed, &from, &to)? {
        // What a stop left of a folder is still joined when the way is free.
        if noted && !folder {
            forget_the_place();
        }
        return Err(name_is_taken());
    }
    let rule = StartWalkRule::new(data_dir, &to.localhost_root);
    if rule.tree(data_dir, &from.path, &to.uri)? > MOST_LEFT_LINKS {
        return Err(library_unsupported(
            "too_many_links",
            say!("server.this_folder_holds_more_than_4_096_links_move"),
        ));
    }
    // Before anything moves, so that a second restore ends at the same place.
    let mut note = trashed.cloned();
    if let Some(record) = &mut note {
        // What an earlier try put there is gone.
        let gone = !begun && record.put_there.is_some();
        if !noted || gone {
            record.stopped_in.extend(record.restored_to.take());
            (record.restored_to, record.put_there) = (Some(to.uri.clone()), None);
            write_trash_record_in_context(data_dir, context, record)?;
        }
    }
    let mut left = LeftLinks {
        begun,
        note,
        ..LeftLinks::default()
    };
    let made = match folder && !begun {
        true => create_library_folder(data_dir, &to),
        false => Ok(()),
    };
    let nothing_moved = made.is_err() || !folder;
    if made.is_ok() && folder {
        note_the_folder(data_dir, context, left.note.as_ref(), &to);
    }
    let moved = made
        .and_then(|()| move_library_entry(data_dir, context, &rule, (&from, &to), kind, &mut left));
    if let Err(error) = &moved {
        // Nothing is there, or what is there belongs to somebody else.
        let nothing_there = matches!(object_kind(data_dir, &to), Ok(None));
        if nothing_there || (nothing_moved && somebody_was_first(error)) {
            forget_the_place();
        }
    }
    moved.map(|()| left)
}

fn move_library_entry(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    rule: &StartWalkRule,
    (from, to): (&LibraryTarget, &LibraryTarget),
    kind: NameKind,
    left: &mut LeftLinks,
) -> anyhow::Result<()> {
    match kind {
        NameKind::Folder => {
            move_library_directory_in_context(data_dir, context, rule, from, to, left)
        }
        NameKind::Link => {
            rule.file(&to.uri)?;
            make_parent_folders(data_dir, &to.path)?;
            left.links.push(from.uri.clone());
            Ok(())
        }
        _ => move_library_file_in_context(data_dir, context, rule, from, to, left),
    }
}

/// Copies the object. Links are left out; the answer says how many.
pub(super) fn copy_library_object_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    from_uri: &str,
    to_uri: &str,
) -> anyhow::Result<usize> {
    let from = library_target_in_context(data_dir, context, from_uri)?;
    let to = library_target_in_context(data_dir, context, to_uri)?;
    let kind = object_kind(data_dir, &from)?;
    if object_kind(data_dir, &to)?.is_some() {
        return Err(name_is_taken());
    }
    let rule = StartWalkRule::new(data_dir, &to.localhost_root);
    match kind {
        None => bail!("library source object not found"),
        Some(NameKind::Link) => Err(linked_object_refusal()),
        Some(NameKind::Folder) => {
            rule.tree(data_dir, &from.path, &to.uri)?;
            create_library_folder(data_dir, &to)?;
            let entries = NewEntries::default();
            entries.new_folder(&to.path);
            let copied =
                copy_library_directory_in_context(data_dir, context, &rule, &from, &to, &entries);
            entries.rollback_if_full(data_dir, copied)
        }
        Some(_) => copy_library_file_in_context(data_dir, context, &rule, &from, &to).map(|()| 0),
    }
}

/// The copy and move writers check every path they create with `rule`, so a
/// file or folder added to the source after `StartWalkRule::tree` cannot land
/// deeper than Home starts with (#449).
pub(super) fn copy_library_directory_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    rule: &StartWalkRule,
    from: &LibraryTarget,
    to: &LibraryTarget,
    entries: &NewEntries,
) -> anyhow::Result<usize> {
    rule.folder(&to.uri)?;
    entries.folders(data_dir, &to.path)?;
    let mut links = 0;
    for (name, kind) in folder_entries(data_dir, from)? {
        if kind == NameKind::Link {
            links += 1;
            continue;
        }
        let child_from_uri = format!("{}/{}", from.uri, name);
        let child_to_uri = format!("{}/{}", to.uri, name);
        let child_from = library_target_in_context(data_dir, context, &child_from_uri)?;
        let child_to = library_target_in_context(data_dir, context, &child_to_uri)?;
        if kind == NameKind::Folder {
            links += copy_library_directory_in_context(
                data_dir,
                context,
                rule,
                &child_from,
                &child_to,
                entries,
            )?;
        } else {
            copy_file(data_dir, context, rule, &child_from, &child_to, entries)
                .map_err(|error| names_the_file(error, &child_to, ("copied", "copy")))?;
        }
    }
    Ok(links)
}

pub(super) fn copy_library_file_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    rule: &StartWalkRule,
    from: &LibraryTarget,
    to: &LibraryTarget,
) -> anyhow::Result<()> {
    copy_file(data_dir, context, rule, from, to, &NewEntries::default())
}

fn copy_file(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    rule: &StartWalkRule,
    from: &LibraryTarget,
    to: &LibraryTarget,
    entries: &NewEntries,
) -> anyhow::Result<()> {
    rule.file(&to.uri)?;
    let bytes = read_library_file_bytes_in_context(data_dir, context, from)?;
    make_parent_folders(data_dir, &to.path)?;
    entries.create(data_dir, context, to, &bytes)
}

/// Which file of a folder met another one at the new place.
pub(super) fn names_the_file(
    error: anyhow::Error,
    to: &LibraryTarget,
    words: (&str, &str),
) -> anyhow::Error {
    if !says_name_is_taken(&error) {
        return error;
    }
    let (done, does) = words;
    let then = format!(
        "the rest of this folder was not {done}. Rename one of them, then {does} it again."
    );
    name_is_there(&to.localhost_root, &to.uri, &then)
}

pub(super) fn move_library_directory_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    rule: &StartWalkRule,
    from: &LibraryTarget,
    to: &LibraryTarget,
    left: &mut LeftLinks,
) -> anyhow::Result<()> {
    rule.folder(&to.uri)?;
    make_folders(data_dir, &to.path)?;
    let links_before = left.links.len();
    for (name, kind) in folder_entries(data_dir, from)? {
        let child_from_uri = format!("{}/{}", from.uri, name);
        let child_to_uri = format!("{}/{}", to.uri, name);
        let child_from = library_target_in_context(data_dir, context, &child_from_uri)?;
        let child_to = library_target_in_context(data_dir, context, &child_to_uri)?;
        let child = (&child_from, &child_to);
        move_library_entry(data_dir, context, rule, child, kind, left)
            .map_err(|error| names_the_file(error, &child_to, ("moved", "move")))?;
    }
    if left.links.len() > links_before {
        left.folders.push(from.uri.clone());
        return Ok(());
    }
    held(data_dir, &from.path)?.remove_empty_folder()?;
    Ok(())
}

/// A folder is deleted, moved and copied file by file. A file that Home cannot
/// open stops that before the first one. A link is not followed and not opened:
/// it goes along as it is. The answer is the place of each link, in the order of
/// the move. `words` say what is done, as in "moved" and "move".
pub(super) fn every_file_opens_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    folder: &LibraryTarget,
    words: (&str, &str),
) -> anyhow::Result<Vec<String>> {
    let mut links = Vec::new();
    for (name, kind) in folder_entries(data_dir, folder)? {
        let place = format!("/{name}");
        let child = format!("{}{place}", folder.uri);
        let child = library_target_in_context(data_dir, context, &child)?;
        match kind {
            NameKind::Link => links.push(place),
            NameKind::Folder => links.extend(
                every_file_opens_in_context(data_dir, context, &child, words)?
                    .into_iter()
                    .map(|below| format!("{place}{below}")),
            ),
            _ => {
                read_library_file_bytes_in_context(data_dir, context, &child).with_context(
                    || {
                        let shown = child.uri[context.root().len()..].trim_start_matches('/');
                        let (done, does) = words;
                        format!(
                            say!("server.home_cannot_open_shown_so_nothing_in_this_2"),
                            shown = crate::auth::printable_text(shown),
                            done = done,
                            does = does
                        )
                    },
                )?;
            }
        }
    }
    Ok(links)
}

fn move_library_file_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    rule: &StartWalkRule,
    from: &LibraryTarget,
    to: &LibraryTarget,
    left: &LeftLinks,
) -> anyhow::Result<()> {
    let move_file = |occupied: bool| {
        rule.file(&to.uri)?;
        let old = held(data_dir, &from.path)?;
        let read = |file| read_library_file_bytes_in_context(data_dir, context, file);
        // Reading may write: a file from before the protection is encrypted then.
        // Somebody who saves it again each time does not hold up everybody else.
        let mut looks = 0..3;
        let (mark, bytes) = loop {
            looks.next().ok_or_else(changed_meanwhile)?;
            let (mark, bytes) = (old.mark()?, read(from)?);
            if old.mark()?.map(|now| now.written()) == mark.map(|mark| mark.written()) {
                break (mark, bytes);
            }
        };
        let rights = old.rights()?;
        make_parent_folders(data_dir, &to.path)?;
        // An occupied destination still owns its shares. Only a retry may
        // use the file already there. A new file needs a fresh withdrawal.
        let made = match occupied {
            true if !library_file_is_there(data_dir, &to.uri)? => return Err(changed_meanwhile()),
            true => Err(name_is_taken()),
            false => create_moved_file(data_dir, context, left.note.as_ref(), to, &bytes),
        };
        match made {
            // A stop came after this file was at its new place.
            Err(error)
                if left.begun
                    && says_name_is_taken(&error)
                    && read(to).is_ok_and(|there| there == bytes) => {}
            made => made?,
        }
        let new = held(data_dir, &to.path)?;
        // Somebody deleted the copy: the old file is the only one, and stays.
        if new.kind()? != Some(NameKind::File) {
            return Err(changed_meanwhile());
        }
        new.give_rights(rights)?;
        match old.remove_as_marked(mark) {
            Ok(true) => Ok(()),
            // Somebody saved it again: that stays, and the older copy goes. What
            // was saved at the new place meanwhile stays too, whatever it is.
            Ok(false) => {
                let copy = new.mark();
                if let (Ok(copy), true) = (copy, read(to).is_ok_and(|there| there == bytes)) {
                    let _ = new.remove_as_marked(copy);
                }
                Err(changed_meanwhile())
            }
            // Deleted by somebody else: the new place holds the only one.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    };
    person_share::follow_file(data_dir, context, &from.uri, &to.uri, || {
        move_publish_record_in_context(data_dir, context, &from.uri, &to.uri, move_file)
    })
}
