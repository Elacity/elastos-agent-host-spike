//! `list` and `remove` of `elastos:webspace/files`: the names in a folder that
//! an app keeps for itself, and one file less in it.
//!
//! Reads and writes of a person's files have their place in
//! `resource_bridge`. The grant, the manifest's limit and the app's own folder
//! are checked there for these two as well, before this is asked.

use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::Path;

use elastos_common::held_path::{HeldName, NameKind};
use serde_json::{json, Value};

use crate::resource_bridge::{provider_error_result as refused, provider_ok_result as done};

/// The most names of one answer.
const MOST_NAMES: u64 = 1000;

/// Whether this is one of the two calls. An older app that calls `list` or
/// `delete` by itself names neither field and is answered as before.
pub(crate) fn is_asked(operation: &str, request: &Value) -> bool {
    match operation {
        "list" => request["everything_inside"] == true,
        "delete" => request["one_file"] == true,
        _ => false,
    }
}

/// The answer for `address`, a place of the person who runs the app.
pub(crate) fn answer(data_dir: &Path, address: &str, operation: &str, request: &Value) -> Value {
    if !crate::app_data::is_kept_by_an_app(address) {
        return refused(
            "denied",
            say!("server.an_app_lists_and_removes_files_only_in_the"),
        );
    }
    let place = elastos_common::localhost::rooted_localhost_fs_path(data_dir, address);
    let Some(place) = place
        .as_deref()
        .and_then(|it| it.strip_prefix(data_dir).ok())
    else {
        return refused(
            "invalid",
            say!("server.this_is_no_name_of_a_file_or_folder"),
        );
    };
    let answered = match operation {
        "list" => list(data_dir, place, request),
        _ => remove(data_dir, place),
    };
    // Unknown is not empty, and not "it is gone".
    answered.unwrap_or_else(|error| {
        tracing::warn!("an app's folder could not be used: {error}");
        refused(
            "unavailable",
            say!("server.home_could_not_look_into_this_folder"),
        )
    })
}

fn list(data_dir: &Path, folder: &Path, request: &Value) -> anyhow::Result<Value> {
    let folder = match HeldName::hold(data_dir, folder) {
        Ok(folder) => folder,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(done(json!([]))),
        Err(error) => return Err(error.into()),
    };
    match folder.kind()? {
        None => return Ok(done(json!([]))),
        Some(NameKind::Folder) => {}
        Some(_) => return Ok(refused("invalid", say!("server.this_is_no_folder"))),
    }
    let after = request["after"].as_str();
    let mut found: Vec<(String, bool)> = folder
        .entries()?
        .into_iter()
        .filter(|entry| matches!(entry.kind, NameKind::File | NameKind::Folder))
        .filter(|entry| !is_a_save_under_way(&entry.name))
        .filter_map(|entry| {
            Some((
                entry.name.into_string().ok()?,
                entry.kind == NameKind::Folder,
            ))
        })
        .filter(|(name, _)| after.is_none_or(|after| name.as_str() > after))
        .collect();
    found.sort();
    let most = request["most"].as_u64().unwrap_or(MOST_NAMES);
    found.truncate(most.min(MOST_NAMES) as usize);
    let row = |(name, dir): (String, bool)| json!({"name": name, "is_file": !dir, "is_dir": dir});
    Ok(done(found.into_iter().map(row).collect()))
}

/// The second file of a save is there only until it gets the name.
fn is_a_save_under_way(name: &OsStr) -> bool {
    name.to_str()
        .is_some_and(crate::auth::reads::is_second_file)
}

