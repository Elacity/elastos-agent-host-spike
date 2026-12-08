//! Signed `elastos.module.v1` record.
//!
//! The caller hashes the module bytes with the custom section removed.
//! This module does not read `WASM`. The signature is
//! `SHA-256(elastos.module.v1 || 0 || canonical payload)` via
//! [`crate::crypto::domain_separated_digest`], then `Ed25519` `verify_strict`.
//! Dependency order is the signer's order.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Schema string and the `WASM` custom section name.
pub const SCHEMA: &str = "elastos.module.v1";
/// Domain separator for [`crate::crypto::domain_separated_digest`].
pub const DOMAIN: &str = "elastos.module.v1";
/// Largest accepted record, checked before any `JSON` parse.
pub const MAX_RECORD_BYTES: usize = 8 * 1024;
/// Most dependencies a record may pin.
pub const MAX_DEPENDENCIES: usize = 32;
const MAX_NAME_LEN: usize = 128;
const MAX_JSON_DEPTH: u32 = 8;

/// One dependency the signer pins and the verifier re-hashes.
#[derive(Debug, Clone, Copy)]
pub struct ModuleDependency<'a> {
    pub name: &'a str,
    pub bytes: &'a [u8],
}

/// A dependency whose bytes matched the signed pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedDependency {
    pub name: String,
    pub sha256: [u8; 32],
}

/// A record whose signature, module bytes, and dependency list all matched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedModuleRecord {
    pub name: String,
    pub creator_did: String,
    pub module_sha256: [u8; 32],
    pub dependencies: Vec<VerifiedDependency>,
}

/// Why a record was refused. Each variant is one plain-word sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleRecordError {
    OversizeRecord,
    RecordTooDeep,
    DuplicateKey,
    RecordRefused,
    TooManyDependencies,
    UnknownField,
    BadSchema,
    BadName,
    DuplicateDependency,
    NoncanonicalHex,
    NoncanonicalJson,
    NoncanonicalDid,
    EmptyTrustedCreatorSet,
    BlankTrustedCreator,
    NoncanonicalTrustedCreator,
    UntrustedCreator,
    BadSignature,
    ModuleHashMismatch,
    DependencyListMismatch,
}

impl ModuleRecordError {
    /// The plain words a caller shows for this refusal.
    pub const fn text(self) -> &'static str {
        match self {
            Self::OversizeRecord => "oversize record",
            Self::RecordTooDeep => "record too deep",
            Self::DuplicateKey => "duplicate key",
            Self::RecordRefused => "record refused",
            Self::TooManyDependencies => "too many dependencies",
            Self::UnknownField => "unknown field",
            Self::BadSchema => "bad schema",
            Self::BadName => "bad name",
            Self::DuplicateDependency => "duplicate dependency",
            Self::NoncanonicalHex => "noncanonical hex",
            Self::NoncanonicalJson => "noncanonical json",
            Self::NoncanonicalDid => "noncanonical creator did",
            Self::EmptyTrustedCreatorSet => "empty trusted creator set",
            Self::BlankTrustedCreator => "blank trusted creator",
            Self::NoncanonicalTrustedCreator => "noncanonical trusted creator",
            Self::UntrustedCreator => "untrusted creator",
            Self::BadSignature => "bad signature",
            Self::ModuleHashMismatch => "module hash mismatch",
            Self::DependencyListMismatch => "dependency list mismatch",
        }
    }
}

impl fmt::Display for ModuleRecordError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.text())
    }
}

