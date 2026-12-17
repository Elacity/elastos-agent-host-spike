#![cfg(all(
    target_os = "linux",
    not(elastos_unsupported_os_check),
    feature = "passphrase-unlock"
))]
use elastos_server::{
    probe_platform_kek, seal_or_unseal_platform_kek, HomeKeyVault, LinuxSecretServiceKek,
    PlatformKekAvailability,
};
use std::collections::HashMap;
use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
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

struct Collection(Entry, Arc<AtomicBool>);
#[zbus::interface(name = "org.freedesktop.Secret.Collection")]
impl Collection {
    #[zbus(property)]
    fn locked(&self) -> bool {
        self.1.load(Ordering::SeqCst)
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

fn removal_command(dir: &std::path::Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_elastos"));
    command
        .env("XDG_DATA_HOME", dir.parent().unwrap())
        .arg("remove-home-kek");
    command
}

fn remove_cli(dir: &std::path::Path, expected_error: Option<&str>) -> anyhow::Result<()> {
    let output = removal_command(dir).output()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if let Some(message) = expected_error {
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains(message), "{stderr}");
    } else {
        assert!(output.status.success(), "{stderr}");
    }
    Ok(())
}

fn check_passphrase_home(dir: &std::path::Path) -> anyhow::Result<()> {
    let enc = dir.join("ElastOS/System/Auth/recovery-archive.key.enc");
    let pending = enc.with_file_name(".recovery-archive.key.enc.pending");
    let unlock =
        |phrase: &str| HomeKeyVault::unlock_with_kek(dir, Zeroizing::new(phrase.to_owned()));
    assert_eq!(
        unlock("").unwrap_err().to_string(),
        "use at least 12 characters"
    );
    assert!(!HomeKeyVault::is_unlocked(dir) && !enc.exists() && !pending.exists());
    unlock("test Home passphrase")?;
    HomeKeyVault::lock(dir);
    let saved = fs::read(&enc)?;
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&saved)?["kek_backend"],
        "passphrase"
    );
    // A passphrase Home can be removed even when the desktop is offline.
    assert!(removal_command(dir)
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}/absent", dir.display())
        )
        .status()?
        .success());
    assert_eq!(fs::read(&enc)?, saved);
    fs::rename(&enc, &pending)?;
    remove_cli(dir, Some("invalid pending Home key"))?;
    assert_eq!(fs::read(&pending)?, saved);
    fs::remove_file(pending)?;
    Ok(())
}

