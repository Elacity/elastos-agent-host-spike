//! The Secret Service of a Linux desktop: GNOME Keyring, KWallet and others
//! speak it on the session bus of the person who is signed in.
//!
//! Home uses the default collection and only while it is open. A question that
//! would put a window in front of the person is taken back.

use std::path::Path;
use std::time::{Duration, Instant};

use zeroize::Zeroizing;

use super::dbus::{Address, Bus, BusError, Value};
use super::{Store, Trouble, ITEM_LABEL, SERVICE};
use crate::home_key_custody::Key;

const NAME: &str = "org.freedesktop.secrets";
const ROOT: &str = "/org/freedesktop/secrets";
const SERVICE_API: &str = "org.freedesktop.Secret.Service";
const COLLECTION_API: &str = "org.freedesktop.Secret.Collection";
const ITEM_API: &str = "org.freedesktop.Secret.Item";
const PROMPT_API: &str = "org.freedesktop.Secret.Prompt";
const PROPERTIES_API: &str = "org.freedesktop.DBus.Properties";
/// A path that stands for "none".
const NONE: &str = "/";

fn trouble(error: BusError) -> Trouble {
    match error {
        BusError::NoBus => Trouble::Absent,
        BusError::Broken => Trouble::Silent,
        BusError::Refused(name) => match name.rsplit('.').next().unwrap_or_default() {
            "ServiceUnknown" | "NameHasNoOwner" | "UnknownMethod" | "UnknownInterface"
            | "UnknownObject" | "ExecFailed" | "ChildExited" | "ServiceNotFound" => Trouble::Absent,
            "IsLocked" => Trouble::Locked,
            "NoSuchObject" => Trouble::Gone,
            "AccessDenied" => Trouble::Refused,
            _ => Trouble::Silent,
        },
    }
}

pub(super) struct Desktop {
    address: Option<Address>,
    patience: Duration,
}

impl Desktop {
    /// The bus of the session that Home runs in. A Home that systemd started
    /// for the person may not have been told, so the usual place counts too.
    #[cfg(not(test))]
    pub(super) fn of_this_session() -> Self {
        let named = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default();
        let account = nix::unistd::Uid::effective();
        let usual = format!("/run/user/{account}/bus");
        Self::new(address(&named, Path::new(&usual)))
    }

    fn new(address: Option<Address>) -> Self {
        Self {
            address,
            // The caller stops waiting a little later.
            patience: Duration::from_secs(9),
        }
    }

    fn open(&self) -> Result<Open, Trouble> {
        let address = self.address.as_ref().ok_or(Trouble::Absent)?;
        let until = Instant::now() + self.patience;
        let mut open = Open {
            bus: Bus::connect(address, until).map_err(trouble)?,
            collection: String::new(),
        };
        let alias = [Value::text("default")];
        let named = open.ask(ROOT, SERVICE_API, "ReadAlias", &alias)?;
        open.collection = match named.into_iter().next() {
            Some(Value::Path(none)) if none == NONE => return Err(Trouble::Absent),
            Some(Value::Path(collection)) => collection,
            _ => return Err(Trouble::Silent),
        };
        let state = [Value::text(COLLECTION_API), Value::text("Locked")];
        let locked = open.ask(&open.collection.clone(), PROPERTIES_API, "Get", &state)?;
        match &locked[..] {
            [Value::Variant(locked)] => match **locked {
                Value::Bool(false) => Ok(open),
                Value::Bool(true) => Err(Trouble::Locked),
                _ => Err(Trouble::Silent),
            },
            _ => Err(Trouble::Silent),
        }
    }
}

/// `named` is what the session says. Without a word from it, `usual` counts.
fn address(named: &str, usual: &Path) -> Option<Address> {
    if named.is_empty() {
        usual.exists().then(|| Address::File(usual.into()))
    } else {
        Address::first_local(named)
    }
}

/// A connection to a store whose default collection is open.
struct Open {
    bus: Bus,
    collection: String,
}

/// Where the items of one name are.
struct Found {
    open: Vec<String>,
    locked: usize,
}

fn attributes(item: &str) -> Value {
    let pair =
        |name: &str, value: &str| Value::Entry(Box::new((Value::text(name), Value::text(value))));
    Value::Array(
        "{ss}".into(),
        vec![pair("service", SERVICE), pair("account", item)],
    )
}

impl Open {
    fn ask(
        &mut self,
        path: &str,
        api: &str,
        member: &str,
        values: &[Value],
    ) -> Result<Vec<Value>, Trouble> {
        self.bus
            .call(NAME, path, api, member, values)
            .map_err(trouble)
    }

    /// Both ends are on this computer and belong to this account, so the bus
    /// carries the key as it is.
    fn session(&mut self) -> Result<String, Trouble> {
        let how = [Value::text("plain"), Value::variant(Value::text(""))];
        match self
            .ask(ROOT, SERVICE_API, "OpenSession", &how)?
            .into_iter()
            .nth(1)
        {
            Some(Value::Path(session)) if session != NONE => Ok(session),
            _ => Err(Trouble::Silent),
        }
    }

