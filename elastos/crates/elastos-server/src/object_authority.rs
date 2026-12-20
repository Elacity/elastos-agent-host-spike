//! Runtime authority for one object operation.
//!
//! Runtime owns principal/root resolution and supplies the envelope over its
//! trusted channel. Parsing checks that assertion; it does not authenticate a
//! caller-supplied envelope. This module performs no storage or key acquisition.

use anyhow::{anyhow, bail};
use serde::Deserialize;
use serde_json::Value;

const SCHEMA: &str = "elastos.object-authority/v1";
const VERSION: u32 = 1;
const WIRE_FIELD: &str = "_runtime_object_authority";
const MISSING_ENVELOPE: &str = "object request requires a runtime authority envelope";
const PRINCIPAL_MISMATCH: &str = "object authority principal does not match the request";
const UNSUPPORTED: &str = "unsupported object authority envelope";
const BAD_ROOT: &str = "object authority requires a stored principal root";
const METADATA_ONLY: &str = "metadata authority cannot access object content";
pub(crate) const KEY_REQUIRED: &str = "protected content requires its matching data key";

/// Immutable, validated principal/root binding. Only the wire validator constructs it.
pub struct ObjectAuthorityV1 {
    principal_id: String,
    root: String,
    access: Access,
    key: Option<crate::auth::reads::RootDataKey>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ObjectAuthorityWire {
    schema: String,
    version: u32,
    principal_id: String,
    root: String,
    access: Access,
}

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum Access {
    Metadata {},
    StoredUnprotected {},
    Protected { data_key_id: String },
}

/// A content capability borrows its immutable context and any supplied key.
/// Private fields keep metadata access from constructing a content capability.
pub struct ContentAccess<'a> {
    authority: &'a ObjectAuthorityV1,
    protection: ContentProtection<'a>,
}

/// Storage must handle the explicit protection choice before writing content.
/// A protected choice always carries a key; plaintext requires stored authority.
pub enum ContentProtection<'a> {
    StoredUnprotected,
    Protected { data_key: &'a [u8; 32] },
}

/// Which access the envelope grants, so a store classifies without reading
/// error text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum AuthorityAccess {
    Metadata,
    StoredUnprotected,
    Protected,
}

/// The canonical walk trims, then resolves. Its final component has to be the
/// raw directory, so a trimmed mark cannot select `Users` or `self`. Call it
/// after `validate_principal_localhost_root`, which leaves the directory as the
/// last `/` segment.
fn canonical_root_preserves_directory(root: &str) -> bool {
    let Some(resolved) =
        elastos_common::localhost::rooted_localhost_fs_path(std::path::Path::new("."), root)
    else {
        return false;
    };
    resolved.file_name().and_then(|name| name.to_str()) == root.rsplit('/').next()
}

fn is_lowercase_hex(byte: u8) -> bool {
    matches!(byte, b'0'..=b'9' | b'a'..=b'f')
}

impl ObjectAuthorityV1 {
    /// Validate a trusted Runtime assertion before the caller enters storage.
    /// Unknown envelope and access fields refuse, including legacy key fields.
    pub fn from_request(request: &Value) -> anyhow::Result<Self> {
        if request.get("data_key").is_some() || request.get("_runtime_object_dek").is_some() {
            bail!(UNSUPPORTED);
        }
        let raw = request
            .get(WIRE_FIELD)
            .ok_or_else(|| anyhow!(MISSING_ENVELOPE))?;
        let wire = ObjectAuthorityWire::deserialize(raw).map_err(|_| anyhow!(UNSUPPORTED))?;
        if wire.schema != SCHEMA || wire.version != VERSION {
            bail!(UNSUPPORTED);
        }
        if elastos_runtime::auth::validate_auth_token_like_id(&wire.principal_id, "principal_id")
            .is_err()
            || request.get("principal_id").and_then(Value::as_str)
                != Some(wire.principal_id.as_str())
        {
            bail!(PRINCIPAL_MISMATCH);
        }
        if elastos_runtime::auth::validate_principal_localhost_root(&wire.root).is_err()
            || !canonical_root_preserves_directory(&wire.root)
        {
            bail!(BAD_ROOT);
        }
        if let Access::Protected { data_key_id } = &wire.access {
            if !data_key_id.starts_with("pdek:") {
                bail!(KEY_REQUIRED);
            }
            if data_key_id
                .strip_prefix("pdek:")
                .is_some_and(|digest| digest.len() != 32)
            {
                bail!(KEY_REQUIRED);
            }
            if data_key_id
                .strip_prefix("pdek:")
                .is_some_and(|digest| !digest.bytes().all(is_lowercase_hex))
            {
                bail!(KEY_REQUIRED);
            }
        }
        Ok(Self {
            principal_id: wire.principal_id,
            root: wire.root,
            access: wire.access,
            key: None,
        })
    }