fn refuse_passphrase(dir: &std::path::Path) {
    let error = HomeKeyVault::unlock_with_kek(dir, Zeroizing::new(String::new())).unwrap_err();
    assert_eq!(
        error.to_string(),
        "Home key backend does not match the envelope"
    );
    assert!(!HomeKeyVault::is_unlocked(dir));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn linux_secret_service_home_lifecycle() -> anyhow::Result<()> {
    // A child process can change its bus address without racing other tests.
    if let Some(dir) = std::env::var_os("ELASTOS_TEST_ABSENT_BUS_HOME") {
        let dir = std::path::Path::new(&dir);
        assert_eq!(probe_platform_kek(), PlatformKekAvailability::Unavailable);
        assert!(HomeKeyVault::unlock_with_kek(dir, LinuxSecretServiceKek).is_err());
        assert!(!HomeKeyVault::is_unlocked(dir));
        return remove_cli(dir, Some("cannot connect to the desktop session bus"));
    }
    let provider = std::env::var("ELASTOS_TEST_SECRET_SERVICE").ok();
    if provider.is_none()
        && (std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none()
            || probe_platform_kek() != PlatformKekAvailability::Available)
    {
        return Ok(());
    }
    assert!(!std::env::var("DBUS_SESSION_BUS_ADDRESS")?.is_empty());
    let entry = Entry::default();
    let locked = Arc::new(AtomicBool::new(false));
    let _service = if provider.as_deref() == Some("fixture") {
        Some(
            zbus::connection::Builder::session()?
                .name("org.freedesktop.secrets")?
                .serve_at("/org/freedesktop/secrets", Service)?
                .serve_at(COLLECTION, Collection(entry.clone(), locked.clone()))?
                .serve_at(ITEM, Item(entry.clone()))?
                .build()
                .await?,
        )
    } else {
        None
    };
    assert_eq!(probe_platform_kek(), PlatformKekAvailability::Available);
    let home = tempfile::tempdir()?;
    let dir = &home.path().join("elastos");
    fs::create_dir(dir)?;
    let did = elastos_identity::load_or_create_did(dir)?.1;
    let _cleanup = Cleanup(dir);
    check_passphrase_home(dir)?;
    let unlock = || HomeKeyVault::unlock_with_kek(dir, LinuxSecretServiceKek);
    unlock()?;
    HomeKeyVault::lock(dir);
    let key = seal_or_unseal_platform_kek(&did, None)?;
    if provider.as_deref() == Some("fixture") {
        locked.store(true, Ordering::SeqCst);
        assert_eq!(probe_platform_kek(), PlatformKekAvailability::Unavailable);
        let refusal = "unlock the default Secret Service collection and retry";
        assert_eq!(unlock().unwrap_err().to_string(), refusal);
        assert!(!HomeKeyVault::is_unlocked(dir));
        remove_cli(dir, Some(refusal))?;
        locked.store(false, Ordering::SeqCst);
        assert!(seal_or_unseal_platform_kek(&did, None)? == key);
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
    let wrapped = fs::read(&enc)?;
    refuse_passphrase(dir);
    assert_eq!(fs::read(&enc)?, wrapped);
    fs::rename(&enc, &pending)?;
    refuse_passphrase(dir);
    assert!(!enc.exists() && fs::read(&pending)? == wrapped);
    unlock()?;
    assert!(!pending.exists() && fs::read(&enc)? == wrapped);
    HomeKeyVault::lock(dir);
    unlock()?;
    HomeKeyVault::lock(dir);
    assert!(seal_or_unseal_platform_kek(&did, None)? == key);
    check_removal(dir, &did, key)?;
    assert!(entry.lock().unwrap().is_none());
    Ok(())
}

fn check_removal(dir: &std::path::Path, did: &str, key: Zeroizing<[u8; 32]>) -> anyhow::Result<()> {
    let enc = dir.join("ElastOS/System/Auth/recovery-archive.key.enc");
    let pending = enc.with_file_name(".recovery-archive.key.enc.pending");
    let wrapped = fs::read(&enc)?;
    let offline = Command::new(std::env::current_exe()?)
        .args(["--exact", "linux_secret_service_home_lifecycle"])
        .env("ELASTOS_TEST_ABSENT_BUS_HOME", dir)
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}/absent", dir.display()),
        )
        .output()?;
    assert!(
        offline.status.success(),
        "{}",
        String::from_utf8_lossy(&offline.stdout)
    );
    assert!(String::from_utf8_lossy(&offline.stdout).contains("1 passed; 0 failed"));

    fs::copy(&enc, &pending)?;
    remove_cli(dir, Some("conflicting Home key envelopes"))?;
    assert!(fs::read(&pending)? == wrapped && fs::read(&enc)? == wrapped);
    fs::remove_file(&pending)?;
    let identity = dir.join("identity/device.key");
    let backup = identity.with_extension("saved");
    fs::rename(&identity, &backup)?;
    remove_cli(
        dir,
        Some("restore the Home identity before removing the Home key"),
    )?;
    assert!(!identity.exists());
    fs::rename(backup, identity)?;
    assert!(seal_or_unseal_platform_kek(did, None)? == key);
    remove_cli(dir, None)?;
    assert_eq!(
        seal_or_unseal_platform_kek(did, None)
            .err()
            .unwrap()
            .to_string(),
        "missing Home key"
    );
    // A retry after a crash may see only the pending envelope.
    seal_or_unseal_platform_kek(did, Some(&key))?;
    fs::rename(&enc, &pending)?;
    remove_cli(dir, None)?;
    assert_eq!(
        seal_or_unseal_platform_kek(did, None)
            .err()
            .unwrap()
            .to_string(),
        "missing Home key"
    );
    remove_cli(dir, None)?;
    HomeKeyVault::remove_home_kek(dir)?;
    Ok(())
}
