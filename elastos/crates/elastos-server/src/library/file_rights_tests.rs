//! The rights of a file are the person's to give. Home saves, moves and encrypts
//! the file and leaves them as they are, and replaces none that is read-only.

use std::os::unix::fs::PermissionsExt as _;

use super::two_windows_tests::{Home, PERSON};
use super::*;

impl Home {
    fn mode(&self, place: &str) -> u32 {
        let found = std::fs::metadata(self.path(place)).unwrap();
        found.permissions().mode() & 0o777
    }

    fn allow(&self, place: &str, mode: u32) {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(self.path(place), mode).unwrap();
    }

    fn revision(&self, place: &str) -> Value {
        let seen = self.ask(json!({"op": "stat", "uri": self.uri(place)}));
        seen.unwrap()["object"]["revision"].clone()
    }

    fn save(&self, place: &str, revision: Value, text: &[u8]) -> anyhow::Result<Value> {
        let data = base64::engine::general_purpose::STANDARD.encode(text);
        self.ask(json!({
            "op": "write", "uri": self.uri(place), "data": data, "if_revision": revision,
        }))
    }

    /// As an app saves it, in a Home with a passphrase.
    fn app_saves(&self, place: &str, text: &[u8]) -> anyhow::Result<()> {
        let (dir, uri, path) = (self.dir.path(), self.uri(place), self.path(place));
        crate::auth::write_principal_root_object(dir, PERSON, &self.root, &uri, &path, text)
    }
}

const PLAN: &str = "Documents/plan.txt";

#[test]
fn a_save_leaves_the_rights_of_a_file_as_they_are() {
    for encrypted in [false, true] {
        let home = Home::new(encrypted);
        home.upload(PLAN, b"new");
        assert_eq!(home.mode(PLAN), 0o600, "a new file is for its owner only");
        for mode in [0o644, 0o640, 0o600] {
            home.allow(PLAN, mode);
            home.save(PLAN, Value::Null, b"saved").unwrap();
            assert_eq!(home.mode(PLAN), mode, "encrypted {encrypted}");
            home.save(PLAN, home.revision(PLAN), b"again").unwrap();
            assert_eq!(home.mode(PLAN), mode, "encrypted {encrypted}");
            home.app_saves(PLAN, b"by an app").unwrap();
            assert_eq!(home.mode(PLAN), mode, "encrypted {encrypted}");
            assert_eq!(home.holds(PLAN).unwrap(), b"by an app");
        }
    }
}

#[test]
fn a_read_only_file_is_not_replaced_and_the_person_reads_why() {
    for encrypted in [false, true] {
        let home = Home::new(encrypted);
        home.upload(PLAN, b"as it was");
        home.allow(PLAN, 0o444);
        for refused in [
            home.save(PLAN, Value::Null, b"other").unwrap_err(),
            home.save(PLAN, home.revision(PLAN), b"other").unwrap_err(),
            home.app_saves(PLAN, b"other").unwrap_err(),
        ] {
            let answer = provider_error_from("library_error", &refused);
            assert_eq!(
                answer["message"],
                say!("server.this_file_is_read_only_so_it_was_not"),
                "encrypted {encrypted}: {refused:#}"
            );
        }
        assert_eq!(home.holds(PLAN).unwrap(), b"as it was");
        assert_eq!(home.mode(PLAN), 0o444);
        let folder = home.path(PLAN);
        let names = std::fs::read_dir(folder.parent().unwrap()).unwrap();
        assert_eq!(names.count(), 1, "nothing stays beside it");
        home.allow(PLAN, 0o600);
        home.save(PLAN, Value::Null, b"other").unwrap();
        assert_eq!(home.holds(PLAN).unwrap(), b"other");
    }
}

/// An encrypted file is saved anew at its new place, and it is the same file to
/// the person. So is one in a folder.
#[test]
fn a_file_takes_its_rights_along() {
    for encrypted in [false, true] {
        for mode in [0o444, 0o644] {
            let case = format!("encrypted {encrypted}, {mode:o}");
            let home = Home::new(encrypted);
            home.upload(PLAN, b"text");
            home.allow(PLAN, mode);
            std::fs::create_dir_all(home.path("Pictures")).unwrap();
            let go = |op: &str, from: &str, more: Value| {
                let mut request = json!({"op": op, "uri": home.uri(from)});
                let more = more.as_object().unwrap().clone();
                request.as_object_mut().unwrap().extend(more);
                home.ask(request).unwrap();
            };
            go("rename", PLAN, json!({"name": "new.txt"}));
            assert_eq!(home.mode("Documents/new.txt"), mode, "{case}");
            let pictures = json!({"target_parent_uri": home.uri("Pictures")});
            go("move", "Documents/new.txt", pictures);
            assert_eq!(home.mode("Pictures/new.txt"), mode, "{case}");
            go("rename", "Pictures", json!({"name": "Album"}));
            assert_eq!(home.mode("Album/new.txt"), mode, "{case}");
            go("trash", "Album/new.txt", json!({}));
            assert_eq!(home.mode(".Trash/new.txt"), mode, "{case}");
            go("restore", ".Trash/new.txt", json!({}));
            assert_eq!(home.mode("Album/new.txt"), mode, "{case}");
            assert_eq!(home.holds("Album/new.txt").unwrap(), b"text", "{case}");
        }
    }
}

/// A plain file from before the passphrase is encrypted when it is opened. That
/// is no save of the person: it stays read-only, and can still be opened.
#[test]
fn a_file_that_home_encrypts_keeps_its_rights() {
    for mode in [0o444, 0o644] {
        let home = Home::new(true);
        std::fs::create_dir_all(home.path("Documents")).unwrap();
        std::fs::write(home.path(PLAN), b"plain").unwrap();
        home.allow(PLAN, mode);
        assert_eq!(home.holds(PLAN).unwrap(), b"plain");
        assert_ne!(std::fs::read(home.path(PLAN)).unwrap(), b"plain");
        assert_eq!(home.mode(PLAN), mode);
        assert_eq!(home.holds(PLAN).unwrap(), b"plain");
    }
}

/// What Home and the apps keep under `.AppData` is no file of the person's own.
/// It is for its owner only, also when an older one was open to others.
#[test]
fn what_home_and_apps_keep_is_for_its_owner_only() {
    for encrypted in [false, true] {
        for place in [".AppData/notes/list", ".AppData/ElastOS/state.json"] {
            let home = Home::new(encrypted);
            home.app_saves(place, b"one").unwrap();
            for mode in [0o644, 0o444] {
                home.allow(place, mode);
                home.app_saves(place, b"two").unwrap();
                assert_eq!(home.mode(place), 0o600, "{place}, encrypted {encrypted}");
            }
        }
    }
}
