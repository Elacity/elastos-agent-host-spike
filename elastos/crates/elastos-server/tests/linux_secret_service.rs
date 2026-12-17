#![cfg(all(
    target_os = "linux",
    not(elastos_unsupported_os_check),
    feature = "passphrase-unlock"
))]
use elastos_server::{
    probe_platform_kek, seal_or_unseal_platform_kek, HomeKeyVault, PlatformKekAvailability,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use zbus::zvariant::{OwnedObjectPath as Path, OwnedValue, Value};
use zeroize::Zeroizing;

// The CI fixture serves the wire protocol on a private bus, even on runners
// without a desktop. Do not register this service on a developer's normal bus.
type Secret = (Path, Vec<u8>, Vec<u8>, String);
type Attributes = HashMap<String, String>;
type Entry = Arc<Mutex<Option<(Attributes, Secret)>>>;
const COLLECTION: &str = "/org/freedesktop/secrets/collection/login";
const ITEM: &str = "/org/freedesktop/secrets/collection/login/1";
const SESSION: &str = "/org/freedesktop/secrets/session/1";

fn path(s: &str) -> Path {
    s.try_into().unwrap()
}

struct Service;
#[zbus::interface(name = "org.freedesktop.Secret.Service")]
impl Service {
    fn read_alias(&self, name: &str) -> Path {
        assert_eq!(name, "default");
        path(COLLECTION)
    }
    fn open_session(&self, algorithm: &str, input: Value<'_>) -> (OwnedValue, Path) {
        assert_eq!(algorithm, "plain");
        assert_eq!(input, Value::from(""));
        (input.try_into().unwrap(), path(SESSION))
    }
}

struct Collection(Entry);
#[zbus::interface(name = "org.freedesktop.Secret.Collection")]
impl Collection {
    #[zbus(property)]
    fn locked(&self) -> bool {
        false
    }

    fn search_items(&self, attrs: Attributes) -> Vec<Path> {
        assert_eq!(attrs["service"], "org.elastos.runtime.home-kek");
        let entry = self.0.lock().unwrap();
        entry
            .iter()
            .filter(|(a, _)| *a == attrs)
            .map(|_| path(ITEM))
            .collect()
    }

    fn create_item(
        &self,
        mut properties: HashMap<String, OwnedValue>,
        secret: Secret,
        replace: bool,
    ) -> (Path, Path) {
        let attrs = Attributes::try_from(
            properties
                .remove("org.freedesktop.Secret.Item.Attributes")
                .unwrap(),
        )
        .unwrap();
        let label = String::try_from(
            properties
                .remove("org.freedesktop.Secret.Item.Label")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(attrs["account"], label);
        assert!(!replace && secret.0 == path(SESSION) && secret.1.is_empty());
        assert_eq!(secret.2.len(), 32);
        assert_eq!(secret.3, "application/octet-stream");
        assert!(self.0.lock().unwrap().replace((attrs, secret)).is_none());
        (path(ITEM), path("/"))
    }
}

struct Item(Entry);
#[zbus::interface(name = "org.freedesktop.Secret.Item")]
impl Item {
    fn get_secret(&self, session: Path) -> (Secret,) {
        assert_eq!(session, path(SESSION));
        (self.0.lock().unwrap().as_ref().unwrap().1.clone(),)
    }
    fn delete(&self) -> Path {
        assert!(self.0.lock().unwrap().take().is_some());
        path("/")
    }
}

struct Cleanup<'a>(&'a std::path::Path);
impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        HomeKeyVault::lock(self.0);
        let _ = HomeKeyVault::remove_home_kek(self.0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn linux_secret_service_home_lifecycle() -> anyhow::Result<()> {
    let provider = std::env::var("ELASTOS_TEST_SECRET_SERVICE").ok();
    if provider.is_none()
        && (std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none()
            || probe_platform_kek() != PlatformKekAvailability::Available)
    {
        return Ok(());
    }
    assert!(!std::env::var("DBUS_SESSION_BUS_ADDRESS")?.is_empty());
    let entry = Entry::default();
    let _service = if provider.as_deref() == Some("fixture") {
        Some(
            zbus::connection::Builder::session()?
                .name("org.freedesktop.secrets")?
                .serve_at("/org/freedesktop/secrets", Service)?
                .serve_at(COLLECTION, Collection(entry.clone()))?
                .serve_at(ITEM, Item(entry.clone()))?
                .build()
                .await?,
        )
    } else {
        None
    };
    assert_eq!(probe_platform_kek(), PlatformKekAvailability::Available);
    let home = tempfile::tempdir()?;
    let dir = home.path();
    let did = elastos_identity::load_or_create_did(dir)?.1;
    let _cleanup = Cleanup(dir);
    let unlock = || HomeKeyVault::unlock_with_kek(dir, Zeroizing::new(String::new()));
    unlock()?;
    HomeKeyVault::lock(dir);
    let key = seal_or_unseal_platform_kek(&did, None)?;
    if provider.as_deref() == Some("fixture") {
        let original = entry.lock().unwrap().as_ref().unwrap().1.clone();
        for field in 0..3 {
            let mut bad = original.clone();
            match field {
                0 => bad.0 = path("/other"),
                1 => bad.1.push(1),
                _ => bad.2.truncate(31),
            }
            entry.lock().unwrap().as_mut().unwrap().1 = bad;
            let error = seal_or_unseal_platform_kek(&did, None).err().unwrap();
            assert_eq!(error.to_string(), "invalid Home key");
        }
        entry.lock().unwrap().as_mut().unwrap().1 = original;
    }
    // Model interruption after insertion with the real adapter. The retry
    // finishes the rename, then a normal reopen uses the saved backend.
    let enc = dir.join("ElastOS/System/Auth/recovery-archive.key.enc");
    let pending = enc.with_file_name(".recovery-archive.key.enc.pending");
    let wrapped = std::fs::read(&enc)?;
    std::fs::rename(&enc, &pending)?;
    unlock()?;
    assert!(!pending.exists() && std::fs::read(&enc)? == wrapped);
    HomeKeyVault::lock(dir);
    unlock()?;
    HomeKeyVault::lock(dir);
    assert!(seal_or_unseal_platform_kek(&did, None)? == key);
    HomeKeyVault::remove_home_kek(dir)?;
    assert_eq!(
        seal_or_unseal_platform_kek(&did, None)
            .err()
            .unwrap()
            .to_string(),
        "missing Home key"
    );
    assert!(entry.lock().unwrap().is_none());
    Ok(())
}
