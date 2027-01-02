//! After a person left: where does this Home still name them?
//!
//! A list of places that somebody keeps up to date forgets one sooner or later.
//! So Home looks through its own folder for the names that the person had here,
//! and says what it finds. For the places it knows, it says why the name is
//! there. Any other place is named as well, and then this Home left something
//! behind that it should not have.

use std::path::Path;

use anyhow::Result;
use elastos_person_parcel::Stays;

/// Programs, app packages and published blocks. They have the same bytes on
/// every Home, whoever uses it.
const NOBODYS: &[&str] = &[
    "capsules",
    "bin",
    "ipfs-repo",
    "public-ipfs",
    "bundles",
    "models",
];
/// The folders of other people. What stands there is theirs: a contact stays in
/// their contacts.
const OF_OTHERS: &[&str] = &["Users", "UsersAI"];
/// A larger file is no record of Home.
const LARGEST: u64 = 64 * 1024 * 1024;
const DEEPEST: usize = 16;

const KNOWN: &[(&str, &str)] = &[
    (
        "ElastOS/System/Auth/",
        say!("server.homes_signed_record_says_that_an_account_was"),
    ),
    (
        "ElastOS/SystemServices/Wallet/",
        say!("server.wallet_keeps_the_marks_that_stop_an_old"),
    ),
    (
        "ElastOS/SystemServices/WalletConnect/revisions/",
        say!("server.a_number_that_stops_an_old_connection_to"),
    ),
    (
        "ElastOS/SystemServices/Library/",
        say!("server.what_you_published_is_listed_with_its"),
    ),
    (
        "ElastOS/System/Moves/",
        say!("server.the_note_about_a_move_of_yours_that_ended"),
    ),
    (
        "collaboration/",
        say!("server.what_you_wrote_in_community_belongs_to"),
    ),
    (
        "providers/model-provider/",
        say!("server.what_models_answered_these_records_run_out"),
    ),
];

/// Home runs apps in a part of its own, with a folder and a signed record of its
/// own. Anything else that names the person there is not known.
const APPS_RECORD: (&str, &str) = (
    "managed-runtimes/",
    say!("server.the_part_of_home_that_runs_apps_has_a_signed"),
);

fn known(path: &str) -> Option<&'static (&'static str, &'static str)> {
    if path.starts_with(APPS_RECORD.0) && path.contains("/ElastOS/System/Auth/") {
        return Some(&APPS_RECORD);
    }
    KNOWN.iter().find(|(place, _)| path.starts_with(place))
}

/// Every place that holds one of `names`, one line for each known group and one
/// for each other file. `but` is a folder that is removed right after.
pub(super) fn of(data_dir: &Path, names: &[String], but: &str) -> Result<Vec<Stays>> {
    let mut found: Vec<Stays> = Vec::new();
    let mut left = vec![(data_dir.to_path_buf(), String::new(), 0)];
    while let Some((folder, path, depth)) = left.pop() {
        let mut entries = std::fs::read_dir(&folder)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = if path.is_empty() {
                name.clone()
            } else {
                format!("{path}/{name}")
            };
            let kind = entry.file_type()?;
            if path == but || depth == 0 && NOBODYS.contains(&name.as_str()) {
                continue;
            }
            let of_others = depth == 1 && OF_OTHERS.contains(&folder_name(&path));
            let named = names.iter().any(|one| name.contains(one.as_str()));
            if kind.is_dir() {
                if named {
                    note(&mut found, &path);
                } else if !of_others && depth < DEEPEST {
                    left.push((entry.path(), path, depth + 1));
                }
            } else if named || (kind.is_file() && holds(&entry.path(), names)?) {
                note(&mut found, &path);
            }
        }
    }
    found.sort_by(|a, b| a.what.cmp(&b.what));
    Ok(found)
}

fn folder_name(path: &str) -> &str {
    path.split('/').next().unwrap_or(path)
}

fn note(found: &mut Vec<Stays>, path: &str) {
    let (what, why) = known(path).map_or(
        (
            path,
            say!("server.this_home_should_not_have_kept_this_please"),
        ),
        |(place, why)| (*place, *why),
    );
    if !found.iter().any(|one| one.what == what) {
        found.push(Stays {
            what: what.into(),
            why: why.into(),
        });
    }
}

fn holds(path: &Path, names: &[String]) -> Result<bool> {
    let bytes = match std::fs::symlink_metadata(path) {
        Ok(file) if file.len() <= LARGEST => match std::fs::read(path) {
            Ok(bytes) => bytes,
            // It went while Home was looking.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        },
        _ => return Ok(false),
    };
    Ok(names
        .iter()
        .any(|name| memchr::memmem::find(&bytes, name.as_bytes()).is_some()))
}

/// Whether Home knows why it still has this.
pub(crate) fn is_known(stays: &Stays) -> bool {
    let mut places = KNOWN.iter().chain([&APPS_RECORD]);
    places.any(|(place, _)| *place == stays.what)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_found_wherever_it_stands() {
        let home = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = home.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let names = ["person:local:77".to_string(), "abcdef77".to_string()];
        write(
            "ElastOS/System/Auth/auth-state.json",
            "{\"p\":\"person:local:77\"}",
        );
        write("ElastOS/System/Auth/other.json", "person:local:77");
        write("Local/new-place/list.json", "[\"person:local:77\"]");
        let apps = "managed-runtimes/home/home/share/elastos";
        write(
            &format!("{apps}/ElastOS/System/Auth/auth-state.json"),
            "person:local:77",
        );
        write(&format!("{apps}/notes.json"), "person:local:77");
        write("Local/abcdef77/list.json", "[]");
        write("Users/of-somebody/contacts.json", "person:local:77");
        write("capsules/chat/data", "person:local:77");
        write("Local/clean.json", "person:local:7");
        write("Local/this/record.json", "person:local:77");
        let found = of(home.path(), &names, "Local/this").unwrap();
        let places: Vec<_> = found.iter().map(|one| one.what.as_str()).collect();
        assert_eq!(
            places,
            [
                "ElastOS/System/Auth/",
                "Local/abcdef77",
                "Local/new-place/list.json",
                "managed-runtimes/",
                "managed-runtimes/home/home/share/elastos/notes.json"
            ]
        );
        let known: Vec<_> = found.iter().map(is_known).collect();
        assert_eq!(known, [true, false, false, true, false]);

        // Their own folder, if it is still there, is found by its name.
        write("Users/abcdef77/a", "");
        let found = of(home.path(), &names, "Local/this").unwrap();
        assert!(found.iter().any(|one| one.what == "Users/abcdef77"));
    }
}