fn remove(data_dir: &Path, file: &Path) -> anyhow::Result<Value> {
    // No save of the same file comes between the look and the removal.
    let _alone = crate::auth::PrincipalRootObjectMutation::acquire(data_dir)?;
    let absent = || refused("not_found", say!("server.the_file_is_not_there"));
    let file = match HeldName::hold(data_dir, file) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(absent()),
        Err(error) => return Err(error.into()),
    };
    Ok(match file.kind()? {
        None => absent(),
        Some(NameKind::File) if file.remove_as_marked(file.mark()?)? => done(Value::Null),
        Some(NameKind::File) => refused(
            "revision_conflict",
            say!("server.the_file_changed_meanwhile"),
        ),
        Some(_) => refused("invalid", say!("server.this_is_no_file")),
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const OWN: &str = "localhost://Users/ada/.AppData/notes.key";

    fn ask(home: &Path, operation: &str, address: &str, more: Value) -> Value {
        let mut request = json!({"everything_inside": true, "one_file": true});
        for (key, value) in more.as_object().unwrap() {
            request[key] = value.clone();
        }
        assert!(is_asked(operation, &request));
        answer(home, address, operation, &request)["result"].take()
    }

    fn names(answer: &Value) -> Vec<(&str, bool)> {
        assert_eq!(answer["status"], "ok", "{answer}");
        let rows = answer["data"].as_array().unwrap().iter();
        rows.map(|row| {
            (
                row["name"].as_str().unwrap(),
                row["is_dir"].as_bool().unwrap(),
            )
        })
        .collect()
    }

    fn home() -> (tempfile::TempDir, std::path::PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let own = home.path().join("Users/ada/.AppData/notes.key");
        std::fs::create_dir_all(own.join("old/deep")).unwrap();
        for file in ["b", "a", "c", "old/x", ".a.0123456789abcdef.tmp"] {
            std::fs::write(own.join(file), file).unwrap();
        }
        std::os::unix::fs::symlink("/etc", own.join("way-out")).unwrap();
        (home, own)
    }

    #[test]
    fn an_app_sees_the_names_in_its_folder_in_their_order() {
        let (home, _) = home();
        let list = |address: &str, more| ask(home.path(), "list", address, more);
        let all = list(OWN, json!({}));
        let expected = [("a", false), ("b", false), ("c", false), ("old", true)];
        assert_eq!(names(&all), expected);
        let next = list(OWN, json!({"after": "a", "most": 2}));
        assert_eq!(names(&next), [("b", false), ("c", false)]);
        assert_eq!(
            names(&list(&format!("{OWN}/old"), json!({}))),
            [("deep", true), ("x", false)]
        );
        // A folder that nobody made yet is empty. A file is no folder.
        assert_eq!(names(&list(&format!("{OWN}/new/one"), json!({}))), []);
        assert_eq!(list(&format!("{OWN}/a"), json!({}))["code"], "invalid");
        // A link is no way out.
        let out = list(&format!("{OWN}/way-out"), json!({}));
        assert_eq!(out["status"], "error", "{out}");
    }

    #[test]
    fn a_folder_that_home_cannot_open_is_not_empty() {
        use std::os::unix::fs::PermissionsExt;
        let (home, own) = home();
        let closed = own.join("old");
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        let readable = std::fs::read_dir(&closed).is_ok();
        let answer = ask(home.path(), "list", &format!("{OWN}/old"), json!({}));
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o700)).unwrap();
        // An administrator may read every folder.
        assert!(readable || answer["code"] == "unavailable", "{answer}");
    }

    #[test]
    fn one_file_goes_and_never_a_folder() {
        let (home, own) = home();
        let remove = |name: &str| ask(home.path(), "delete", &format!("{OWN}{name}"), json!({}));
        assert_eq!(remove("/a")["status"], "ok");
        assert!(!own.join("a").exists());
        assert_eq!(remove("/a")["code"], "not_found");
        assert_eq!(remove("/none/x")["code"], "not_found");
        for kept in ["/old", "/way-out", ""] {
            assert_eq!(remove(kept)["code"], "invalid", "{kept}");
        }
        assert!(own.join("old/x").is_file() && own.join("way-out").is_symlink());
    }

    #[test]
    fn other_places_of_the_person_are_not_the_apps() {
        let (home, _) = home();
        let documents = home.path().join("Users/ada/Documents");
        std::fs::create_dir_all(&documents).unwrap();
        std::fs::write(documents.join("letter"), "Dear Bob").unwrap();
        for address in [
            "localhost://Users/ada/Documents/letter",
            "localhost://Users/ada/Documents",
            "localhost://Users/ada/.AppData",
            "localhost://Users/ada",
            "localhost://Users/ada/.AppData/notes.key/../../Documents/letter",
        ] {
            for operation in ["list", "delete"] {
                let answer = ask(home.path(), operation, address, json!({}));
                assert_eq!(answer["code"], "denied", "{operation} {address}");
            }
        }
        assert!(documents.join("letter").is_file());
    }

    #[test]
    fn a_plain_list_or_delete_is_not_answered_here() {
        for request in [
            json!({}),
            json!({"recursive": true}),
            json!({"one_file": false}),
        ] {
            assert!(!is_asked("delete", &request) && !is_asked("list", &request));
        }
        assert!(!is_asked(
            "read",
            &json!({"one_file": true, "everything_inside": true})
        ));
    }
}
