//! `elastos:webspace/files@0.1.0`: files by name, with types.
//!
//! It gives an app nothing new. Each call is one that the app could make with
//! `elastos:core/providers`, with the same grant and the same names, and Home
//! checks it there. This side only puts it in order: a limit for each call,
//! the pieces of one file, and an error for every answer that is no answer.
use super::handles::webspace::files;
use super::handles::{name_of, Access, Held};
use super::v2::elastos::bus::types::InvokeRequest;
use super::*;
use files::{Condition, Entry, Listing, Piece};
use wasmtime::component::Resource;

/// The most bytes of one `read` or `write`.
const MOST: usize = 512 * 1024;
/// The most names of one `list`.
const NAMES: usize = 500;

/// One call of a service of Home, and its answer's `data`.
pub(super) async fn ask_home(
    access: &Access,
    operation: &str,
    permission: Resource<Held>,
    resource: String,
    body: serde_json::Value,
) -> V2Result<serde_json::Value> {
    let request = InvokeRequest {
        resource,
        operation: operation.into(),
        grant: Some(name_of(access, permission)),
        params: body.to_string().into_bytes(),
    };
    let whole = invoke_whole(access, request, None).await?;
    let mut answer: serde_json::Value =
        serde_json::from_slice(&whole.bytes).map_err(|_| unclear())?;
    if answer["status"] == "ok" {
        return Ok(answer["data"].take());
    }
    let word = |field: &str, other: &str| answer[field].as_str().unwrap_or(other).to_owned();
    let message = word("message", "Home gave no reason");
    Err(match word("code", "").as_str() {
        // The file is another one than the app has read, or there is one.
        "revision_conflict" | "stale_revision" => V2BusError::Conflict(message),
        code => v2_error(bus_error(code, message)),
    })
}

fn unclear() -> V2BusError {
    V2BusError::Internal("Home's answer about this file is not complete".into())
}

/// The entries of `data`, whatever order they came in: after `after`, by name.
fn listing(data: &serde_json::Value, after: Option<&str>) -> V2Result<Listing> {
    let entry = |row: &serde_json::Value| {
        Some(Entry {
            name: row["name"].as_str()?.to_owned(),
            folder: row["is_dir"].as_bool()?,
        })
    };
    let rows = data.as_array().ok_or_else(unclear)?;
    let entries: Option<Vec<_>> = rows.iter().map(entry).collect();
    let mut entries = entries.ok_or_else(unclear)?;
    entries.retain(|entry| after.is_none_or(|after| entry.name.as_str() > after));
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let more = entries.len() > NAMES;
    entries.truncate(NAMES);
    Ok(Listing { entries, more })
}

