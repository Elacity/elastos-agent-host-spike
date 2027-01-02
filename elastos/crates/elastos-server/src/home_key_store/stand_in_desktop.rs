//! A desktop's key store at the other end of a real local socket. Tests use it
//! in place of the one that belongs to a person.

use std::collections::BTreeMap;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::sync::{Arc, Mutex};

use zeroize::Zeroizing;

use super::dbus::other_end::OtherEnd;
use super::dbus::Value;

/// A desktop's store at the other end of a real socket, for one test.
#[derive(Default)]
pub(super) struct Keyring {
    pub(super) items: BTreeMap<String, Vec<u8>>,
    pub(super) locked: bool,
    pub(super) no_collection: bool,
    pub(super) asks_first: bool,
    /// Answers with this error instead.
    pub(super) error: Option<&'static str>,
    /// Answers these many bytes that are no message.
    pub(super) noise: bool,
    /// Goes away when it is asked for this.
    pub(super) leaves_at: Option<&'static str>,
    pub(super) dismissed: usize,
    pub(super) calls: Vec<String>,
}

pub(super) type Shared = Arc<Mutex<Keyring>>;

fn account_of(value: &Value) -> String {
    let Value::Array(_, pairs) = value else {
        panic!("attributes");
    };
    assert!(pairs.contains(&Value::Entry(Box::new((
        Value::text("service"),
        Value::text("org.elastos.runtime.home-key")
    )))));
    pairs
        .iter()
        .find_map(|pair| match pair {
            Value::Entry(pair) if pair.0 == Value::text("account") => match &pair.1 {
                Value::Str(account) => Some(account.clone()),
                _ => None,
            },
            _ => None,
        })
        .expect("an account")
}

fn paths(paths: Vec<String>) -> Value {
    Value::Array("o".into(), paths.into_iter().map(Value::Path).collect())
}

impl Keyring {
    fn does(
        &mut self,
        member: &str,
        path: &str,
        values: &[Value],
    ) -> Result<Vec<Value>, &'static str> {
        let none = Value::Path("/".into());
        let item = |path: &str| {
            path.strip_prefix("/items/")
                .map(str::to_owned)
                .ok_or("org.freedesktop.Secret.Error.NoSuchObject")
        };
        Ok(match member {
            "ReadAlias" => {
                assert_eq!(values, [Value::text("default")]);
                vec![if self.no_collection {
                    none
                } else {
                    Value::Path("/collection/login".into())
                }]
            }
            "Get" => {
                assert_eq!(path, "/collection/login");
                vec![Value::variant(Value::Bool(self.locked))]
            }
            "OpenSession" => {
                assert_eq!(values[0], Value::text("plain"));
                vec![
                    Value::variant(Value::text("")),
                    Value::Path("/session/1".into()),
                ]
            }
            "SearchItems" => {
                let account = account_of(&values[0]);
                let found: Vec<_> = self
                    .items
                    .keys()
                    .filter(|name| name.split('+').next() == Some(&account))
                    .map(|name| format!("/items/{name}"))
                    .collect();
                let locked: Vec<_> = found
                    .iter()
                    .filter(|p| p.ends_with("+l"))
                    .cloned()
                    .collect();
                let open = found.into_iter().filter(|p| !p.ends_with("+l")).collect();
                vec![paths(open), paths(locked)]
            }
            "CreateItem" => {
                let Value::Array(_, properties) = &values[0] else {
                    panic!("properties");
                };
                let property = |name: &str| {
                    properties
                        .iter()
                        .find_map(|property| match property {
                            Value::Entry(pair) if pair.0 == Value::text(name) => match &pair.1 {
                                Value::Variant(value) => Some((**value).clone()),
                                _ => None,
                            },
                            _ => None,
                        })
                        .expect("the property")
                };
                assert_eq!(path, "/collection/login");
                assert_eq!(
                    property("org.freedesktop.Secret.Item.Label"),
                    Value::text("ElastOS Home key")
                );
                assert_eq!(values[2], Value::Bool(false));
                if self.asks_first {
                    return Ok(vec![none, Value::Path("/prompt/1".into())]);
                }
                let account = account_of(&property("org.freedesktop.Secret.Item.Attributes"));
                let Value::Struct(secret) = &values[1] else {
                    panic!("secret");
                };
                let Value::Bytes(key) = &secret[2] else {
                    panic!("key");
                };
                self.items.insert(account.clone(), key.to_vec());
                vec![Value::Path(format!("/items/{account}")), none]
            }
            "GetSecret" => {
                let key = self.items[&item(path)?].clone();
                vec![Value::Struct(vec![
                    values[0].clone(),
                    Value::Bytes(Zeroizing::new(vec![])),
                    Value::Bytes(Zeroizing::new(key)),
                    Value::text("text/plain"),
                ])]
            }
            "Delete" => {
                if self.asks_first {
                    return Ok(vec![Value::Path("/prompt/1".into())]);
                }
                self.items.remove(&item(path)?);
                vec![none]
            }
            "Dismiss" => {
                assert_eq!(path, "/prompt/1");
                self.dismissed += 1;
                vec![]
            }
            "Hello" => vec![Value::text(":1.7")],
            other => panic!("{other}"),
        })
    }
}

/// Listens at `path` as the session bus of a desktop does, with this store on
/// it. One thread takes the connections one after the other until the test ends.
pub(super) fn listen(path: &Path) -> Shared {
    let listener = UnixListener::bind(path).unwrap();
    let keyring = Shared::default();
    std::thread::spawn({
        let keyring = keyring.clone();
        move || {
            for stream in listener.incoming() {
                let Ok(mut end) = OtherEnd::welcome(stream.unwrap()) else {
                    continue;
                };
                while let Ok(call) = end.next() {
                    let mut keyring = keyring.lock().unwrap();
                    keyring.calls.push(call.member.clone());
                    if keyring.leaves_at == Some(&*call.member) {
                        break;
                    }
                    let hello = call.member == "Hello";
                    if keyring.noise && !hello {
                        let _ = end.raw(&[b'x'; 64]);
                        break;
                    }
                    let answer = match keyring.error.filter(|_| !hello) {
                        Some(error) => Err(error),
                        None => keyring.does(&call.member, &call.path, &call.values),
                    };
                    drop(keyring);
                    if end.answer(&call, answer).is_err() {
                        break;
                    }
                }
            }
        }
    });
    keyring
}
