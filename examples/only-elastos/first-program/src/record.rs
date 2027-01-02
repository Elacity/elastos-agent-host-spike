//! Home's own list of the apps in its folder: where each one stands, and the
//! name of its content. An installer writes a row when it places an app. Here
//! the system brings the apps, so the first program writes their rows, at each
//! start: an update and the way back both change them.

use serde_json::{Map, Value};

/// The list with the rows of the system's own apps. The rows of the apps that a
/// person has installed stay. A list that cannot be read counts as empty, as it
/// does for Home.
pub fn with_the_systems_apps(list: &[u8], folder: &str, apps: &Map<String, Value>) -> Vec<u8> {
    let mut rows: Map<String, Value> = serde_json::from_slice(list).unwrap_or_default();
    for (name, content) in apps {
        rows.insert(format!("{folder}/{name}"), content.clone());
    }
    let mut text = format!("{:#}", Value::Object(rows)).into_bytes();
    text.push(b'\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_systems_apps_change_and_a_persons_apps_stay() {
        let list = br#"{"/people/elastos/capsules/documents": "old", "/people/elastos/capsules/mine": "own"}"#;
        let apps = json!({ "documents": "new", "people": "p" });
        let read = |list: &[u8]| -> Value {
            let text =
                with_the_systems_apps(list, "/people/elastos/capsules", apps.as_object().unwrap());
            serde_json::from_slice(&text).unwrap()
        };
        assert_eq!(
            read(list),
            json!({
                "/people/elastos/capsules/documents": "new",
                "/people/elastos/capsules/mine": "own",
                "/people/elastos/capsules/people": "p",
            })
        );
        for broken in [&b""[..], b"{", b"[1]"] {
            assert_eq!(read(broken).as_object().unwrap().len(), 2);
        }
    }
}
