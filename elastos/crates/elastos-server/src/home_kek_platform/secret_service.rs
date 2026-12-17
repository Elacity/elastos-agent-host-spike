//! Only the unlocked default collection owns Home keys. Reads never create items.
use super::{Key, PlatformKekAvailability, Result};
use anyhow::{ensure, Context};
use std::collections::HashMap;
use subtle::ConstantTimeEq;
use Operation::*;

#[cfg(target_os = "linux")]
pub(crate) mod bus;

type Attributes<'a> = HashMap<&'a str, &'a str>;

trait Collection {
    type Item: PartialEq;
    async fn locked(&self) -> Result<bool>;
    async fn search(&self, attrs: &Attributes<'_>) -> Result<Vec<Self::Item>>;
    async fn create(&mut self, attrs: Attributes<'_>, key: &Key) -> Result<Self::Item>;
    async fn read(&self, item: &Self::Item) -> Result<Key>;
    async fn delete(&mut self, item: &Self::Item) -> Result<()>;
}

enum Operation<'a> {
    Probe,
    Access(&'a str, Option<&'a Key>),
    Remove(&'a str),
}

fn availability(result: Result<Option<Key>>) -> PlatformKekAvailability {
    match result {
        Ok(_) => PlatformKekAvailability::Available,
        Err(_) => PlatformKekAvailability::Unavailable,
    }
}

async fn perform(store: &mut impl Collection, op: Operation<'_>) -> Result<Option<Key>> {
    ensure!(!store.locked().await?, "locked collection");
    let (did, new) = match op {
        Probe => return Ok(None),
        Access(did, key) => (did, key),
        Remove(did) => (did, None),
    };
    elastos_identity::decode_did_key(did)?;
    const SERVICE: &str = "org.elastos.runtime.home-kek";
    let attrs = Attributes::from([("service", SERVICE), ("account", did)]);
    let items = store.search(&attrs).await?;
    ensure!(items.len() <= 1, "ambiguous Home key");
    if matches!(op, Remove(_)) {
        if let Some(item) = items.first() {
            store.delete(item).await?;
        }
        return Ok(None);
    }
    let Some(key) = new else {
        let item = items.first().context("missing Home key")?;
        return Ok(Some(store.read(item).await?));
    };
    ensure!(items.is_empty(), "Home key already exists");
    let created = store.create(attrs.clone(), key).await?;
    // A concurrent insert must not publish an ambiguous envelope.
    let verified = async {
        let found = store.search(&attrs).await?;
        ensure!(
            found.as_slice() == std::slice::from_ref(&created),
            "Home key changed"
        );
        let stored = store.read(&created).await?;
        ensure!(bool::from(key.ct_eq(&*stored)), "wrong Home key");
        Ok(Some(stored))
    }
    .await;
    if verified.is_err() {
        let _ = store.delete(&created).await;
    }
    verified
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StandIn {
        locked: Option<bool>,
        keys: HashMap<String, Key>,
    }

    impl Collection for StandIn {
        type Item = String;
        async fn locked(&self) -> Result<bool> {
            self.locked.context("no session bus")
        }
        async fn search(&self, attrs: &Attributes<'_>) -> Result<Vec<String>> {
            assert_eq!(attrs["service"], "org.elastos.runtime.home-kek");
            let did = attrs["account"];
            Ok(self.keys.keys().filter(|id| *id == did).cloned().collect())
        }
        async fn create(&mut self, attrs: Attributes<'_>, key: &Key) -> Result<String> {
            let label = attrs["account"];
            assert!(self.keys.insert(label.into(), key.clone()).is_none());
            Ok(label.into())
        }
        async fn read(&self, item: &String) -> Result<Key> {
            Ok(self.keys[item].clone())
        }
        async fn delete(&mut self, item: &String) -> Result<()> {
            self.keys.remove(item);
            Ok(())
        }
    }

    #[tokio::test]
    async fn round_trip_isolates_homes_and_removes_only_one() -> Result<()> {
        let mut store = StandIn {
            locked: Some(false),
            keys: HashMap::new(),
        };
        let a = &elastos_identity::derive_did(&[1; 32]).1;
        let b = &elastos_identity::derive_did(&[2; 32]).1;
        let first = Key::new([3; 32]);
        let second = Key::new([4; 32]);
        assert_eq!(
            availability(perform(&mut store, Probe).await),
            PlatformKekAvailability::Available
        );
        perform(&mut store, Access(a, Some(&first))).await?;
        perform(&mut store, Access(b, Some(&second))).await?;
        assert!(perform(&mut store, Access(a, Some(&second))).await.is_err());
        assert!(perform(&mut store, Access(a, None)).await? == Some(first));
        perform(&mut store, Remove(a)).await?;
        assert!(perform(&mut store, Access(a, None)).await.is_err());
        assert!(perform(&mut store, Access(b, None)).await? == Some(second));
        Ok(())
    }

    #[tokio::test]
    async fn missing_bus_or_locked_collection_refuses_access() {
        let did = &elastos_identity::derive_did(&[1; 32]).1;
        for locked in [None, Some(true)] {
            let mut store = StandIn {
                locked,
                keys: HashMap::new(),
            };
            let status = availability(perform(&mut store, Probe).await);
            assert_eq!(status, PlatformKekAvailability::Unavailable);
            for key in [Some(&Key::default()), None] {
                assert!(perform(&mut store, Access(did, key)).await.is_err());
            }
            assert!(store.keys.is_empty());
        }
    }
}