impl std::error::Error for ModuleRecordError {}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDependency {
    name: String,
    sha256: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRecord {
    schema: String,
    name: String,
    creator_did: String,
    module_sha256: String,
    dependencies: Vec<RawDependency>,
    signature: String,
}

struct CheckedRecord {
    creator_key: ed25519_dalek::VerifyingKey,
    module_sha256: [u8; 32],
    dependencies: Vec<VerifiedDependency>,
    signature: [u8; 64],
}

/// Sign `module_bytes` and `dependencies` in the order given.
pub fn sign_module_record(
    signing_key: &ed25519_dalek::SigningKey,
    name: &str,
    module_bytes: &[u8],
    dependencies: &[ModuleDependency<'_>],
) -> Result<Vec<u8>, ModuleRecordError> {
    check_name(name)?;
    if dependencies.len() > MAX_DEPENDENCIES {
        return Err(ModuleRecordError::TooManyDependencies);
    }
    let mut seen = BTreeSet::new();
    for dependency in dependencies {
        check_name(dependency.name)?;
        if !seen.insert(dependency.name) {
            return Err(ModuleRecordError::DuplicateDependency);
        }
    }
    let mut record = RawRecord {
        schema: SCHEMA.to_owned(),
        name: name.to_owned(),
        creator_did: elastos_identity::encode_signing_key_did(signing_key),
        module_sha256: hex::encode(sha256(module_bytes)),
        dependencies: dependencies
            .iter()
            .map(|dependency| RawDependency {
                name: dependency.name.to_owned(),
                sha256: hex::encode(sha256(dependency.bytes)),
            })
            .collect(),
        signature: String::new(),
    };
    let payload = payload_bytes(&record)?;
    let (signature, signer_did) =
        crate::crypto::domain_separated_sign(signing_key, DOMAIN, &payload);
    if signer_did != record.creator_did {
        return Err(ModuleRecordError::RecordRefused);
    }
    record.signature = signature;
    let bytes = record_bytes(&record)?;
    if bytes.len() > MAX_RECORD_BYTES {
        return Err(ModuleRecordError::OversizeRecord);
    }
    Ok(bytes)
}

/// Verify `record` against the module bytes, the dependency list, and the
/// trusted creator `DID`s. An empty or blank trust set refuses every record.
pub fn verify_module_record(
    record: &[u8],
    module_bytes: &[u8],
    dependencies: &[ModuleDependency<'_>],
    trusted_creator_dids: &[&str],
) -> Result<VerifiedModuleRecord, ModuleRecordError> {
    screen_trust(trusted_creator_dids)?;
    if record.len() > MAX_RECORD_BYTES {
        return Err(ModuleRecordError::OversizeRecord);
    }
    json_nesting(record)?;
    refuse_duplicate_keys(record)?;
    let value: Value =
        serde_json::from_slice(record).map_err(|_| ModuleRecordError::RecordRefused)?;
    dependency_count(&value)?;
    let raw = parse_record(value)?;
    let checked = check_shape(&raw)?;
    if !trusted_creator_dids
        .iter()
        .any(|did| *did == raw.creator_did)
    {
        return Err(ModuleRecordError::UntrustedCreator);
    }
    let payload = payload_bytes(&raw)?;
    if record_bytes(&raw)? != record {
        return Err(ModuleRecordError::NoncanonicalJson);
    }
    let digest = crate::crypto::domain_separated_digest(DOMAIN, &payload);
    let signature = ed25519_dalek::Signature::from_slice(&checked.signature)
        .map_err(|_| ModuleRecordError::BadSignature)?;
    crate::crypto::verify_digest_uncached(&checked.creator_key, &digest, &signature)
        .map_err(|_| ModuleRecordError::BadSignature)?;
    if checked.module_sha256 != sha256(module_bytes) {
        return Err(ModuleRecordError::ModuleHashMismatch);
    }
    if !same_dependencies(&checked.dependencies, dependencies) {
        return Err(ModuleRecordError::DependencyListMismatch);
    }
    Ok(VerifiedModuleRecord {
        name: raw.name,
        creator_did: raw.creator_did,
        module_sha256: checked.module_sha256,
        dependencies: checked.dependencies,
    })
}

fn screen_trust(trusted: &[&str]) -> Result<(), ModuleRecordError> {
    if trusted.is_empty() {
        return Err(ModuleRecordError::EmptyTrustedCreatorSet);
    }
    for did in trusted {
        if did.is_empty() || did.chars().any(char::is_whitespace) {
            return Err(ModuleRecordError::BlankTrustedCreator);
        }
        canonical_verifying_key(did, ModuleRecordError::NoncanonicalTrustedCreator)?;
    }
    Ok(())
}

fn json_nesting(bytes: &[u8]) -> Result<(), ModuleRecordError> {
    let mut depth = 0u32;
    let mut in_string = false;
    let mut escape = false;
    for byte in bytes {
        if in_string {
            if escape {
                escape = false;
                continue;
            }
            match byte {
                b'\\' => escape = true,
                b'"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > MAX_JSON_DEPTH {
                    return Err(ModuleRecordError::RecordTooDeep);
                }
            }
            b'}' | b']' => {
                if depth == 0 {
                    return Err(ModuleRecordError::RecordRefused);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    Ok(())
}

fn refuse_duplicate_keys(bytes: &[u8]) -> Result<(), ModuleRecordError> {
    match serde_json::from_slice::<NoRepeatedKey>(bytes) {
        Ok(_) => Ok(()),
        Err(error) if error.to_string().contains("duplicate key") => {
            Err(ModuleRecordError::DuplicateKey)
        }
        Err(_) => Err(ModuleRecordError::RecordRefused),
    }
}

fn dependency_count(value: &Value) -> Result<(), ModuleRecordError> {
    let Some(dependencies) = value.get("dependencies") else {
        return Ok(());
    };
    let Some(list) = dependencies.as_array() else {
        return Err(ModuleRecordError::RecordRefused);
    };
    if list.len() > MAX_DEPENDENCIES {
        return Err(ModuleRecordError::TooManyDependencies);
    }
    Ok(())
}

fn parse_record(value: Value) -> Result<RawRecord, ModuleRecordError> {
    RawRecord::deserialize(value).map_err(|error| {
        if error.to_string().contains("unknown field") {
            ModuleRecordError::UnknownField
        } else {
            ModuleRecordError::RecordRefused
        }
    })
}

fn check_shape(raw: &RawRecord) -> Result<CheckedRecord, ModuleRecordError> {
    if raw.schema != SCHEMA {
        return Err(ModuleRecordError::BadSchema);
    }
    check_name(&raw.name)?;
    let creator_key =
        canonical_verifying_key(&raw.creator_did, ModuleRecordError::NoncanonicalDid)?;
    let module_sha256 = decode_lower_hex(&raw.module_sha256)?;
    let signature = decode_lower_hex(&raw.signature)?;
    let mut seen = BTreeSet::new();
    let mut dependencies = Vec::with_capacity(raw.dependencies.len());
    for dependency in &raw.dependencies {
        check_name(&dependency.name)?;
        if !seen.insert(dependency.name.as_str()) {
            return Err(ModuleRecordError::DuplicateDependency);
        }
        dependencies.push(VerifiedDependency {
            name: dependency.name.clone(),
            sha256: decode_lower_hex(&dependency.sha256)?,
        });
    }
    Ok(CheckedRecord {
        creator_key,
        module_sha256,
        dependencies,
        signature,
    })
}

fn check_name(name: &str) -> Result<(), ModuleRecordError> {
    let letters = name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'_' || byte == b'-');
    if !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && letters
        && name != "."
        && name != ".."
        && !name.starts_with('.')
        && !name.ends_with('.')
    {
        Ok(())
    } else {
        Err(ModuleRecordError::BadName)
    }
}

fn canonical_verifying_key(
    did: &str,
    error: ModuleRecordError,
) -> Result<ed25519_dalek::VerifyingKey, ModuleRecordError> {
    let elastos_identity::DidKeyPublic::Ed25519(key) =
        elastos_identity::decode_did_key_public(did).map_err(|_| error)?;
    let encoded = elastos_identity::encode_did_key(&key).map_err(|_| error)?;
    if encoded != did {
        return Err(error);
    }
    Ok(key)
}

fn decode_lower_hex<const N: usize>(text: &str) -> Result<[u8; N], ModuleRecordError> {
    if text.len() != N * 2 || !is_lower_hex(text) {
        return Err(ModuleRecordError::NoncanonicalHex);
    }
    let mut out = [0u8; N];
    hex::decode_to_slice(text, &mut out).map_err(|_| ModuleRecordError::NoncanonicalHex)?;
    Ok(out)
}

fn is_lower_hex(text: &str) -> bool {
    text.bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn same_dependencies(pinned: &[VerifiedDependency], got: &[ModuleDependency<'_>]) -> bool {
    pinned.len() == got.len()
        && pinned
            .iter()
            .zip(got.iter())
            .all(|(pinned, got)| pinned.name == got.name && pinned.sha256 == sha256(got.bytes))
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn payload_fields(record: &RawRecord) -> Vec<(&'static str, Value)> {
    vec![
        ("creator_did", Value::String(record.creator_did.clone())),
        ("dependencies", dependency_values(&record.dependencies)),
        ("module_sha256", Value::String(record.module_sha256.clone())),
        ("name", Value::String(record.name.clone())),
        ("schema", Value::String(record.schema.clone())),
    ]
}

fn payload_bytes(record: &RawRecord) -> Result<Vec<u8>, ModuleRecordError> {
    canonical_bytes(&payload_fields(record))
}

fn record_bytes(record: &RawRecord) -> Result<Vec<u8>, ModuleRecordError> {
    let mut fields = payload_fields(record);
    fields.push(("signature", Value::String(record.signature.clone())));
    canonical_bytes(&fields)
}

fn dependency_values(dependencies: &[RawDependency]) -> Value {
    let values = dependencies
        .iter()
        .map(|dependency| {
            let mut object = BTreeMap::new();
            object.insert("name".to_owned(), Value::String(dependency.name.clone()));
            object.insert(
                "sha256".to_owned(),
                Value::String(dependency.sha256.clone()),
            );
            let map: serde_json::Map<String, Value> = object.into_iter().collect();
            Value::Object(map)
        })
        .collect();
    Value::Array(values)
}

fn canonical_bytes(fields: &[(&str, Value)]) -> Result<Vec<u8>, ModuleRecordError> {
    let mut object = BTreeMap::new();
    for (key, value) in fields {
        object.insert((*key).to_owned(), value.clone());
    }
    let map: serde_json::Map<String, Value> = object.into_iter().collect();
    serde_json::to_vec(&Value::Object(map)).map_err(|_| ModuleRecordError::RecordRefused)
}

struct NoRepeatedKey;

impl<'de> Deserialize<'de> for NoRepeatedKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(Walk)
    }
}

struct Walk;

impl<'de> Visitor<'de> for Walk {
    type Value = NoRepeatedKey;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JSON with no key written twice in one object")
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
        Ok(NoRepeatedKey)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
        Ok(NoRepeatedKey)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
        Ok(NoRepeatedKey)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
        Ok(NoRepeatedKey)
    }

    fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
        Ok(NoRepeatedKey)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(NoRepeatedKey)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Self::Value, A::Error> {
        while list.next_element::<NoRepeatedKey>()?.is_some() {}
        Ok(NoRepeatedKey)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut object: A) -> Result<Self::Value, A::Error> {
        let mut seen = BTreeSet::new();
        while let Some(key) = object.next_key::<String>()? {
            if seen.contains(&key) {
                return Err(de::Error::custom(format!("duplicate key `{key}`")));
            }
            seen.insert(key);
            object.next_value::<NoRepeatedKey>()?;
        }
        Ok(NoRepeatedKey)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest(bytes: &[u8]) -> [u8; 32] {
        Sha256::digest(bytes).into()
    }

    fn creator(seed: u8) -> (ed25519_dalek::SigningKey, String) {
        let key = ed25519_dalek::SigningKey::from_bytes(&[seed; 32]);
        let did = elastos_identity::encode_signing_key_did(&key);
        (key, did)
    }

    fn sample() -> (
        ed25519_dalek::SigningKey,
        String,
        Vec<u8>,
        Vec<u8>,
        Vec<u8>,
        Vec<u8>,
    ) {
        let (key, did) = creator(7);
        let module = b"\0asm\x01\0\0\0module-body".to_vec();
        let left = b"left-bytes".to_vec();
        let right = b"right-bytes".to_vec();
        let record = sign_module_record(
            &key,
            "demo",
            &module,
            &[
                ModuleDependency {
                    name: "left",
                    bytes: &left,
                },
                ModuleDependency {
                    name: "right",
                    bytes: &right,
                },
            ],
        )
        .expect("sample signs");
        (key, did, record, module, left, right)
    }

    fn listed<'a>(left: &'a [u8], right: &'a [u8]) -> [ModuleDependency<'a>; 2] {
        [
            ModuleDependency {
                name: "left",
                bytes: left,
            },
            ModuleDependency {
                name: "right",
                bytes: right,
            },
        ]
    }

    fn refusal(result: Result<VerifiedModuleRecord, ModuleRecordError>, words: &str) {
        match result {
            Ok(_) => panic!("expected {words}"),
            Err(error) => assert_eq!(error.to_string(), words, "expected {words}"),
        }
    }

    fn rewrite(record: &[u8], field: &str, value: &str) -> Vec<u8> {
        let mut parsed: Value = serde_json::from_slice(record).unwrap();
        parsed[field] = Value::String(value.to_owned());
        serde_json::to_vec(&parsed).unwrap()
    }

    fn payload_without_signature(record: &[u8]) -> Vec<u8> {
        let mut parsed: Value = serde_json::from_slice(record).unwrap();
        parsed.as_object_mut().unwrap().remove("signature");
        serde_json::to_vec(&parsed).unwrap()
    }

    fn uppercase_one_letter(text: &str) -> String {
        let mut bytes = text.as_bytes().to_vec();
        let index = bytes
            .iter()
            .position(|byte| byte.is_ascii_lowercase())
            .expect("a lowercase hex letter");
        bytes[index] = bytes[index].to_ascii_uppercase();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn module_record_refuses_changed_byte_changed_deps_or_untrusted_creator_did() {
        accepts_a_signed_record();
        accepts_a_module_with_no_dependencies();
        accepts_the_dependency_cap();
        refuses_a_changed_module_byte();
        refuses_changed_dependency_lists();
        refuses_tampered_metadata_and_digest();
        refuses_a_forged_signature_and_wrong_domain();
        refuses_untrusted_and_empty_creators();
        refuses_bounds_and_noncanonical_records();
        signer_refuses_bad_inputs();
    }

    fn accepts_a_signed_record() {
        let (key, did, record, module, left, right) = sample();
        let parsed: Value = serde_json::from_slice(&record).unwrap();
        assert_eq!(serde_json::to_vec(&parsed).unwrap(), record);
        assert_eq!(parsed["schema"], SCHEMA);
        assert_eq!(parsed["name"], "demo");
        assert_eq!(parsed["creator_did"], did);
        assert_eq!(parsed["module_sha256"], hex::encode(digest(&module)));
        assert_eq!(parsed["dependencies"][0]["name"], "left");
        assert_eq!(
            parsed["dependencies"][0]["sha256"],
            hex::encode(digest(&left))
        );
        assert_eq!(parsed["dependencies"][1]["name"], "right");
        assert_eq!(
            parsed["dependencies"][1]["sha256"],
            hex::encode(digest(&right))
        );
        let payload = payload_without_signature(&record);
        let (signature, signer) = crate::crypto::domain_separated_sign(&key, DOMAIN, &payload);
        assert_eq!(signer, did);
        assert_eq!(parsed["signature"], signature);
        let verified = verify_module_record(&record, &module, &listed(&left, &right), &[&did])
            .expect("signed record verifies");
        assert_eq!(verified.name, "demo");
        assert_eq!(verified.creator_did, did);
        assert_eq!(verified.module_sha256, digest(&module));
        assert_eq!(verified.dependencies[0].name, "left");
        assert_eq!(verified.dependencies[0].sha256, digest(&left));
        assert_eq!(verified.dependencies[1].sha256, digest(&right));
    }

    fn accepts_a_module_with_no_dependencies() {
        let (key, did) = creator(7);
        let module = b"";
        let record = sign_module_record(&key, "demo", module, &[]).unwrap();
        let verified = verify_module_record(&record, module, &[], &[&did]).unwrap();
        assert_eq!(verified.module_sha256, digest(module));
        assert!(verified.dependencies.is_empty());
    }

    fn accepts_the_dependency_cap() {
        let (key, did) = creator(7);
        let module = b"m";
        let body = b"d";
        let names: Vec<String> = (0..MAX_DEPENDENCIES)
            .map(|index| format!("d{index}"))
            .collect();
        let dependencies: Vec<ModuleDependency<'_>> = names
            .iter()
            .map(|name| ModuleDependency { name, bytes: body })
            .collect();
        let record = sign_module_record(&key, "demo", module, &dependencies).unwrap();
        verify_module_record(&record, module, &dependencies, &[&did]).unwrap();
    }

    fn refuses_a_changed_module_byte() {
        let (_key, did, record, module, left, right) = sample();
        let mut first = module.clone();
        first[0] ^= 0x01;
        refusal(
            verify_module_record(&record, &first, &listed(&left, &right), &[&did]),
            "module hash mismatch",
        );
        let mut middle = module;
        let index = middle.len() / 2;
        middle[index] ^= 0x01;
        refusal(
            verify_module_record(&record, &middle, &listed(&left, &right), &[&did]),
            "module hash mismatch",
        );
    }

    fn refuses_changed_dependency_lists() {
        let (_key, did, record, module, left, right) = sample();
        let trust = [did.as_str()];
        let extra = b"extra";
        let added = [
            ModuleDependency {
                name: "left",
                bytes: left.as_slice(),
            },
            ModuleDependency {
                name: "right",
                bytes: right.as_slice(),
            },
            ModuleDependency {
                name: "extra",
                bytes: extra,
            },
        ];
        refusal(
            verify_module_record(&record, &module, &added, &trust),
            "dependency list mismatch",
        );
        let removed = [ModuleDependency {
            name: "left",
            bytes: left.as_slice(),
        }];
        refusal(
            verify_module_record(&record, &module, &removed, &trust),
            "dependency list mismatch",
        );
        let reordered = [
            ModuleDependency {
                name: "right",
                bytes: right.as_slice(),
            },
            ModuleDependency {
                name: "left",
                bytes: left.as_slice(),
            },
        ];
        refusal(
            verify_module_record(&record, &module, &reordered, &trust),
            "dependency list mismatch",
        );
        let mut altered = left.clone();
        altered[0] ^= 0x01;
        let altered_list = [
            ModuleDependency {
                name: "left",
                bytes: altered.as_slice(),
            },
            ModuleDependency {
                name: "right",
                bytes: right.as_slice(),
            },
        ];
        refusal(
            verify_module_record(&record, &module, &altered_list, &trust),
            "dependency list mismatch",
        );
        let renamed = [
            ModuleDependency {
                name: "left2",
                bytes: left.as_slice(),
            },
            ModuleDependency {
                name: "right",
                bytes: right.as_slice(),
            },
        ];
        refusal(
            verify_module_record(&record, &module, &renamed, &trust),
            "dependency list mismatch",
        );
        let mut parsed: Value = serde_json::from_slice(&record).unwrap();
        let list = parsed["dependencies"].as_array_mut().unwrap();
        list.swap(0, 1);
        let swapped = serde_json::to_vec(&parsed).unwrap();
        refusal(
            verify_module_record(&swapped, &module, &reordered, &trust),
            "bad signature",
        );
    }

    fn refuses_tampered_metadata_and_digest() {
        let (_key, did, record, module, left, right) = sample();
        let trust = [did.as_str()];
        let deps = listed(&left, &right);
        refusal(
            verify_module_record(&rewrite(&record, "name", "demo2"), &module, &deps, &trust),
            "bad signature",
        );
        let hash = parsed_string(&record, "module_sha256");
        let mut flipped = hash.into_bytes();
        flipped[0] = if flipped[0] == b'a' { b'b' } else { b'a' };
        let flipped = String::from_utf8(flipped).unwrap();
        refusal(
            verify_module_record(
                &rewrite(&record, "module_sha256", &flipped),
                &module,
                &deps,
                &trust,
            ),
            "bad signature",
        );
        let mut parsed: Value = serde_json::from_slice(&record).unwrap();
        let dep_hash = parsed["dependencies"][0]["sha256"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut dep_flipped = dep_hash.into_bytes();
        dep_flipped[1] = if dep_flipped[1] == b'a' { b'c' } else { b'a' };
        parsed["dependencies"][0]["sha256"] =
            Value::String(String::from_utf8(dep_flipped).unwrap());
        refusal(
            verify_module_record(
                &serde_json::to_vec(&parsed).unwrap(),
                &module,
                &deps,
                &trust,
            ),
            "bad signature",
        );
    }

    fn refuses_a_forged_signature_and_wrong_domain() {
        let (key, did, record, module, left, right) = sample();
        let trust = [did.as_str()];
        let deps = listed(&left, &right);
        let signature = parsed_string(&record, "signature");
        let mut raw = hex::decode(&signature).unwrap();
        raw[0] ^= 0x01;
        refusal(
            verify_module_record(
                &rewrite(&record, "signature", &hex::encode(raw)),
                &module,
                &deps,
                &trust,
            ),
            "bad signature",
        );
        let payload = payload_without_signature(&record);
        let (wrong, _) = crate::crypto::domain_separated_sign(&key, "elastos.module.v2", &payload);
        refusal(
            verify_module_record(
                &rewrite(&record, "signature", &wrong),
                &module,
                &deps,
                &trust,
            ),
            "bad signature",
        );
        let (_other, _) = creator(9);
        let (forged, _) = crate::crypto::domain_separated_sign(
            &ed25519_dalek::SigningKey::from_bytes(&[9; 32]),
            DOMAIN,
            &payload,
        );
        refusal(
            verify_module_record(
                &rewrite(&record, "signature", &forged),
                &module,
                &deps,
                &trust,
            ),
            "bad signature",
        );
        let bad_did = did.replacen('M', "L", 1);
        refusal(
            verify_module_record(
                &rewrite(&record, "creator_did", &bad_did),
                &module,
                &deps,
                &trust,
            ),
            "noncanonical creator did",
        );
    }

    fn refuses_untrusted_and_empty_creators() {
        let (_key, did, module_record, module, left, right) = sample();
        let deps = listed(&left, &right);
        let (_other_key, other_did) = creator(9);
        let foreign = sign_module_record(
            &ed25519_dalek::SigningKey::from_bytes(&[9; 32]),
            "demo",
            &module,
            &deps,
        )
        .unwrap();
        refusal(
            verify_module_record(&foreign, &module, &deps, &[&did]),
            "untrusted creator",
        );
        refusal(
            verify_module_record(&module_record, &module, &deps, &[]),
            "empty trusted creator set",
        );
        refusal(
            verify_module_record(&module_record, &module, &deps, &[&did, " "]),
            "blank trusted creator",
        );
        let spaced = format!(" {did}");
        refusal(
            verify_module_record(&module_record, &module, &deps, &[spaced.as_str()]),
            "blank trusted creator",
        );
        refusal(
            verify_module_record(&module_record, &module, &deps, &[""]),
            "blank trusted creator",
        );
        refusal(
            verify_module_record(&module_record, &module, &deps, &[&did, "did:key:not-a-key"]),
            "noncanonical trusted creator",
        );
        refusal(
            verify_module_record(&module_record, &module, &deps, &[other_did.as_str()]),
            "untrusted creator",
        );
    }

    fn refuses_bounds_and_noncanonical_records() {
        let (_key, did, record, module, left, right) = sample();
        let trust = [did.as_str()];
        let deps = listed(&left, &right);
        let oversize = vec![b'{'; MAX_RECORD_BYTES + 1];
        refusal(
            verify_module_record(&oversize, &module, &deps, &trust),
            "oversize record",
        );
        refusal(
            verify_module_record(&many_dependency_record(&did), &module, &deps, &trust),
            "too many dependencies",
        );
        let text = String::from_utf8(record.clone()).unwrap();
        let duplicate = text.replacen("\"name\":", "\"name\":\"left\",\"name\":", 1);
        refusal(
            verify_module_record(duplicate.as_bytes(), &module, &deps, &trust),
            "duplicate key",
        );
        let unknown = text.replacen("{", "{\"extra\":\"x\",", 1);
        refusal(
            verify_module_record(unknown.as_bytes(), &module, &deps, &trust),
            "unknown field",
        );
        let spaced = text.replacen("{", "{ ", 1);
        refusal(
            verify_module_record(spaced.as_bytes(), &module, &deps, &trust),
            "noncanonical json",
        );
        let signature = parsed_string(&record, "signature");
        refusal(
            verify_module_record(
                &rewrite(&record, "signature", &uppercase_one_letter(&signature)),
                &module,
                &deps,
                &trust,
            ),
            "noncanonical hex",
        );
        refusal(
            verify_module_record(
                &rewrite(&record, "schema", "elastos.module.v2"),
                &module,
                &deps,
                &trust,
            ),
            "bad schema",
        );
        refusal(
            verify_module_record(&rewrite(&record, "name", "../x"), &module, &deps, &trust),
            "bad name",
        );
        let mut parsed: Value = serde_json::from_slice(&record).unwrap();
        parsed["dependencies"][1]["name"] = Value::String("left".to_owned());
        refusal(
            verify_module_record(
                &serde_json::to_vec(&parsed).unwrap(),
                &module,
                &deps,
                &trust,
            ),
            "duplicate dependency",
        );
        refusal(
            verify_module_record(b"not-json", &module, &deps, &trust),
            "record refused",
        );
        refusal(
            verify_module_record(
                &nested_object(MAX_JSON_DEPTH as usize + 1),
                &module,
                &deps,
                &trust,
            ),
            "record too deep",
        );
    }

    fn signer_refuses_bad_inputs() {
        let (key, _) = creator(7);
        let module = b"m";
        let err = sign_module_record(&key, "", module, &[]).unwrap_err();
        assert_eq!(err.to_string(), "bad name");
        let err = sign_module_record(
            &key,
            "demo",
            module,
            &[
                ModuleDependency {
                    name: "left",
                    bytes: b"a",
                },
                ModuleDependency {
                    name: "left",
                    bytes: b"b",
                },
            ],
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "duplicate dependency");
        let names: Vec<String> = (0..=MAX_DEPENDENCIES)
            .map(|index| format!("n{index}"))
            .collect();
        let dependencies: Vec<ModuleDependency<'_>> = names
            .iter()
            .map(|name| ModuleDependency { name, bytes: b"d" })
            .collect();
        let err = sign_module_record(&key, "demo", module, &dependencies).unwrap_err();
        assert_eq!(err.to_string(), "too many dependencies");
    }

    fn parsed_string(record: &[u8], field: &str) -> String {
        let parsed: Value = serde_json::from_slice(record).unwrap();
        parsed[field].as_str().unwrap().to_owned()
    }

    fn many_dependency_record(did: &str) -> Vec<u8> {
        let hash = hex::encode(digest(b"dep-body"));
        let dependencies: Vec<Value> = (0..=MAX_DEPENDENCIES)
            .map(|index| {
                serde_json::json!({
                    "name": format!("d{index}"),
                    "sha256": hash,
                })
            })
            .collect();
        let body = serde_json::json!({
            "creator_did": did,
            "dependencies": dependencies,
            "module_sha256": hex::encode(digest(b"module")),
            "name": "demo",
            "schema": SCHEMA,
            "signature": "ab".repeat(64),
        });
        serde_json::to_vec(&body).unwrap()
    }

    fn nested_object(depth: usize) -> Vec<u8> {
        let mut text = String::new();
        for _ in 0..depth {
            text.push_str("{\"a\":");
        }
        text.push('1');
        for _ in 0..depth {
            text.push('}');
        }
        text.into_bytes()
    }
}
