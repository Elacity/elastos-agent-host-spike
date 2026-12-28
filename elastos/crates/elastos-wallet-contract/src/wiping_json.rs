//! Own partial JSON containers throughout deserialization. A field guard around
//! a completed Value alone cannot clean up an unfinished map or array.

use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::fmt;
use zeroize::Zeroize;

/// Opaque wallet material. Treat all text as sensitive, including fields from
/// newer schemas and invalid objects that will fail validation.
#[derive(Default, PartialEq, Serialize)]
#[serde(transparent)]
pub struct WipingJson(Value);

impl From<Value> for WipingJson {
    fn from(value: Value) -> Self {
        Self(value)
    }
}

impl From<WipingJson> for Value {
    fn from(guarded: WipingJson) -> Self {
        guarded.into_value()
    }
}

impl std::ops::Deref for WipingJson {
    type Target = Value;
    fn deref(&self) -> &Value {
        &self.0
    }
}

impl fmt::Debug for WipingJson {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WipingJson(<redacted>)")
    }
}

impl WipingJson {
    /// Add a field to a recovery object, clearing any displaced value.
    pub fn insert(&mut self, field: impl Into<String>, value: impl Into<Value>) {
        let previous = self
            .0
            .as_object_mut()
            .expect("wallet object")
            .insert(field.into(), value.into());
        if let Some(old) = previous {
            drop(Self(old));
        }
    }

    /// The value itself, for a change that takes no secret out of it.
    pub fn value_mut(&mut self) -> &mut Value {
        &mut self.0
    }

    /// Transfer to another guarded owner or the final response.
    pub fn into_value(mut self) -> Value {
        self.0.take()
    }
}

impl Zeroize for WipingJson {
    fn zeroize(&mut self) {
        wipe_recovery_keys(&mut self.0);
        self.0 = Value::Null;
    }
}

impl Drop for WipingJson {
    fn drop(&mut self) {
        self.zeroize();
    }
}

impl<'de> Deserialize<'de> for WipingJson {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(GuardedVisitor)
    }
}

struct GuardedVisitor;

impl<'de> Visitor<'de> for GuardedVisitor {
    type Value = WipingJson;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_unit<E>(self) -> Result<WipingJson, E> {
        Ok(WipingJson(Value::Null))
    }
    fn visit_bool<E>(self, value: bool) -> Result<WipingJson, E> {
        Ok(WipingJson(value.into()))
    }
    fn visit_i64<E>(self, value: i64) -> Result<WipingJson, E> {
        Ok(WipingJson(value.into()))
    }
    fn visit_u64<E>(self, value: u64) -> Result<WipingJson, E> {
        Ok(WipingJson(value.into()))
    }
    fn visit_f64<E>(self, value: f64) -> Result<WipingJson, E> {
        Ok(WipingJson(value.into()))
    }
    fn visit_str<E>(self, value: &str) -> Result<WipingJson, E> {
        Ok(WipingJson(value.into()))
    }
    fn visit_string<E>(self, value: String) -> Result<WipingJson, E> {
        Ok(WipingJson(Value::String(value)))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<WipingJson, A::Error> {
        let mut result = WipingJson(Value::Array(Vec::new()));
        let items = result.0.as_array_mut().unwrap();
        while let Some(item) = seq.next_element::<WipingJson>()? {
            items.push(item.into_value());
        }
        Ok(result)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<WipingJson, A::Error> {
        let mut result = WipingJson(Value::Object(Default::default()));
        let fields = result.0.as_object_mut().unwrap();
        while let Some(name) = map.next_key::<String>()? {
            if fields.contains_key(&name) {
                return Err(serde::de::Error::custom("duplicate wallet JSON field"));
            }
            let child = map.next_value::<WipingJson>()?;
            fields.insert(name, child.into_value());
        }
        Ok(result)
    }
}

fn wipe_text(text: &mut String) -> bool {
    let mut bytes = zeroize::Zeroizing::new(std::mem::take(text).into_bytes());
    bytes.as_mut_slice().zeroize();
    #[cfg(test)]
    assert!(bytes.iter().all(|&byte| byte == 0));
    !bytes.is_empty()
}

/// Clear an owned wallet document and count nonempty named secrets wiped.
/// Field names affect only the count. All string buffers are zeroized.
pub fn wipe_recovery_keys(value: &mut Value) -> usize {
    let mut count = 0;
    match value {
        Value::String(text) => {
            wipe_text(text);
        }
        Value::Array(items) => {
            for item in items {
                count += wipe_recovery_keys(item);
            }
        }
        Value::Object(fields) => {
            for (name, child) in fields {
                let secret = matches!(
                    name.as_str(),
                    "private_key_hex"
                        | "recovery_key"
                        | "storage_key_hex"
                        | "mnemonic"
                        | "seed"
                        | "recovery_phrase"
                        | "password"
                        | "download_password"
                );
                if let Value::String(text) = child {
                    if wipe_text(text) && secret {
                        count += 1;
                        #[cfg(test)]
                        crate::tests::WIPED_KEYS.set(crate::tests::WIPED_KEYS.get() + 1);
                    }
                } else {
                    count += wipe_recovery_keys(child);
                }
            }
        }
        _ => {}
    }
    count
}