    fn find(&mut self, item: &str) -> Result<Found, Trouble> {
        let found = self.ask(ROOT, SERVICE_API, "SearchItems", &[attributes(item)])?;
        let [Value::Array(_, open), Value::Array(_, locked)] = &found[..] else {
            return Err(Trouble::Silent);
        };
        let open = open
            .iter()
            .map(|path| match path {
                Value::Path(path) => Ok(path.clone()),
                _ => Err(Trouble::Silent),
            })
            .collect::<Result<_, _>>()?;
        Ok(Found {
            open,
            locked: locked.len(),
        })
    }

    /// A store that wants to ask the person first has done nothing yet.
    fn without_a_prompt(&mut self, prompt: Option<&Value>) -> Result<(), Trouble> {
        match prompt {
            Some(Value::Path(prompt)) if prompt == NONE => Ok(()),
            Some(Value::Path(prompt)) => {
                let _ = self.ask(prompt, PROMPT_API, "Dismiss", &[]);
                Err(Trouble::Locked)
            }
            _ => Err(Trouble::Silent),
        }
    }
}

impl Store for Desktop {
    /// Only whether a session bus is there. Nothing is started for this.
    fn offered(&self) -> bool {
        self.address.is_some()
    }

    fn create(&self, item: &str, key: &Key) -> Result<(), Trouble> {
        let mut open = self.open()?;
        // A store can take a second entry of the same name beside the first.
        let there = open.find(item)?;
        if there.locked > 0 || !there.open.is_empty() {
            return Err(Trouble::Refused);
        }
        let session = open.session()?;
        let property = |name: &str, value| {
            Value::Entry(Box::new((
                Value::text(&format!("{ITEM_API}.{name}")),
                Value::variant(value),
            )))
        };
        let properties = Value::Array(
            "{sv}".into(),
            vec![
                property("Label", Value::text(ITEM_LABEL)),
                property("Attributes", attributes(item)),
            ],
        );
        let secret = Value::Struct(vec![
            Value::Path(session),
            Value::Bytes(Zeroizing::new(Vec::new())),
            Value::Bytes(Zeroizing::new(key.to_vec())),
            Value::text("application/octet-stream"),
        ]);
        // `false`: a key that is there stays there.
        let new = [properties, secret, Value::Bool(false)];
        let made = open.ask(&open.collection.clone(), COLLECTION_API, "CreateItem", &new)?;
        open.without_a_prompt(made.get(1))
    }

    fn read(&self, item: &str) -> Result<Key, Trouble> {
        let mut open = self.open()?;
        let found = open.find(item)?;
        let path = match &found.open[..] {
            [path] => path.clone(),
            [] if found.locked > 0 => return Err(Trouble::Locked),
            [] => return Err(Trouble::Gone),
            // One name has one key. Home does not guess between two.
            _ => return Err(Trouble::Refused),
        };
        let session = open.session()?;
        let answer = open.ask(
            &path,
            ITEM_API,
            "GetSecret",
            &[Value::Path(session.clone())],
        )?;
        let [Value::Struct(secret)] = &answer[..] else {
            return Err(Trouble::Silent);
        };
        let [Value::Path(used), Value::Bytes(parameters), Value::Bytes(key), _] = &secret[..]
        else {
            return Err(Trouble::Silent);
        };
        if *used != session || !parameters.is_empty() {
            return Err(Trouble::Silent);
        }
        Key::from_slice(key, "a Home key has 32 bytes").map_err(|_| Trouble::Refused)
    }

