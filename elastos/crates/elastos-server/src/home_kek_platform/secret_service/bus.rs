use super::*;
use std::time::Duration;
use zbus::zvariant::{OwnedObjectPath as Path, OwnedValue, Value};
use zbus::{address::Transport, Address, Proxy};
use zeroize::Zeroizing;

type Secret = (Path, Vec<u8>, Vec<u8>, String);

const DEST: &str = "org.freedesktop.secrets";
const ITEM: &str = "org.freedesktop.Secret.Item";

struct Desktop {
    collection: Proxy<'static>,
    session: Path,
}

impl Desktop {
    async fn open() -> Result<Self> {
        // The Secret Service plain session is confined to the local Unix socket.
        let address = Address::session()?;
        ensure!(
            matches!(address.transport(), Transport::Unix(_)),
            "local bus required"
        );
        let conn = zbus::connection::Builder::address(address)?
            .build()
            .await
            .context("cannot connect to the desktop session bus")?;
        let root = "/org/freedesktop/secrets";
        let service = Proxy::new(&conn, DEST, root, "org.freedesktop.Secret.Service").await?;
        let path: Path = service.call("ReadAlias", &("default",)).await?;
        ensure!(path.as_str() != "/", "missing default collection");
        let collection = Proxy::new(&conn, DEST, path, "org.freedesktop.Secret.Collection").await?;
        let (_, session): (OwnedValue, Path) = service
            .call("OpenSession", &("plain", Value::from("")))
            .await?;
        ensure!(session.as_str() != "/", "missing session");
        Ok(Self {
            collection,
            session,
        })
    }

    async fn item(&self, path: &Path) -> Result<Proxy<'static>> {
        Ok(Proxy::new(self.collection.connection(), DEST, path.clone(), ITEM).await?)
    }
}

fn item_properties(attrs: Attributes<'_>) -> HashMap<&'static str, Value<'_>> {
    HashMap::from([
        (
            "org.freedesktop.Secret.Item.Label",
            Value::from(attrs["account"]),
        ),
        ("org.freedesktop.Secret.Item.Attributes", Value::from(attrs)),
    ])
}

fn created_item((item, prompt): (Path, Path)) -> Result<Path> {
    ensure!(
        prompt.as_str() == "/" && item.as_str() != "/",
        "creation refused"
    );
    Ok(item)
}

#[test]
fn create_item_maps_attributes_and_refuses_prompts() -> Result<()> {
    let attrs = Attributes::from([("account", "home"), ("service", "runtime")]);
    let properties = item_properties(attrs.clone());
    assert_eq!(
        properties["org.freedesktop.Secret.Item.Label"],
        Value::from("home")
    );
    assert_eq!(
        properties["org.freedesktop.Secret.Item.Attributes"],
        Value::from(attrs)
    );
    let root = Path::try_from("/")?;
    let item = Path::try_from("/item")?;
    assert_eq!(created_item((item.clone(), root.clone()))?, item);
    assert!(created_item((item, Path::try_from("/prompt")?)).is_err());
    assert!(created_item((root.clone(), root)).is_err());
    Ok(())
}

impl Collection for Desktop {
    type Item = Path;

    async fn locked(&self) -> Result<bool> {
        Ok(self.collection.get_property("Locked").await?)
    }

    async fn search(&self, attrs: &Attributes<'_>) -> Result<Vec<Path>> {
        Ok(self.collection.call("SearchItems", &(attrs,)).await?)
    }

    async fn create(&mut self, attrs: Attributes<'_>, key: &Key) -> Result<Path> {
        let properties = item_properties(attrs);
        let mime = "application/octet-stream";
        let secret = (&self.session, &[] as &[u8], &key[..], mime);
        let reply = self
            .collection
            .call("CreateItem", &(properties, secret, false))
            .await?;
        created_item(reply)
    }

    async fn read(&self, item: &Path) -> Result<Key> {
        let item = self.item(item).await?;
        let (session, params, bytes, _): Secret = item.call("GetSecret", &(&self.session,)).await?;
        let bytes = Zeroizing::new(bytes);
        ensure!(
            session == self.session && params.is_empty() && bytes.len() == 32,
            "invalid Home key"
        );
        let mut key = Key::default();
        key.copy_from_slice(&bytes);
        Ok(key)
    }

    async fn delete(&mut self, item: &Path) -> Result<()> {
        let prompt: Path = self.item(item).await?.call("Delete", &()).await?;
        ensure!(prompt.as_str() == "/", "cannot delete Home key silently");
        Ok(())
    }
}

// Custody is synchronous and can run inside either kind of Tokio runtime.
// A dedicated connection ends the Secret Service session on every exit.
fn run(op: Operation<'_>) -> Result<Option<Key>> {
    ensure!(!elastos_identity::object_helper_process(), "Runtime only");
    let worker = || -> Result<_> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                perform(&mut Desktop::open().await?, op).await
            })
            .await?
        })
    };
    std::thread::scope(|scope| {
        let task = std::thread::Builder::new().spawn_scoped(scope, worker)?;
        task.join()
            .map_err(|_| anyhow::anyhow!("Secret Service worker failed"))?
    })
}

pub fn probe_platform_kek() -> PlatformKekAvailability {
    availability(run(Operation::Probe))
}

pub fn seal_or_unseal_platform_kek(did: &str, new: Option<&Key>) -> Result<Key> {
    run(Operation::Access(did, new))?.context("missing Home key")
}

pub(crate) fn commit_platform_kek(did: &str, key: &Key) -> Result<()> {
    run(Operation::Commit(did, key))?.context("missing Home key")?;
    Ok(())
}

pub(crate) fn remove_home_kek(did: &str) -> Result<()> {
    run(Operation::Remove(did)).map(|_| ())
}

pub(crate) fn existing_platform_kek(did: &str) -> Result<Option<Key>> {
    run(Operation::Lookup(did))
}

#[test]
fn helper_and_tcp_bus_are_refused_before_connecting() -> Result<()> {
    use std::os::unix::process::CommandExt;
    const EXPECT: &str = "ELASTOS_TEST_BUS_REFUSAL";
    if let Ok(expected) = std::env::var(EXPECT) {
        assert_eq!(run(Probe).unwrap_err().to_string(), expected);
        return Ok(());
    }
    for (name, expected) in [
        ("object-provider", "Runtime only"),
        ("runtime", "local bus required"),
    ] {
        let status = std::process::Command::new(std::env::current_exe()?)
            .arg0(name)
            .env("ELASTOS_OBJECT_HELPER", "1")
            .env("DBUS_SESSION_BUS_ADDRESS", "tcp:host=127.0.0.1,port=1")
            .env(EXPECT, expected)
            .arg("helper_and_tcp_bus_are_refused_before_connecting")
            .status()?;
        assert!(status.success());
    }
    Ok(())
}
