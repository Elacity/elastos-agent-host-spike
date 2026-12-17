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
    Lookup(&'a str),
    Commit(&'a str, &'a Key),
    Remove(&'a str),
}

fn availability(result: Result<Option<Key>>) -> PlatformKekAvailability {
    match result {
        Ok(_) => PlatformKekAvailability::Available,
        Err(_) => PlatformKekAvailability::Unavailable,
    }
}

async fn perform(store: &mut impl Collection, op: Operation<'_>) -> Result<Option<Key>> {
    ensure!(
        !store.locked().await?,
        "unlock the default Secret Service collection and retry"
    );
    let (did, new) = match op {
        Probe => return Ok(None),
        Access(did, key) => (did, key),
        Commit(did, key) => (did, Some(key)),
        Lookup(did) | Remove(did) => (did, None),
    };
    elastos_identity::decode_did_key(did)?;
    const SERVICE: &str = "org.elastos.runtime.home-kek";
    let attrs = Attributes::from([("service", SERVICE), ("account", did)]);
    let items = store.search(&attrs).await?;
    ensure!(
        items.len() <= 1,
        "ambiguous Home key: check for duplicate Secret Service items for this Home"
    );
    if matches!(op, Lookup(_)) && items.is_empty() {
        return Ok(None);
    }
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
    // Only a retry under the Auth directory lock may reuse an existing item.
    if let (Commit(..), Some(item)) = (op, items.first()) {
        let stored = store.read(item).await?;
        ensure!(bool::from(key.ct_eq(&*stored)), "wrong Home key");
        return Ok(Some(stored));
    }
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

    #[derive(Default)]
    struct StandIn {
        duplicate: bool,
        mismatch: bool,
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
            let mut found: Vec<_> = self.keys.keys().filter(|id| *id == did).cloned().collect();
            if self.duplicate && !found.is_empty() {
                found.push("duplicate".into());
            }
            Ok(found)
        }
        async fn create(&mut self, attrs: Attributes<'_>, key: &Key) -> Result<String> {
            let label = attrs["account"];
            assert!(self.keys.insert(label.into(), key.clone()).is_none());
            Ok(label.into())
        }
        async fn read(&self, item: &String) -> Result<Key> {
            let mut key = self.keys[item].clone();
            if self.mismatch {
                key[0] ^= 1;
            }
            Ok(key)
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
            ..Default::default()
        };
        let a = &elastos_identity::derive_did(&[1; 32]).1;
        let b = &elastos_identity::derive_did(&[2; 32]).1;
        let first = Key::new([3; 32]);
        let second = Key::new([4; 32]);
        assert_eq!(
            availability(perform(&mut store, Probe).await),
            PlatformKekAvailability::Available
        );
        perform(&mut store, Commit(a, &first)).await?;
        perform(&mut store, Commit(a, &first)).await?;
        assert!(perform(&mut store, Commit(a, &second)).await.is_err());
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
                ..Default::default()
            };
            let status = availability(perform(&mut store, Probe).await);
            assert_eq!(status, PlatformKekAvailability::Unavailable);
            for key in [Some(&Key::default()), None] {
                assert!(perform(&mut store, Access(did, key)).await.is_err());
            }
            assert!(store.keys.is_empty());
        }
    }

    #[tokio::test]
    async fn invalid_did_and_ambiguous_items_refuse_access() -> Result<()> {
        let mut store = StandIn {
            locked: Some(false),
            ..Default::default()
        };
        let key = Key::default();
        assert!(perform(&mut store, Access("bad", Some(&key)))
            .await
            .is_err());
        assert!(store.keys.is_empty());
        let did = &elastos_identity::derive_did(&[1; 32]).1;
        assert!(perform(&mut store, Lookup(did)).await?.is_none());
        perform(&mut store, Access(did, Some(&key))).await?;
        store.duplicate = true;
        for op in [
            Lookup(did),
            Access(did, None),
            Commit(did, &key),
            Remove(did),
        ] {
            assert!(perform(&mut store, op)
                .await
                .unwrap_err()
                .to_string()
                .contains("ambiguous"));
        }
        assert!(store.keys.contains_key(did));
        Ok(())
    }

    #[tokio::test]
    async fn post_create_mismatch_rolls_back_only_the_new_item() {
        let did = &elastos_identity::derive_did(&[2; 32]).1;
        for duplicate in [false, true] {
            let mut store = StandIn {
                locked: Some(false),
                duplicate,
                mismatch: !duplicate,
                keys: HashMap::from([("other".into(), Key::default())]),
            };
            let error = perform(&mut store, Access(did, Some(&Key::default())))
                .await
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                if duplicate {
                    "Home key changed"
                } else {
                    "wrong Home key"
                }
            );
            assert!(store.keys.len() == 1 && store.keys.contains_key("other"));
        }
    }
}