    fn remove(&self, item: &str) -> Result<(), Trouble> {
        let mut open = self.open()?;
        let found = open.find(item)?;
        for path in &found.open {
            let prompt = open.ask(path, ITEM_API, "Delete", &[])?;
            open.without_a_prompt(prompt.first())?;
        }
        if found.locked > 0 {
            return Err(Trouble::Locked);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::stand_in_desktop::{listen, Keyring, Shared};
    use super::*;
    use std::collections::BTreeMap;
    use std::os::unix::net::UnixListener;

    /// A desktop whose store is a stand-in, for one test.
    fn a_desktop() -> (tempfile::TempDir, Desktop, Shared) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bus");
        let keyring = listen(&path);
        let desktop = Desktop::new(Some(Address::File(path)));
        (dir, desktop, keyring)
    }

    #[test]
    fn a_key_goes_to_the_desktop_and_comes_back() {
        let (_dir, desktop, keyring) = a_desktop();
        assert!(desktop.offered());
        let (one, two) = (Key::new([1; 32]), Key::new([2; 32]));
        assert_eq!(desktop.read("one").err(), Some(Trouble::Gone));
        desktop.create("one", &one).unwrap();
        desktop.create("two", &two).unwrap();
        assert!(desktop.read("one").unwrap() == one);
        assert!(desktop.read("two").unwrap() == two);
        assert_eq!(desktop.create("one", &two), Err(Trouble::Refused));
        assert_eq!(keyring.lock().unwrap().items["one"], [1; 32]);
        desktop.remove("one").unwrap();
        desktop.remove("one").unwrap();
        assert_eq!(desktop.read("one").err(), Some(Trouble::Gone));
        assert!(desktop.read("two").unwrap() == two);
    }

    #[test]
    fn a_locked_or_missing_collection_is_never_opened_by_home() {
        for (locked, no_collection, trouble) in [
            (true, false, Trouble::Locked),
            (false, true, Trouble::Absent),
        ] {
            let (_dir, desktop, keyring) = a_desktop();
            *keyring.lock().unwrap() = Keyring {
                locked,
                no_collection,
                items: BTreeMap::from([("one".into(), vec![1; 32])]),
                ..Keyring::default()
            };
            assert_eq!(desktop.read("one").err(), Some(trouble));
            assert_eq!(desktop.create("two", &Key::new([2; 32])), Err(trouble));
            assert_eq!(desktop.remove("one"), Err(trouble));
            let keyring = keyring.lock().unwrap();
            assert_eq!(keyring.items.len(), 1);
            let allowed = ["Hello", "ReadAlias", "Get"];
            assert!(keyring.calls.iter().all(|call| allowed.contains(&&**call)));
        }
    }

    #[test]
    fn an_item_in_a_locked_place_or_a_second_one_is_not_used() {
        let (_dir, desktop, keyring) = a_desktop();
        keyring.lock().unwrap().items = BTreeMap::from([("one+l".into(), vec![1; 32])]);
        assert_eq!(desktop.read("one").err(), Some(Trouble::Locked));
        assert_eq!(desktop.remove("one"), Err(Trouble::Locked));
        keyring.lock().unwrap().items =
            BTreeMap::from([("one".into(), vec![1; 32]), ("one+b".into(), vec![2; 32])]);
        assert_eq!(desktop.read("one").err(), Some(Trouble::Refused));
        // A key of another length is not taken for a Home key.
        keyring.lock().unwrap().items = BTreeMap::from([("one".into(), vec![1; 33])]);
        assert_eq!(desktop.read("one").err(), Some(Trouble::Refused));
    }

    #[test]
    fn a_question_to_the_person_is_taken_back() {
        let (_dir, desktop, keyring) = a_desktop();
        keyring.lock().unwrap().asks_first = true;
        assert_eq!(
            desktop.create("one", &Key::new([1; 32])),
            Err(Trouble::Locked)
        );
        keyring
            .lock()
            .unwrap()
            .items
            .insert("one".into(), vec![1; 32]);
        assert_eq!(desktop.remove("one"), Err(Trouble::Locked));
        assert_eq!(keyring.lock().unwrap().dismissed, 2);
    }

    #[test]
    fn each_error_of_the_other_end_has_its_own_trouble() {
        for (error, trouble) in [
            ("org.freedesktop.DBus.Error.ServiceUnknown", Trouble::Absent),
            ("org.freedesktop.Secret.Error.IsLocked", Trouble::Locked),
            ("org.freedesktop.Secret.Error.NoSuchObject", Trouble::Gone),
            ("org.freedesktop.DBus.Error.AccessDenied", Trouble::Refused),
            ("org.freedesktop.DBus.Error.NoReply", Trouble::Silent),
        ] {
            let (_dir, desktop, keyring) = a_desktop();
            keyring.lock().unwrap().error = Some(error);
            assert_eq!(desktop.read("one").err(), Some(trouble), "{error}");
        }
        let (_dir, desktop, keyring) = a_desktop();
        keyring.lock().unwrap().noise = true;
        assert_eq!(desktop.read("one").err(), Some(Trouble::Silent));
        // A desktop that ends at any moment is a store that did not answer.
        for member in [
            "ReadAlias",
            "Get",
            "SearchItems",
            "OpenSession",
            "GetSecret",
        ] {
            let (_dir, desktop, keyring) = a_desktop();
            desktop.create("one", &Key::new([1; 32])).unwrap();
            keyring.lock().unwrap().leaves_at = Some(member);
            assert_eq!(desktop.read("one").err(), Some(Trouble::Silent));
        }
    }

    #[test]
    fn a_silent_desktop_ends_the_wait() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bus");
        // It takes the connection and never says a word.
        let _listener = UnixListener::bind(&path).unwrap();
        let desktop = Desktop {
            address: Some(Address::File(path)),
            patience: Duration::from_millis(100),
        };
        assert_eq!(desktop.read("one").err(), Some(Trouble::Silent));
    }

    #[test]
    fn without_a_session_there_is_no_store() {
        let dir = tempfile::tempdir().unwrap();
        let usual = dir.path().join("bus");
        assert_eq!(address("", &usual), None);
        assert_eq!(address("tcp:host=127.0.0.1,port=1", &usual), None);
        std::fs::write(&usual, b"").unwrap();
        assert_eq!(address("", &usual), Some(Address::File(usual.clone())));
        // What the session says goes before the usual place.
        assert_eq!(address("tcp:host=127.0.0.1,port=1", &usual), None);
        let nowhere = Desktop::new(None);
        assert!(!nowhere.offered());
        assert_eq!(nowhere.read("one").err(), Some(Trouble::Absent));
        // Nobody listens there.
        let desktop = Desktop::new(Some(Address::File(usual)));
        assert_eq!(desktop.read("one").err(), Some(Trouble::Absent));
    }
}
