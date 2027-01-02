//! What the installed release says that it leaves out.
//!
//! A test release has no server, so parts of Home would lead to nothing there. Its own signed list of parts,
//! `components.json`, names them in `left_out`, and Home shows no way to them. This is the one place that is
//! asked. The official release has no such line, and everything stands there as before.
//!
//! The names are `people` (chats, contacts, invites and sharing with others), `browser`, `models` (those that run
//! on this computer), `updates` (Home looks for none), `paid-content` and `walletconnect`.
//! `scripts/test-release.py` writes them. A name that this version does not know changes nothing.
use std::path::Path;

pub const PEOPLE: &str = "people";
pub const MODELS: &str = "models";
pub const UPDATES: &str = "updates";
pub const WALLETCONNECT: &str = "walletconnect";
const BROWSER: &str = "browser";

/// A Home from source has no list of a release, and an unreadable one says nothing: both leave out nothing.
pub fn left_out(data_dir: &Path) -> Vec<String> {
    let Ok(listed) = std::fs::read(data_dir.join("components.json")) else {
        return Vec::new();
    };
    left_out_from_list(&listed)
}

/// Readers that already have the release list use the same bytes for both decisions.
pub fn left_out_from_list(listed: &[u8]) -> Vec<String> {
    #[derive(serde::Deserialize)]
    struct Release {
        #[serde(default)]
        left_out: Vec<String>,
    }
    serde_json::from_slice(listed).map_or_else(
        |error| {
            tracing::warn!(%error, "The list of this release cannot be read; Home shows everything");
            Vec::new()
        },
        |release: Release| release.left_out,
    )
}

pub fn leaves_out(data_dir: &Path, part: &str) -> bool {
    left_out(data_dir).iter().any(|name| name == part)
}

/// Home's own apps that do nothing without such a part.
pub fn leaves_out_app(data_dir: &Path, app: &str) -> bool {
    match app {
        "chat-room" | "people" => leaves_out(data_dir, PEOPLE),
        "browser" => leaves_out(data_dir, BROWSER),
        _ => false,
    }
}

/// Library offers "Share with contacts" for each file that says `publish`. Whoever has no contacts gets a file
/// without it. What is shared already can still be taken back.
pub fn without_sharing(data_dir: &Path, answer: &mut serde_json::Value) {
    fn take_away(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Array(items) => items.iter_mut().for_each(take_away),
            serde_json::Value::Object(map) => {
                if map.get("schema").and_then(|schema| schema.as_str())
                    == Some(crate::library::LIBRARY_OBJECT_SCHEMA)
                {
                    if let Some(rights) = map.get_mut("capabilities").and_then(|v| v.as_array_mut())
                    {
                        rights.retain(|right| right != "publish");
                    }
                }
                map.values_mut().for_each(take_away);
            }
            _ => {}
        }
    }
    if leaves_out(data_dir, PEOPLE) {
        take_away(answer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn home(listed: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("components.json"), listed).unwrap();
        dir
    }

    const TEST_RELEASE: &str =
        r#"{"external":{},"profiles":{},"left_out":["people","browser","a later name"]}"#;

    #[test]
    fn only_the_release_itself_leaves_something_out() {
        let test = home(TEST_RELEASE);
        for app in ["chat-room", "people", "browser"] {
            assert!(leaves_out_app(test.path(), app), "{app}");
        }
        for app in ["library", "wallet", "system", "assistant", "marketplace"] {
            assert!(!leaves_out_app(test.path(), app), "{app}");
        }
        assert!(!leaves_out(test.path(), WALLETCONNECT));

        // The list of the official release, as it stands in the source.
        let official = home(include_str!("../../../../components.json"));
        let source = tempfile::tempdir().unwrap();
        for listed in [
            &official,
            &home("{"),
            &home(r#"{"left_out":"people"}"#),
            &source,
        ] {
            assert!(left_out(listed.path()).is_empty());
            assert!(!leaves_out_app(listed.path(), "people"));
        }
    }

    /// Through the one place where Home completes what its file helper answered.
    #[test]
    fn a_file_has_no_share_only_where_there_is_nobody_to_share_with() {
        use crate::library::{fill_fenced_library_fields, LIBRARY_OBJECT_SCHEMA};
        let file = |rights| {
            json!({"data": {"objects": [{
                "schema": LIBRARY_OBJECT_SCHEMA,
                "uri": "localhost://Users/maya/Documents/notes.bin",
                "capabilities": rights,
            }]}})
        };
        let whole = file(json!(["open", "publish", "unpublish"]));
        let mut test = whole.clone();
        fill_fenced_library_fields(home(TEST_RELEASE).path(), &mut test);
        assert_eq!(test, file(json!(["open", "unpublish"])));
        let mut official = whole.clone();
        fill_fenced_library_fields(
            home(r#"{"external":{},"profiles":{}}"#).path(),
            &mut official,
        );
        assert_eq!(official, whole);
    }
}
