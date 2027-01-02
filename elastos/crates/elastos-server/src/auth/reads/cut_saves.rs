//! What a stop left of a save in a person's folders.
//!
//! A save writes a second file beside the target and then gives it the name
//! ([`elastos_common::held_path`]). A stop in between leaves that second file.
//! Library cannot open it, because its label names the target, and a folder
//! with a file that does not open is not deleted.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use elastos_common::held_path::{HeldName, NameKind};

use super::super::{parse_canonical_envelope_head, CanonicalHeadParse, HEAD_WINDOW_MAX};
use super::verify_ready;

/// Removes such files from the folders of every person, and answers how many.
/// Home calls it when it starts. Only a file from before `start` is looked at,
/// so a save that is under way keeps its own.
pub(crate) fn remove_cut_saves(data_dir: &Path, start: SystemTime) -> anyhow::Result<usize> {
    let mut removed = 0;
    let people = HeldName::hold(data_dir, Path::new("Users"))?;
    if people.kind()?.is_none() {
        return Ok(0);
    }
    let records = verify_ready(data_dir)?;
    // From when on every file of this person has a label: from the second after
    // the one in which their protection began. `updated_at` is later than that
    // when they have downloaded their Recovery Kit.
    let labels_since = |folder: &Path| {
        let mut protections = records.protections().iter();
        let own = protections.find(|protection| {
            let root = protection.localhost_root.strip_prefix("localhost://");
            root.map(Path::new) == Some(folder)
        })?;
        SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(own.created_at.saturating_add(1)))
    };
    let mut folders: Vec<(PathBuf, Option<SystemTime>)> = people
        .entries()?
        .into_iter()
        .filter(|person| person.kind == NameKind::Folder)
        .map(|person| Path::new("Users").join(person.name))
        .map(|folder| (folder.clone(), labels_since(&folder)))
        .collect();
    while let Some((folder, labels)) = folders.pop() {
        // What cannot be read here stops nothing else.
        let Ok(entries) = HeldName::hold(data_dir, &folder).and_then(|folder| folder.entries())
        else {
            continue;
        };
        for entry in entries {
            let path = folder.join(&entry.name);
            match entry.kind {
                // Only a person's own folders: apps and Home keep theirs in order.
                NameKind::Folder if entry.name != ".AppData" => folders.push((path, labels)),
                NameKind::File if is_cut_save(data_dir, &path, start, labels).unwrap_or(false) => {
                    HeldName::hold(data_dir, &path)?.remove()?;
                    removed += 1;
                }
                _ => {}
            }
        }
    }
    Ok(removed)
}

/// The name of the target in the name of its second file. A long target name is
/// left out there: `Some(None)`.
fn target_of(second: &str) -> Option<Option<&str>> {
    let name = second.strip_prefix('.')?.strip_suffix(".tmp")?;
    let (target, random) = match name.rsplit_once('.') {
        Some((target, random)) => (Some(target), random),
        None => (None, name),
    };
    let ours = random.len() == 16 && random.bytes().all(|byte| byte.is_ascii_hexdigit());
    ours.then_some(target)
}

/// Whether a file with this name can be the second file of a save.
pub(crate) fn is_second_file(name: &str) -> bool {
    target_of(name).is_some()
}