impl files::Host for ComponentState {}
impl files::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    async fn read(
        access: &Access,
        permission: Resource<Held>,
        file: String,
        start: u64,
        most: u32,
        same: Option<String>,
    ) -> V2Result<Piece> {
        let most = usize::try_from(most).unwrap_or(MOST).min(MOST);
        if most == 0 {
            return Err(V2BusError::Invalid("a read asks for some bytes".into()));
        }
        // One byte more than the app gets, to know whether the file goes on.
        let mut params = serde_json::json!({"offset": start, "length": most + 1});
        if let Some(same) = same {
            params["if_revision"] = same.into();
        }
        let request = InvokeRequest {
            resource: file,
            operation: "read".into(),
            grant: Some(name_of(access, permission)),
            params: params.to_string().into_bytes(),
        };
        let WholeAnswer {
            status, mut bytes, ..
        } = invoke_whole(access, request, None).await?;
        let revision = status.status.strip_prefix("ok;revision=");
        let revision = revision.ok_or_else(unclear)?.to_owned();
        let last = bytes.len() <= most;
        bytes.truncate(most);
        Ok(Piece {
            bytes,
            revision,
            last,
        })
    }

    async fn write(
        access: &Access,
        permission: Resource<Held>,
        file: String,
        bytes: Vec<u8>,
        when: Condition,
    ) -> V2Result<String> {
        if bytes.len() > MOST {
            let why = format!("a file saved at once has at most {MOST} bytes");
            return Err(V2BusError::Invalid(why));
        }
        let mut body = serde_json::json!({"content": {"b64": encode_b64(&bytes)}});
        match when {
            Condition::Always => {}
            Condition::IsNew => body["create_only"] = true.into(),
            Condition::IsUnchanged(revision) if !revision.is_empty() => {
                body["if_revision"] = revision.into();
            }
            Condition::IsUnchanged(_) => {
                return Err(V2BusError::Invalid("this is no revision of a file".into()));
            }
        }
        let data = ask_home(access, "write", permission, file, body).await?;
        let revision = data["revision"].as_str().filter(|it| !it.is_empty());
        // The file is saved. Without its revision the app cannot go on safely.
        Ok(revision.ok_or_else(unclear)?.to_owned())
    }

    async fn list(
        access: &Access,
        permission: Resource<Held>,
        folder: String,
        after: Option<String>,
    ) -> V2Result<Listing> {
        let mut body = serde_json::json!({"everything_inside": true, "most": NAMES + 1});
        if let Some(after) = &after {
            body["after"] = after.as_str().into();
        }
        let data = ask_home(access, "list", permission, folder, body).await?;
        listing(&data, after.as_deref())
    }

    async fn remove(access: &Access, permission: Resource<Held>, file: String) -> V2Result<()> {
        ask_home(
            access,
            "delete",
            permission,
            file,
            serde_json::json!({"one_file": true}),
        )
        .await
        .map(drop)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::handles::lent;
    use super::*;
    use files::HostWithStore as Files;
    use serde_json::{json, Value};

    const FILE: &str = "localhost://Users/self/.AppData/notes/a.txt";
    const FOLDER: &str = "localhost://Users/self/.AppData/notes";

    type Asked = Arc<Mutex<Vec<Value>>>;

    /// An app with a grant for its folder, and a Home that answers this.
    fn app(answer: Value) -> (Store<ComponentState>, Asked) {
        let (store, asked) = home_that_says(answer);
        for action in ["read", "write", "delete"] {
            let mut book = store.data().grants.lock().unwrap();
            assert!(book.hold(action, &format!("{FOLDER}/*"), action));
        }
        (store, asked)
    }

    /// An app, and what it asked of a Home that always says this.
    pub(in super::super) fn home_that_says(answer: Value) -> (Store<ComponentState>, Asked) {
        let asked = Asked::default();
        let seen = asked.clone();
        let mut state = ComponentState::new(None, "app".into(), Some("person".into()));
        state.async_hostcall = Some(Arc::new(move |line, _, _| {
            let line: Value = serde_json::from_str(line).unwrap();
            seen.lock().unwrap().push(line["request"].clone());
            let response = match answer["type"] == "error" {
                true => answer.clone(),
                false => {
                    json!({"type": "resource_result", "uri": "", "operation": "", "result": answer})
                }
            };
            Box::pin(async move { Ok(json!({"id": 1, "response": response}).to_string()) })
        }));
        let engine = ComponentProvider::v2_engine().unwrap();
        let mut store = Store::new(&engine, state);
        store.set_fuel(1_000_000).unwrap();
        (store, asked)
    }

    macro_rules! call {
        ($store:expr, $name:ident($permission:expr, $($argument:expr),*)) => {
            $store
                .run_concurrent(async |access| {
                    let permission = lent(access, $permission);
                    <HasSelf<ComponentState> as Files<ComponentState>>::$name(access, permission, $($argument),*).await
                })
                .await
                .unwrap()
        };
    }

    fn content(bytes: &[u8]) -> Value {
        json!({"status": "ok", "data": {"content": {"b64": encode_b64(bytes)}, "revision": "r1"}})
    }

    #[tokio::test]
    async fn a_read_says_which_state_it_is_and_whether_the_file_goes_on() {
        for (held, most, bytes, last) in [
            (&b"hello"[..], 9, &b"hello"[..], true),
            (b"hello", 4, b"hell", false),
            (b"", 4, b"", true),
        ] {
            let (mut app, asked) = app(content(held));
            let same = Some("r1".to_owned());
            let piece = call!(app, read("read", FILE.into(), 3, most, same)).unwrap();
            assert_eq!((&piece.bytes[..], piece.last), (bytes, last));
            assert_eq!(piece.revision, "r1");
            let body = &asked.lock().unwrap()[0]["body"];
            assert_eq!(body["offset"], 3);
            assert_eq!(
                body["length"],
                most + 1,
                "one more tells whether it goes on"
            );
            assert_eq!(body["if_revision"], "r1");
        }
        let (mut app, asked) = app(content(b""));
        let most = u32::MAX;
        call!(app, read("read", FILE.into(), 0, most, None)).unwrap();
        assert_eq!(asked.lock().unwrap()[0]["body"]["length"], MOST + 1);
        let none = call!(app, read("read", FILE.into(), 0, 0, None));
        assert!(matches!(none, Err(V2BusError::Invalid(_))));
    }

    #[tokio::test]
    async fn a_write_says_when_it_may_take_place() {
        let saved = json!({"status": "ok", "data": {"revision": "r2"}});
        for (when, create, unchanged) in [
            (Condition::Always, Value::Null, Value::Null),
            (Condition::IsNew, true.into(), Value::Null),
            (
                Condition::IsUnchanged("r1".into()),
                Value::Null,
                "r1".into(),
            ),
        ] {
            let (mut app, asked) = app(saved.clone());
            let write = call!(app, write("write", FILE.into(), vec![0, 255], when));
            assert_eq!(write.unwrap(), "r2");
            let asked = asked.lock().unwrap();
            assert_eq!(
                (&asked[0]["uri"], &asked[0]["operation"]),
                (&FILE.into(), &"write".into())
            );
            let body = &asked[0]["body"];
            assert_eq!(body["content"]["b64"], "AP8=");
            assert_eq!(
                (&body["create_only"], &body["if_revision"]),
                (&create, &unchanged)
            );
        }
        let (mut app, asked) = app(saved);
        let empty = Condition::IsUnchanged(String::new());
        for (bytes, when) in [(vec![0; MOST + 1], Condition::Always), (vec![], empty)] {
            let refused = call!(app, write("write", FILE.into(), bytes, when));
            assert!(matches!(refused, Err(V2BusError::Invalid(_))));
        }
        assert!(asked.lock().unwrap().is_empty(), "nothing went to Home");
    }

    #[tokio::test]
    async fn a_list_comes_by_name_and_says_whether_more_come() {
        let row = |name: String, dir: bool| json!({"name": name, "is_file": !dir, "is_dir": dir});
        let rows = vec![
            row("b".into(), true),
            row("c".into(), false),
            row("a".into(), false),
        ];
        let (mut few, asked) = app(json!({"status": "ok", "data": rows}));
        let after = Some("a".to_owned());
        let listing = call!(few, list("read", FOLDER.into(), after)).unwrap();
        let names: Vec<_> = listing
            .entries
            .iter()
            .map(|it| (&it.name[..], it.folder))
            .collect();
        assert_eq!(
            (names, listing.more),
            (vec![("b", true), ("c", false)], false)
        );
        let body = asked.lock().unwrap()[0]["body"].clone();
        assert_eq!(
            (&body["everything_inside"], &body["after"]),
            (&true.into(), &"a".into())
        );

        let rows: Vec<_> = (0..=NAMES).map(|n| row(format!("{n:04}"), false)).collect();
        let (mut many, _) = app(json!({"status": "ok", "data": rows}));
        let listing = call!(many, list("read", FOLDER.into(), None)).unwrap();
        assert_eq!((listing.entries.len(), listing.more), (NAMES, true));
    }

    /// Unknown is not empty and not done.
    #[tokio::test]
    async fn an_answer_that_is_none_is_an_error() {
        let refusal = |code: &str| json!({"status": "error", "code": code, "message": "why"});
        let error = |code: &str| json!({"type": "error", "code": code, "message": "why"});
        type Is = fn(&V2BusError) -> bool;
        let cases: [(Value, Is); 8] = [
            (refusal("not_found"), |it| {
                matches!(it, V2BusError::NotFound(_))
            }),
            (refusal("revision_conflict"), |it| {
                matches!(it, V2BusError::Conflict(_))
            }),
            (refusal("stale_revision"), |it| {
                matches!(it, V2BusError::Conflict(_))
            }),
            (refusal("unavailable"), |it| {
                matches!(it, V2BusError::Unavailable(_))
            }),
            (error("denied"), |it| matches!(it, V2BusError::Denied(_))),
            (json!({"status": "ok"}), |it| {
                matches!(it, V2BusError::Internal(_) | V2BusError::Invalid(_))
            }),
            (json!({"status": "ok", "data": [{"name": "a"}]}), |_| true),
            (json!({}), |_| true),
        ];
        for (answer, is) in cases {
            let whole = !matches!(answer["status"].as_str(), Some("ok") | None);
            let (mut app, _) = app(answer.clone());
            let read = call!(app, read("read", FILE.into(), 0, 9, None)).err();
            assert!(read.as_ref().is_some_and(is), "read {answer}: {read:?}");
            let when = Condition::Always;
            let write = call!(app, write("write", FILE.into(), vec![], when)).err();
            assert!(
                write.as_ref().is_some_and(|it| !whole || is(it)),
                "write {answer}: {write:?}"
            );
            let list = call!(app, list("read", FOLDER.into(), None)).err();
            assert!(
                list.as_ref().is_some_and(|it| !whole || is(it)),
                "list {answer}: {list:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_file_goes_by_its_own_right_and_only_as_one_file() {
        let (mut app, asked) = app(json!({"status": "ok", "data": null}));
        call!(app, remove("delete", FILE.into())).unwrap();
        let body = asked.lock().unwrap()[0]["body"].clone();
        assert_eq!(
            (&body["one_file"], &body["recursive"]),
            (&true.into(), &Value::Null)
        );
        app.data().grants.lock().unwrap().revoke("delete");
        let refused = call!(app, remove("delete", FILE.into()));
        assert!(matches!(refused, Err(V2BusError::Denied(_))));
        assert_eq!(asked.lock().unwrap().len(), 1);
    }
}
