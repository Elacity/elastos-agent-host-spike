//! The desktop key store of the unit tests, for a program that runs on its own.
//! It listens on a socket of the test, so the program never meets the store of
//! the person who runs the test.

#[path = "../../src/home_key_store/dbus.rs"]
mod dbus;
#[path = "../../src/home_key_store/stand_in_desktop.rs"]
mod stand_in_desktop;

use dbus::{Address, Bus, BusError, Value};
use std::path::Path;
use std::time::{Duration, Instant};

pub struct Desktop(stand_in_desktop::Shared);

impl Desktop {
    pub fn listen(path: &Path) -> Self {
        Self(stand_in_desktop::listen(path))
    }

    pub fn lock(&self, locked: bool) {
        self.0.lock().unwrap().locked = locked;
    }

    pub fn keys(&self) -> Vec<Vec<u8>> {
        self.0.lock().unwrap().items.values().cloned().collect()
    }
}

/// Another program of the same account reaches it as Home does.
#[test]
fn the_stand_in_answers_on_its_socket() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("bus");
    let desktop = Desktop::listen(&path);
    desktop.lock(true);
    let address = Address::first_local(&format!("unix:path={}", path.display())).unwrap();
    let mut bus = Bus::connect(&address, Instant::now() + Duration::from_secs(20)).unwrap();
    let mut ask = |path: &str, member: &str, values: &[Value]| {
        bus.call("org.freedesktop.secrets", path, "test", member, values)
    };
    let alias = ask("/", "ReadAlias", &[Value::text("default")]).unwrap();
    assert_eq!(alias, [Value::Path("/collection/login".into())]);
    let locked = ask("/collection/login", "Get", &[]).unwrap();
    assert_eq!(locked, [Value::variant(Value::Bool(true))]);
    assert_eq!(
        ask("/nowhere", "GetSecret", &[Value::Path("/session/1".into())]),
        Err(BusError::Refused(
            "org.freedesktop.Secret.Error.NoSuchObject".into()
        ))
    );
    assert!(desktop.keys().is_empty());
}