/// Whether this is a second file: by its name, and because its label names the
/// target in the same folder or was cut before its end. A person's own file of
/// such a name carries its own label and stays. Since `labels` Library writes a
/// whole label with every file, also an empty one; what is older, or in a folder
/// without protection, may be the person's own as it is.
fn is_cut_save(
    data_dir: &Path,
    relative: &Path,
    start: SystemTime,
    labels: Option<SystemTime>,
) -> anyhow::Result<bool> {
    let name = relative.file_name().and_then(|name| name.to_str());
    let Some(target) = name.and_then(target_of) else {
        return Ok(false);
    };
    let file = HeldName::hold(data_dir, relative)?.open()?;
    let metadata = file.metadata()?;
    let modified = metadata.modified()?;
    if !metadata.is_file() || modified >= start {
        return Ok(false);
    }
    let mut head = Vec::new();
    file.take(HEAD_WINDOW_MAX as u64).read_to_end(&mut head)?;
    let head = match parse_canonical_envelope_head(&head) {
        CanonicalHeadParse::Complete(head) => head,
        CanonicalHeadParse::Incomplete if metadata.len() < HEAD_WINDOW_MAX as u64 => {
            return Ok(labels.is_some_and(|labels| modified >= labels));
        }
        _ => return Ok(false),
    };
    let folder = relative.parent().and_then(Path::to_str).unwrap_or_default();
    let label = head.object_uri.strip_prefix("localhost://");
    let labelled = label.and_then(|label| label.strip_prefix(folder)?.strip_prefix('/'));
    Ok(labelled.is_some_and(|labelled| match target {
        Some(target) => labelled == target,
        None => labelled.len() > 200 && !labelled.contains('/'),
    }))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::library::test_object_request;
    use elastos_common::durable_file::stop_after;
    use elastos_common::localhost::rooted_localhost_fs_path;
    use elastos_runtime::auth::PrincipalRootProtectionV1;
    use serde_json::json;

    /// The power may fail at any step of a save. After the next start the folder
    /// holds the old or the new photo, and it can be deleted.
    #[test]
    fn a_save_that_was_cut_leaves_nothing_after_the_next_start() {
        let person = "did:key:z6MkCutSave";
        let long = "\u{5199}".repeat(80);
        let mut cleared = 0;
        for (name, protected) in [("IMG_1.jpg", true), (long.as_str(), true), ("a.txt", false)] {
            for steps in 0.. {
                assert!(steps < 100, "the save never ends");
                let dir = tempfile::tempdir().unwrap();
                let root = match protected {
                    true => protect_an_hour_ago(dir.path(), person).localhost_root,
                    false => {
                        crate::auth::store_test_human_principal(dir.path(), person);
                        crate::auth::principal_localhost_root(person)
                    }
                };
                let ask = |mut request: serde_json::Value| {
                    request["principal_id"] = json!(person);
                    test_object_request(dir.path(), &request)
                };
                let album = format!("{root}/Documents/Urlaub");
                // A person's own file of the same kind of name.
                let own = ".notes.0123456789abcdef.tmp";
                for (name, data) in [(name, "b2xk"), (own, "bWluZQ==")] {
                    let uri = format!("{album}/{name}");
                    let saved = ask(json!({"op": "write", "uri": uri, "data": data}));
                    assert_eq!(saved["status"], "ok", "{saved}");
                }
                let photo = format!("{album}/{name}");
                let again = json!({"op": "write", "uri": photo, "data": "bmV3"});
                let whole = stop_after(steps, || ask(again)).is_some();
                let album_on_disk = rooted_localhost_fs_path(dir.path(), &album).unwrap();
                let names = || {
                    let entries = std::fs::read_dir(&album_on_disk).unwrap();
                    let mut names: Vec<_> = entries
                        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                        .collect();
                    names.sort();
                    names
                };
                let before = names().len();
                // A save under way is younger than the start.
                let old = SystemTime::now() - std::time::Duration::from_secs(3_600);
                assert_eq!(remove_cut_saves(dir.path(), old).unwrap(), 0);
                let removed = remove_cut_saves(dir.path(), SystemTime::now()).unwrap();
                assert_eq!(names().len(), before - removed);
                if protected {
                    assert_eq!(names(), [own, name], "stopped after {steps}");
                    cleared += removed;
                }
                let read = ask(json!({"op": "read", "uri": photo}));
                let old_or_new = ["b2xk", "bmV3"].contains(&read["data"]["data"].as_str().unwrap());
                assert!(old_or_new, "{read}");
                let deleted = ask(json!({"op": "trash", "uri": album}));
                assert_eq!(deleted["status"], "ok", "stopped after {steps}: {deleted}");
                if whole {
                    break;
                }
            }
        }
        assert!(cleared >= 6, "only {cleared} stops left something");
    }

    fn protect_an_hour_ago(dir: &Path, person: &str) -> PrincipalRootProtectionV1 {
        let mut own = crate::auth::store_test_principal_root_protection(dir, person);
        own.created_at -= 3_600;
        own.updated_at = own.created_at;
        crate::auth::store_principal_root_protection(dir, own.clone()).unwrap();
        own
    }

    fn person(protected: bool) -> (tempfile::TempDir, String, PathBuf) {
        let (dir, person) = (tempfile::tempdir().unwrap(), "did:key:z6MkCutSave");
        crate::auth::store_test_human_principal(dir.path(), person);
        if protected {
            protect_an_hour_ago(dir.path(), person);
        }
        let album = format!(
            "{}/Documents/Urlaub",
            crate::auth::principal_localhost_root(person)
        );
        let on_disk = rooted_localhost_fs_path(dir.path(), &album).unwrap();
        (dir, album, on_disk)
    }

    fn ask(dir: &Path, mut request: serde_json::Value) -> serde_json::Value {
        request["principal_id"] = json!("did:key:z6MkCutSave");
        let answer = test_object_request(dir, &request);
        assert_eq!(answer["status"], "ok", "{answer}");
        answer
    }

    /// The power may also fail while the bytes are on their way to the disk.
    #[test]
    fn a_save_that_was_cut_inside_its_label_leaves_nothing_after_the_next_start() {
        let (dir, album, on_disk) = person(true);
        let photo = format!("{album}/IMG_1.jpg");
        ask(
            dir.path(),
            json!({"op": "write", "uri": photo, "data": "b2xk"}),
        );
        let whole = std::fs::read(on_disk.join("IMG_1.jpg")).unwrap();
        let second = on_disk.join(".IMG_1.jpg.0123456789abcdef.tmp");
        for length in (0..whole.len()).step_by(11) {
            std::fs::write(&second, &whole[..length]).unwrap();
            let removed = remove_cut_saves(dir.path(), SystemTime::now()).unwrap();
            assert_eq!((removed, second.exists()), (1, false), "cut at {length}");
        }
        ask(dir.path(), json!({"op": "trash", "uri": album}));
    }

    /// The person downloads the Recovery Kit before Home starts again.
    #[test]
    fn a_save_that_was_cut_before_the_kit_was_downloaded_leaves_nothing() {
        let (dir, album, on_disk) = person(true);
        let photo = json!({"op": "write", "uri": format!("{album}/IMG_1.jpg"), "data": "b2xk"});
        ask(dir.path(), photo);
        let whole = std::fs::read(on_disk.join("IMG_1.jpg")).unwrap();
        let seconds = [("0123456789abcdef", 0), ("fedcba9876543210", 40)].map(|(random, cut)| {
            let second = on_disk.join(format!(".IMG_1.jpg.{random}.tmp"));
            std::fs::write(&second, &whole[..cut]).unwrap();
            second
        });
        let (root, _) = album.split_once("/Documents").unwrap();
        let own = || {
            let person = "did:key:z6MkCutSave";
            let own = crate::auth::load_principal_root_protection(dir.path(), person, root);
            own.unwrap().unwrap()
        };
        let archive = own().protectors[0].archive.clone().unwrap();
        let kit = crate::auth::recovery_kit_from_archive(dir.path(), &archive).unwrap();
        let later = crate::auth::now_ts() + 60;
        crate::auth::mark_recovery_kit_handed_to_person(dir.path(), &kit, None, &[], later)
            .unwrap();
        assert_eq!(own().updated_at, later);
        assert_eq!(remove_cut_saves(dir.path(), SystemTime::now()).unwrap(), 2);
        assert!(seconds.iter().all(|second| !second.exists()));
        ask(dir.path(), json!({"op": "trash", "uri": album}));
    }

    /// Two files with nothing, or nearly nothing, in them, saved an hour ago
    /// without protection. Their names look like those of a cut save.
    fn own_files_without_a_label() -> (tempfile::TempDir, [PathBuf; 2]) {
        let (dir, album, on_disk) = person(false);
        let files = [("notes", ""), ("list", "ew==")].map(|(name, data)| {
            let name = format!(".{name}.0123456789abcdef.tmp");
            let uri = format!("{album}/{name}");
            ask(dir.path(), json!({"op": "write", "uri": uri, "data": data}));
            let path = on_disk.join(name);
            saved_at(&path, SystemTime::now() - Duration::from_secs(3_600));
            path
        });
        (dir, files)
    }

    fn saved_at(path: &Path, time: SystemTime) {
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(time).unwrap();
    }

    #[test]
    fn a_file_saved_without_protection_stays() {
        let (dir, files) = own_files_without_a_label();
        assert_eq!(remove_cut_saves(dir.path(), SystemTime::now()).unwrap(), 0);
        assert!(files.iter().all(|file| file.exists()));
    }

    #[test]
    fn a_file_saved_before_its_protection_stays() {
        let (dir, files) = own_files_without_a_label();
        let person = "did:key:z6MkCutSave";
        let own = crate::auth::store_test_principal_root_protection(dir.path(), person);
        assert_eq!(remove_cut_saves(dir.path(), SystemTime::now()).unwrap(), 0);
        assert!(files.iter().all(|file| file.exists()));
        // Also when that was in the same second: its start and its end.
        let began = SystemTime::UNIX_EPOCH + Duration::from_secs(own.created_at);
        for within in [Duration::ZERO, Duration::from_millis(999)] {
            files.iter().for_each(|file| saved_at(file, began + within));
            let start = began + Duration::from_secs(60);
            assert_eq!(remove_cut_saves(dir.path(), start).unwrap(), 0);
            assert!(files.iter().all(|file| file.exists()));
        }
    }
}