    pub fn principal_id(&self) -> &str {
        &self.principal_id
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub(crate) fn bind(
        &mut self,
        key: Option<crate::auth::reads::RootDataKey>,
    ) -> anyhow::Result<()> {
        if key.is_some() || self.access_kind() != AuthorityAccess::Metadata {
            self.content_access(key.as_deref())?;
        }
        self.key = key;
        Ok(())
    }

    pub(crate) fn bound_content(&self) -> anyhow::Result<ContentProtection<'_>> {
        Ok(self.content_access(self.key.as_deref())?.protection)
    }

    pub(crate) fn data_key_id(&self) -> Option<&str> {
        match &self.access {
            Access::Protected { data_key_id } => Some(data_key_id),
            _ => None,
        }
    }

    pub(crate) fn access_kind(&self) -> AuthorityAccess {
        match self.access {
            Access::Metadata {} => AuthorityAccess::Metadata,
            Access::StoredUnprotected {} => AuthorityAccess::StoredUnprotected,
            Access::Protected { .. } => AuthorityAccess::Protected,
        }
    }

    /// Admit content using an explicitly supplied key, without acquiring one.
    /// Metadata always refuses. Only stored-unprotected authority admits plaintext.
    pub fn content_access<'a>(
        &'a self,
        data_key: Option<&'a [u8; 32]>,
    ) -> anyhow::Result<ContentAccess<'a>> {
        let protection = match &self.access {
            Access::Metadata {} => bail!(METADATA_ONLY),
            Access::StoredUnprotected {} => {
                if data_key.is_some() {
                    bail!("stored-unprotected authority received a protected content key");
                }
                ContentProtection::StoredUnprotected
            }
            Access::Protected { data_key_id } => {
                let data_key = data_key.ok_or_else(|| anyhow!(KEY_REQUIRED))?;
                if crate::auth::principal_data_key_id(data_key) != *data_key_id {
                    bail!(KEY_REQUIRED);
                }
                ContentProtection::Protected { data_key }
            }
        };
        Ok(ContentAccess {
            authority: self,
            protection,
        })
    }
}

impl ContentAccess<'_> {
    pub fn authority(&self) -> &ObjectAuthorityV1 {
        self.authority
    }

    pub fn protection(&self) -> &ContentProtection<'_> {
        &self.protection
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::Cell;

    fn request(access: Value) -> Value {
        json!({
            "principal_id": "person:local:ada",
            WIRE_FIELD: {
                "schema": SCHEMA,
                "version": VERSION,
                "principal_id": "person:local:ada",
                "root": "localhost://Users/stored-root",
                "access": access
            }
        })
    }

    fn unprotected_request() -> Value {
        request(json!({"mode": "stored_unprotected"}))
    }

    fn request_with_principal(principal_id: &str) -> Value {
        let mut request = unprotected_request();
        request["principal_id"] = json!(principal_id);
        request[WIRE_FIELD]["principal_id"] = json!(principal_id);
        request
    }

    fn request_with_root(root: &str) -> Value {
        let mut request = unprotected_request();
        request[WIRE_FIELD]["root"] = json!(root);
        request
    }

    // This storage stand-in is reached only with a content capability. It
    // records both entry and the selected protection, rather than error wording.
    fn write_content(access: ContentAccess<'_>, storage: &Cell<usize>) -> bool {
        storage.set(storage.get() + 1);
        matches!(access.protection(), ContentProtection::StoredUnprotected)
    }

    fn attempt_write(
        request: &Value,
        key: Option<&[u8; 32]>,
        storage: &Cell<usize>,
    ) -> anyhow::Result<bool> {
        let authority = ObjectAuthorityV1::from_request(request)?;
        Ok(write_content(authority.content_access(key)?, storage))
    }

    fn assert_refused_before_storage(request: &Value, key: Option<&[u8; 32]>) {
        let storage = Cell::new(0);
        let result = attempt_write(request, key, &storage);
        assert_eq!(storage.get(), 0, "refused request entered storage");
        assert!(result.is_err(), "request unexpectedly admitted");
    }

    #[test]
    fn object_authority_refuses_top_level_caller_keys_before_storage() {
        for field in ["data_key", "_runtime_object_dek"] {
            let mut request = unprotected_request();
            request[field] = json!("ab".repeat(32));
            assert_refused_before_storage(&request, None);
        }
    }

    #[test]
    fn row_a_missing_envelope_refuses_before_storage() {
        let mut request = unprotected_request();
        request.as_object_mut().unwrap().remove(WIRE_FIELD);
        assert_refused_before_storage(&request, None);
    }

    #[test]
    fn row_a_wrong_principal_refuses_before_storage() {
        let mut request = unprotected_request();
        request["principal_id"] = json!("person:local:other");
        assert_refused_before_storage(&request, None);
    }

    #[test]
    fn row_a_unsupported_schema_refuses_before_storage() {
        let mut request = unprotected_request();
        request[WIRE_FIELD]["schema"] = json!("elastos.object-authority/v2");
        assert_refused_before_storage(&request, None);
    }

    #[test]
    fn row_a_unknown_fields_refuse_before_storage() {
        let mut request = unprotected_request();
        request[WIRE_FIELD]["extra"] = json!(true);
        assert_refused_before_storage(&request, None);
    }

    #[test]
    fn row_b_metadata_cannot_invoke_content_write() {
        let request = request(json!({"mode": "metadata"}));
        let authority = ObjectAuthorityV1::from_request(&request).unwrap();
        assert_eq!(authority.principal_id(), "person:local:ada");
        assert_eq!(authority.root(), "localhost://Users/stored-root");
        assert_refused_before_storage(&request, None);
        assert_refused_before_storage(&request, Some(&[7; 32]));
    }

    #[test]
    fn row_b_missing_key_cannot_select_plaintext() {
        let key = [7; 32];
        let request = request(json!({
            "mode": "protected", "data_key_id": crate::auth::principal_data_key_id(&key)
        }));
        assert_refused_before_storage(&request, None);
        assert_refused_before_storage(&request, Some(&[8; 32]));
        let storage = Cell::new(0);
        assert!(!attempt_write(&request, Some(&key), &storage).unwrap());
        assert_eq!(storage.get(), 1);
        let authority = ObjectAuthorityV1::from_request(&request).unwrap();
        let access = authority.content_access(Some(&key)).unwrap();
        assert_eq!(access.authority().root(), authority.root());
        match access.protection() {
            ContentProtection::Protected { data_key } => assert_eq!(*data_key, &key),
            ContentProtection::StoredUnprotected => panic!("protected access became plaintext"),
        }
    }

    #[test]
    fn only_explicit_stored_unprotected_access_admits_plaintext() {
        let request = unprotected_request();
        let storage = Cell::new(0);
        assert!(attempt_write(&request, None, &storage).unwrap());
        assert_eq!(storage.get(), 1);
        assert_refused_before_storage(&request, Some(&[7; 32]));
        let mut missing_access = request;
        missing_access[WIRE_FIELD]
            .as_object_mut()
            .unwrap()
            .remove("access");
        assert_refused_before_storage(&missing_access, None);
    }

    #[test]
    fn malformed_authority_and_nested_unknown_fields_refuse() {
        let mut request = unprotected_request();
        for value in [Value::Null, json!("envelope"), json!({})] {
            request[WIRE_FIELD] = value;
            assert_refused_before_storage(&request, None);
        }
        let mut request = unprotected_request();
        request[WIRE_FIELD]["version"] = json!(2);
        assert_refused_before_storage(&request, None);
        for access in [
            json!({"mode": "metadata", "extra": true}),
            json!({"mode": "stored_unprotected", "data_key": null}),
            json!({"mode": "protected"}),
            json!({"mode": "protected", "data_key_id": "invalid"}),
            json!({"mode": "protected", "data_key_id": "pdek:bad"}),
            json!({"mode": "future"}),
        ] {
            assert_refused_before_storage(&super::tests::request(access), None);
        }
    }

    #[test]
    fn root_is_stored_unchanged_and_invalid_roots_refuse() {
        let mut request = unprotected_request();
        request[WIRE_FIELD]["root"] = json!("localhost://UsersAI/stored-agent");
        let authority = ObjectAuthorityV1::from_request(&request).unwrap();
        assert_eq!(authority.root(), "localhost://UsersAI/stored-agent");
        for root in ["localhost://Users/a%2fb", "localhost://Users/a.b"] {
            request[WIRE_FIELD]["root"] = json!(root);
            let authority = ObjectAuthorityV1::from_request(&request).unwrap();
            assert_eq!(authority.root(), root);
        }
        for root in [
            "",
            "localhost://Users/",
            "localhost://Users/../Auth",
            "localhost://Users/a/b",
            "localhost://Users/a\\b",
            "localhost://ElastOS/System/Auth",
        ] {
            request[WIRE_FIELD]["root"] = json!(root);
            assert_refused_before_storage(&request, None);
        }
    }

    #[test]
    fn from_request_refuses_invalid_data_key_id() {
        let req = request(json!({"mode": "protected", "data_key_id": "invalid"}));
        assert!(ObjectAuthorityV1::from_request(&req).is_err());
    }

    #[test]
    fn from_request_refuses_short_pdek() {
        let req = request(json!({"mode": "protected", "data_key_id": "pdek:bad"}));
        assert!(ObjectAuthorityV1::from_request(&req).is_err());
    }

    #[test]
    fn from_request_refuses_metadata_unknown_field() {
        let req = request(json!({"mode": "metadata", "extra": true}));
        assert!(ObjectAuthorityV1::from_request(&req).is_err());
    }

    #[test]
    fn from_request_refuses_empty_principal_id() {
        let req = request_with_principal("");
        assert!(ObjectAuthorityV1::from_request(&req).is_err());
    }

    #[test]
    fn from_request_refuses_directory_self() {
        for root in ["localhost://Users/self", "localhost://UsersAI/self"] {
            assert!(
                ObjectAuthorityV1::from_request(&request_with_root(root)).is_err(),
                "{root}"
            );
        }
    }

    #[test]
    fn from_request_enforces_directory_length_bound() {
        let accepted = format!("localhost://Users/{}", "a".repeat(256));
        let authority = ObjectAuthorityV1::from_request(&request_with_root(&accepted)).unwrap();
        assert_eq!(authority.root(), accepted);
        let refused = format!("localhost://Users/{}", "a".repeat(257));
        assert!(ObjectAuthorityV1::from_request(&request_with_root(&refused)).is_err());
    }

    #[test]
    fn from_request_enforces_directory_character_bounds() {
        for directory in [
            "a/b",
            "a\\b",
            "a b",
            "a\nb",
            "a\u{0001}b",
            ".",
            "..",
            "\u{00A0}",
            "self\u{00A0}",
        ] {
            let root = format!("localhost://Users/{directory}");
            assert!(
                ObjectAuthorityV1::from_request(&request_with_root(&root)).is_err(),
                "{directory:?}"
            );
        }
    }

    #[test]
    fn from_request_enforces_principal_id_length_bound() {
        let accepted = "p".repeat(512);
        let authority =
            ObjectAuthorityV1::from_request(&request_with_principal(&accepted)).unwrap();
        assert_eq!(authority.principal_id(), accepted);
        let refused = "p".repeat(513);
        assert!(ObjectAuthorityV1::from_request(&request_with_principal(&refused)).is_err());
    }

    #[test]
    fn from_request_enforces_principal_id_character_bounds() {
        for principal_id in [
            " ", "\t", "\n", "\u{0001}", "a/b", "a\\b", ".", "..", "\u{00A0}",
        ] {
            assert!(
                ObjectAuthorityV1::from_request(&request_with_principal(principal_id)).is_err(),
                "{principal_id:?}"
            );
        }
    }

    #[test]
    fn from_request_refuses_unicode_whitespace_canonical_parsers_collapse() {
        assert!(ObjectAuthorityV1::from_request(&request_with_principal("\u{00A0}")).is_err());
        for root in [
            "localhost://Users/\u{00A0}",
            "localhost://Users/self\u{00A0}",
            "localhost://UsersAI/\u{00A0}",
            "localhost://UsersAI/self\u{00A0}",
        ] {
            assert!(
                ObjectAuthorityV1::from_request(&request_with_root(root)).is_err(),
                "{root:?}"
            );
        }
    }

    #[test]
    fn object_authority_and_elastos_auth_agree_on_tricky_inputs() {
        let mut principals = vec![
            "person:local:ada".to_string(),
            "self".to_string(),
            ".hidden".to_string(),
            String::new(),
            " ".to_string(),
            "\t".to_string(),
            "\n".to_string(),
            "\r".to_string(),
            "\u{0001}".to_string(),
            "\u{007F}".to_string(),
            "\u{00A0}".to_string(),
            "\u{2003}".to_string(),
            "\u{3000}".to_string(),
            "\u{2028}".to_string(),
            "\u{00A0}ada".to_string(),
            "ada\u{00A0}".to_string(),
            "a\u{00A0}b".to_string(),
            "a/b".to_string(),
            "a\\b".to_string(),
            "a b".to_string(),
            ".".to_string(),
            "..".to_string(),
            "localhost://Users/stored-root".to_string(),
        ];
        principals.push("p".repeat(512));
        principals.push("p".repeat(513));
        principals.push("é".repeat(256));
        principals.push("é".repeat(257));
        let mut admitted_principals = 0;
        for principal_id in &principals {
            let auth_ok =
                elastos_auth::validate_auth_token_like_id(principal_id, "principal_id").is_ok();
            let object_ok =
                ObjectAuthorityV1::from_request(&request_with_principal(principal_id)).is_ok();
            assert_eq!(auth_ok, object_ok, "principal {principal_id:?}");
            admitted_principals += usize::from(object_ok);
        }
        assert!(admitted_principals > 0 && admitted_principals < principals.len());

        let mut roots = vec![
            "localhost://Users/stored-root".to_string(),
            "localhost://UsersAI/stored-agent".to_string(),
            "localhost://Users/a%2fb".to_string(),
            "localhost://Users/a.b".to_string(),
            "localhost://Users/.hidden".to_string(),
            "localhost://Users/self".to_string(),
            "localhost://UsersAI/self".to_string(),
            "localhost://Users/.".to_string(),
            "localhost://Users/..".to_string(),
            "localhost://Users/".to_string(),
            "localhost://Users/a/b".to_string(),
            "localhost://Users/a\\b".to_string(),
            "localhost://Users/a b".to_string(),
            "localhost://Users/a\nb".to_string(),
            "localhost://Users/a\u{0001}b".to_string(),
            "localhost://Users/\u{00A0}self".to_string(),
            "localhost://Users/a\u{00A0}b".to_string(),
            "localhost://ElastOS/System/Auth".to_string(),
            "localhost://users/stored-root".to_string(),
            "localhost://Users/../Auth".to_string(),
            String::new(),
        ];
        roots.push(format!("localhost://Users/{}", "a".repeat(256)));
        roots.push(format!("localhost://Users/{}", "a".repeat(257)));
        roots.push(format!("localhost://UsersAI/{}", "a".repeat(256)));
        roots.push(format!("localhost://UsersAI/{}", "b".repeat(257)));
        roots.push(format!("localhost://Users/{}", "é".repeat(128)));
        roots.push(format!("localhost://Users/{}", "é".repeat(129)));
        let mut admitted_roots = 0;
        for root in &roots {
            let auth_ok = elastos_auth::validate_principal_localhost_root(root).is_ok();
            let object_ok = ObjectAuthorityV1::from_request(&request_with_root(root)).is_ok();
            assert_eq!(auth_ok, object_ok, "root {root:?}");
            admitted_roots += usize::from(object_ok);
        }
        assert!(admitted_roots > 0 && admitted_roots < roots.len());

        // The one deliberate difference: elastos-auth admits these roots, and
        // the canonical walk refuses them because it trims the directory away.
        for root in [
            "localhost://Users/\u{00A0}",
            "localhost://Users/self\u{00A0}",
            "localhost://UsersAI/\u{00A0}",
            "localhost://UsersAI/self\u{00A0}",
        ] {
            assert!(elastos_auth::validate_principal_localhost_root(root).is_ok());
            assert!(!canonical_root_preserves_directory(root), "{root:?}");
            let refused = ObjectAuthorityV1::from_request(&request_with_root(root)).is_err();
            assert!(refused, "{root:?}");
        }
    }

    #[test]
    fn from_request_requires_lowercase_pdek_hex() {
        let upper = format!("pdek:{}", "A".repeat(32));
        let mixed = format!("pdek:{}F", "a".repeat(31));
        let non_hex = format!("pdek:{}", "g".repeat(32));
        for data_key_id in [upper, mixed, non_hex] {
            let req = request(json!({"mode": "protected", "data_key_id": data_key_id}));
            assert!(ObjectAuthorityV1::from_request(&req).is_err());
        }
        let key = [7; 32];
        let req = request(json!({
            "mode": "protected",
            "data_key_id": crate::auth::principal_data_key_id(&key)
        }));
        assert!(ObjectAuthorityV1::from_request(&req).is_ok());
    }
}
