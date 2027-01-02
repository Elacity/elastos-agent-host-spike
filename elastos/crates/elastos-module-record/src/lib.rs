//! Signed `elastos.module.v1` record.
//!
//! The record hashes the module bytes with its one `elastos.module.v1` custom
//! section removed; [`split_module_record`] removes it for signer and loader.
//! This crate does not sign. `elastos-componentize` signs with
//! [`domain_separated_digest`] over the canonical payload.
//! Verification is Ed25519 `verify_strict`. Dependency order is the signer's order.

#![no_std]

extern crate alloc;

use alloc::collections::{btree_map::Entry, BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use curve25519_dalek::edwards::CompressedEdwardsY;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Schema string and the WASM custom section name.
pub const SCHEMA: &str = "elastos.module.v1";
/// Domain separator for [`domain_separated_digest`].
pub const DOMAIN: &str = "elastos.module.v1";
/// Largest accepted record, checked before any JSON parse.
pub const MAX_RECORD_BYTES: usize = 8 * 1024;
/// Most dependencies a record may pin.
pub const MAX_DEPENDENCIES: usize = 32;
/// Largest dependency a Runtime loads. Builders refuse a larger one.
pub const MAX_DEPENDENCY_BYTES: usize = 2 * 1024 * 1024;
/// Most dependency bytes one module may bring, summed.
pub const MAX_DEPENDENCIES_BYTES: usize = 8 * 1024 * 1024;
const MAX_NAME_LEN: usize = 128;
const MAX_JSON_DEPTH: u32 = 8;
const DID_KEY_PREFIX: &str = "did:key:z";
const DID_KEY_ED25519_PREFIX: &str = "did:key:z6Mk";
const DID_KEY_ED25519_LEN: usize = 56;
const MULTICODEC_ED25519_PUB: [u8; 2] = [0xed, 0x01];
const BASE58_ALPHABET: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

/// One dependency the signer pins and the verifier re-hashes.
#[derive(Debug, Clone, Copy)]
pub struct ModuleDependency<'a> {
    pub name: &'a str,
    pub bytes: &'a [u8],
}

/// A dependency named in the record, with its pinned digest as lowercase hex.
#[derive(Debug, Clone, Copy)]
pub struct DependencyPin<'a> {
    pub name: &'a str,
    pub sha256: &'a str,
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
    NotWasm,
    MissingRecordSection,
    DuplicateRecordSection,
    OtherName,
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
            Self::NotWasm => "module is not wasm",
            Self::MissingRecordSection => "missing module record section",
            Self::DuplicateRecordSection => "duplicate elastos.module.v1 custom section",
            Self::OtherName => "module signed under another name",
        }
    }
}

impl core::fmt::Display for ModuleRecordError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.text())
    }
}

impl core::error::Error for ModuleRecordError {}

#[derive(Serialize)]
struct DependencyBody<'a> {
    name: &'a str,
    sha256: &'a str,
}

#[derive(Serialize)]
struct PayloadBody<'a> {
    creator_did: &'a str,
    dependencies: &'a [DependencyBody<'a>],
    module_sha256: &'a str,
    name: &'a str,
    schema: &'a str,
}

#[derive(Serialize)]
struct RecordBody<'a> {
    creator_did: &'a str,
    dependencies: &'a [DependencyBody<'a>],
    module_sha256: &'a str,
    name: &'a str,
    schema: &'a str,
    signature: &'a str,
}

struct OwnedDependency {
    name: String,
    sha256: String,
}

struct OwnedRecord {
    schema: String,
    name: String,
    creator_did: String,
    module_sha256: String,
    dependencies: Vec<OwnedDependency>,
    signature: String,
}

struct HashedDependency<'a> {
    name: &'a str,
    sha256: String,
}

/// SHA-256 of `bytes`.
pub fn content_sha256(bytes: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(bytes);
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    out
}

/// Lowercase hex. The record stores every digest and the signature this way.
pub fn encode_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// SHA-256 of `domain`, one zero byte, and `payload`.
pub fn domain_separated_digest(domain: &str, payload: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(domain.as_bytes());
    hasher.update([0]);
    hasher.update(payload);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    out
}

/// Encode one canonical Ed25519 verifying key as `did:key:z6Mk...`.
pub fn encode_ed25519_did_key(key_bytes: &[u8; 32]) -> Result<String, ModuleRecordError> {
    validating_key(*key_bytes)?;
    let mut payload = [0u8; 34];
    payload[..2].copy_from_slice(&MULTICODEC_ED25519_PUB);
    payload[2..].copy_from_slice(key_bytes);
    Ok(format!("did:key:z{}", encode_base58(&payload)))
}

/// Decode the one canonical Ed25519 `did:key` representation.
pub fn decode_canonical_ed25519_did_key(did: &str) -> Result<VerifyingKey, ModuleRecordError> {
    if did.len() != DID_KEY_ED25519_LEN || !did.starts_with(DID_KEY_ED25519_PREFIX) {
        return Err(ModuleRecordError::NoncanonicalDid);
    }
    let multibase = did
        .strip_prefix(DID_KEY_PREFIX)
        .ok_or(ModuleRecordError::NoncanonicalDid)?;
    let decoded = decode_base58(multibase).ok_or(ModuleRecordError::NoncanonicalDid)?;
    if decoded[..2] != MULTICODEC_ED25519_PUB {
        return Err(ModuleRecordError::NoncanonicalDid);
    }
    let mut key_bytes = [0u8; 32];
    key_bytes.copy_from_slice(&decoded[2..]);
    let key = validating_key(key_bytes)?;
    if encode_ed25519_did_key(key.as_bytes())? != did {
        return Err(ModuleRecordError::NoncanonicalDid);
    }
    Ok(key)
}

/// Canonical payload bytes for an already-hashed module and dependency list.
pub fn canonical_payload_bytes(
    name: &str,
    creator_did: &str,
    module_sha256: &str,
    dependencies: &[DependencyPin<'_>],
) -> Result<Vec<u8>, ModuleRecordError> {
    validate_fields(name, creator_did, module_sha256, dependencies, None)?;
    serialize_payload(name, creator_did, module_sha256, dependencies)
}

/// Canonical record bytes, including `signature_hex`.
pub fn canonical_record_bytes(
    name: &str,
    creator_did: &str,
    module_sha256: &str,
    dependencies: &[DependencyPin<'_>],
    signature_hex: &str,
) -> Result<Vec<u8>, ModuleRecordError> {
    validate_fields(
        name,
        creator_did,
        module_sha256,
        dependencies,
        Some(signature_hex),
    )?;
    let bytes = serialize_record(
        name,
        creator_did,
        module_sha256,
        dependencies,
        signature_hex,
    )?;
    if bytes.len() > MAX_RECORD_BYTES {
        return Err(ModuleRecordError::OversizeRecord);
    }
    Ok(bytes)
}

/// Canonical payload for `module_bytes` and dependency bytes, in the order given.
pub fn canonical_payload_for_module(
    name: &str,
    creator_did: &str,
    module_bytes: &[u8],
    dependencies: &[ModuleDependency<'_>],
) -> Result<Vec<u8>, ModuleRecordError> {
    let module_sha256 = encode_lower_hex(&content_sha256(module_bytes));
    let hashed = prepare_dependencies(dependencies)?;
    let pins = pin_refs(&hashed);
    canonical_payload_bytes(name, creator_did, &module_sha256, &pins)
}

/// Canonical record for `module_bytes`, with `signature` already produced.
pub fn canonical_record_for_module(
    name: &str,
    creator_did: &str,
    module_bytes: &[u8],
    dependencies: &[ModuleDependency<'_>],
    signature: &[u8; 64],
) -> Result<Vec<u8>, ModuleRecordError> {
    let module_sha256 = encode_lower_hex(&content_sha256(module_bytes));
    let hashed = prepare_dependencies(dependencies)?;
    let pins = pin_refs(&hashed);
    let signature_hex = encode_lower_hex(signature);
    canonical_record_bytes(name, creator_did, &module_sha256, &pins, &signature_hex)
}

/// Verify `record` against the module bytes, the dependency list, and the
/// trusted creator DIDs. An empty or blank trust set refuses every record.
pub fn verify_module_record(
    record: &[u8],
    module_bytes: &[u8],
    dependencies: &[ModuleDependency<'_>],
    trusted_creator_dids: &[&str],
) -> Result<VerifiedModuleRecord, ModuleRecordError> {
    let authenticated = authenticate_record(record, module_bytes, trusted_creator_dids)?;
    if !same_dependencies(&authenticated.dependencies, dependencies) {
        return Err(ModuleRecordError::DependencyListMismatch);
    }
    Ok(authenticated)
}

fn authenticate_record(
    record: &[u8],
    module_bytes: &[u8],
    trusted_creator_dids: &[&str],
) -> Result<VerifiedModuleRecord, ModuleRecordError> {
    screen_trust(trusted_creator_dids)?;
    if record.len() > MAX_RECORD_BYTES {
        return Err(ModuleRecordError::OversizeRecord);
    }
    scan_json(record)?;
    let value: Value =
        serde_json::from_slice(record).map_err(|_| ModuleRecordError::RecordRefused)?;
    dependency_count(&value)?;
    let raw = parse_record(&value)?;
    let checked = check_shape(&raw)?;
    if !trusted_creator_dids
        .iter()
        .any(|did| *did == raw.creator_did)
    {
        return Err(ModuleRecordError::UntrustedCreator);
    }
    let pins = owned_pins(&raw.dependencies);
    let rebuilt = canonical_record_bytes(
        &raw.name,
        &raw.creator_did,
        &raw.module_sha256,
        &pins,
        &raw.signature,
    )?;
    if rebuilt.as_slice() != record {
        return Err(ModuleRecordError::NoncanonicalJson);
    }
    let payload = canonical_payload_bytes(&raw.name, &raw.creator_did, &raw.module_sha256, &pins)?;
    let digest = domain_separated_digest(DOMAIN, &payload);
    let signature =
        Signature::from_slice(&checked.signature).map_err(|_| ModuleRecordError::BadSignature)?;
    checked
        .creator_key
        .verify_strict(&digest, &signature)
        .map_err(|_| ModuleRecordError::BadSignature)?;
    if checked.module_sha256 != content_sha256(module_bytes) {
        return Err(ModuleRecordError::ModuleHashMismatch);
    }
    Ok(VerifiedModuleRecord {
        name: raw.name,
        creator_did: raw.creator_did,
        module_sha256: checked.module_sha256,
        dependencies: checked.dependencies,
    })
}

/// Split signed WASM into the hashed module (the record section removed) and
/// the record bytes. Exactly one `elastos.module.v1` custom section is allowed.
pub fn split_module_record(wasm: &[u8]) -> Result<(Vec<u8>, &[u8]), ModuleRecordError> {
    let spans = record_spans(wasm)?;
    let (section, data) = match spans.as_slice() {
        [] => return Err(ModuleRecordError::MissingRecordSection),
        [one] => one.clone(),
        _ => return Err(ModuleRecordError::DuplicateRecordSection),
    };
    let mut module = Vec::with_capacity(wasm.len() - section.len());
    module.extend_from_slice(&wasm[..section.start]);
    module.extend_from_slice(&wasm[section.end..]);
    Ok((module, &wasm[data]))
}

/// How many `elastos.module.v1` custom sections `wasm` carries.
pub fn module_record_sections(wasm: &[u8]) -> Result<usize, ModuleRecordError> {
    Ok(record_spans(wasm)?.len())
}

/// Split signed WASM and verify its record: the loader's one call.
pub fn verify_signed_wasm(
    wasm: &[u8],
    dependencies: &[ModuleDependency<'_>],
    trusted_creator_dids: &[&str],
) -> Result<VerifiedModuleRecord, ModuleRecordError> {
    let (module, record) = split_module_record(wasm)?;
    verify_module_record(record, &module, dependencies, trusted_creator_dids)
}

/// Verify the record that a part of an app carries itself: made by a trusted
/// creator, over exactly this part, under the name by which the app uses it.
pub fn verify_signed_part(
    wasm: &[u8],
    name: &str,
    trusted_creator_dids: &[&str],
) -> Result<VerifiedModuleRecord, ModuleRecordError> {
    let part = verify_signed_wasm(wasm, &[], trusted_creator_dids)?;
    if part.name != name {
        return Err(ModuleRecordError::OtherName);
    }
    Ok(part)
}

/// Why the guest refused a package. Root errors carry no record names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModuleLoadError {
    Record(ModuleRecordError),
    MissingDependency(String),
    ExtraDependency(String),
    DuplicateSuppliedDependency(String),
    DependencyHashMismatch(String),
}

impl core::fmt::Display for ModuleLoadError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Record(error) => error.fmt(formatter),
            Self::MissingDependency(name) => write!(formatter, "missing dependency: {name}"),
            Self::ExtraDependency(name) => write!(formatter, "extra dependency: {name}"),
            Self::DuplicateSuppliedDependency(name) => {
                write!(formatter, "duplicate supplied dependency: {name}")
            }
            Self::DependencyHashMismatch(name) => {
                write!(formatter, "dependency hash mismatch: {name}")
            }
        }
    }
}

impl core::error::Error for ModuleLoadError {}

/// Authenticate the signed root with caller trust, then resolve its complete
/// dependency set by name. The guest gets the exact owned buffers it checked.
/// A refusal returns no buffers. The caller supplies trust outside the package.
pub fn load_signed_wasm_dependencies(
    wasm: &[u8],
    supplied: Vec<(String, Vec<u8>)>,
    trusted_creator_dids: &[&str],
) -> Result<BTreeMap<String, Vec<u8>>, ModuleLoadError> {
    let (module, record) = split_module_record(wasm).map_err(ModuleLoadError::Record)?;
    let authenticated = authenticate_record(record, &module, trusted_creator_dids)
        .map_err(ModuleLoadError::Record)?;

    let mut verified = BTreeMap::new();
    for (name, bytes) in supplied {
        check_dependency_name(&name).map_err(ModuleLoadError::Record)?;
        let Some(pin) = authenticated
            .dependencies
            .iter()
            .find(|pin| pin.name == name)
        else {
            return Err(ModuleLoadError::ExtraDependency(name));
        };
        let Entry::Vacant(entry) = verified.entry(name) else {
            return Err(ModuleLoadError::DuplicateSuppliedDependency(
                pin.name.clone(),
            ));
        };
        if content_sha256(&bytes) != pin.sha256 {
            return Err(ModuleLoadError::DependencyHashMismatch(pin.name.clone()));
        }
        entry.insert(bytes);
    }
    for pin in authenticated.dependencies {
        if !verified.contains_key(&pin.name) {
            return Err(ModuleLoadError::MissingDependency(pin.name));
        }
    }
    Ok(verified)
}

type Span = core::ops::Range<usize>;

/// `(section, record data)` for each `elastos.module.v1` custom section.
fn record_spans(wasm: &[u8]) -> Result<Vec<(Span, Span)>, ModuleRecordError> {
    if wasm.len() < 8 || &wasm[..4] != b"\0asm" {
        return Err(ModuleRecordError::NotWasm);
    }
    let mut spans = Vec::new();
    let mut index = 8usize;
    while index < wasm.len() {
        let (end, record) = next_section(wasm, index)?;
        if let Some(data) = record {
            spans.push((index..end, data));
        }
        index = end;
    }
    Ok(spans)
}

/// One section at `index`: its end, and the record data range when it is ours.
fn next_section(wasm: &[u8], index: usize) -> Result<(usize, Option<Span>), ModuleRecordError> {
    let id = wasm[index];
    let (size, size_len) = read_uleb(wasm, index + 1)?;
    let body = index + 1 + size_len;
    let end = body.checked_add(size).ok_or(ModuleRecordError::NotWasm)?;
    if end > wasm.len() {
        return Err(ModuleRecordError::NotWasm);
    }
    if id != 0 {
        return Ok((end, None));
    }
    let (name_len, name_len_len) = read_uleb(&wasm[..end], body)?;
    let name_start = body + name_len_len;
    let name_end = name_start
        .checked_add(name_len)
        .ok_or(ModuleRecordError::NotWasm)?;
    if name_end > end {
        return Err(ModuleRecordError::NotWasm);
    }
    let ours = &wasm[name_start..name_end] == SCHEMA.as_bytes();
    Ok((end, ours.then_some(name_end..end)))
}

/// An unsigned LEB128 `u32` at `at`: the value and its byte length.
fn read_uleb(bytes: &[u8], at: usize) -> Result<(usize, usize), ModuleRecordError> {
    let mut value = 0u32;
    for count in 0..5 {
        let byte = *bytes.get(at + count).ok_or(ModuleRecordError::NotWasm)?;
        value |= u32::from(byte & 0x7f) << (7 * count);
        if byte & 0x80 == 0 {
            if count == 4 && byte > 0x0f {
                return Err(ModuleRecordError::NotWasm);
            }
            return Ok((value as usize, count + 1));
        }
    }
    Err(ModuleRecordError::NotWasm)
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

fn canonical_verifying_key(
    did: &str,
    error: ModuleRecordError,
) -> Result<VerifyingKey, ModuleRecordError> {
    decode_canonical_ed25519_did_key(did).map_err(|_| error)
}

fn validating_key(bytes: [u8; 32]) -> Result<VerifyingKey, ModuleRecordError> {
    let compressed = CompressedEdwardsY(bytes);
    let Some(point) = compressed.decompress() else {
        return Err(ModuleRecordError::NoncanonicalDid);
    };
    if point.compress().to_bytes() != bytes {
        return Err(ModuleRecordError::NoncanonicalDid);
    }
    if point.is_small_order() {
        return Err(ModuleRecordError::NoncanonicalDid);
    }
    if !point.is_torsion_free() {
        return Err(ModuleRecordError::NoncanonicalDid);
    }
    VerifyingKey::from_bytes(&bytes).map_err(|_| ModuleRecordError::NoncanonicalDid)
}

fn prepare_dependencies<'a>(
    dependencies: &'a [ModuleDependency<'a>],
) -> Result<Vec<HashedDependency<'a>>, ModuleRecordError> {
    if dependencies.len() > MAX_DEPENDENCIES {
        return Err(ModuleRecordError::TooManyDependencies);
    }
    let mut seen = BTreeSet::new();
    let mut hashed = Vec::with_capacity(dependencies.len());
    for dependency in dependencies {
        check_dependency_name(dependency.name)?;
        if !seen.insert(dependency.name) {
            return Err(ModuleRecordError::DuplicateDependency);
        }
        hashed.push(HashedDependency {
            name: dependency.name,
            sha256: encode_lower_hex(&content_sha256(dependency.bytes)),
        });
    }
    Ok(hashed)
}

fn pin_refs<'a>(hashed: &'a [HashedDependency<'a>]) -> Vec<DependencyPin<'a>> {
    hashed
        .iter()
        .map(|dependency| DependencyPin {
            name: dependency.name,
            sha256: dependency.sha256.as_str(),
        })
        .collect()
}

fn owned_pins(dependencies: &[OwnedDependency]) -> Vec<DependencyPin<'_>> {
    dependencies
        .iter()
        .map(|dependency| DependencyPin {
            name: dependency.name.as_str(),
            sha256: dependency.sha256.as_str(),
        })
        .collect()
}

fn validate_fields(
    name: &str,
    creator_did: &str,
    module_sha256: &str,
    dependencies: &[DependencyPin<'_>],
    signature: Option<&str>,
) -> Result<(), ModuleRecordError> {
    check_dependency_name(name)?;
    canonical_verifying_key(creator_did, ModuleRecordError::NoncanonicalDid)?;
    decode_lower_hex::<32>(module_sha256)?;
    if dependencies.len() > MAX_DEPENDENCIES {
        return Err(ModuleRecordError::TooManyDependencies);
    }
    let mut seen = BTreeSet::new();
    for dependency in dependencies {
        check_dependency_name(dependency.name)?;
        if !seen.insert(dependency.name) {
            return Err(ModuleRecordError::DuplicateDependency);
        }
        decode_lower_hex::<32>(dependency.sha256)?;
    }
    if let Some(signature) = signature {
        decode_lower_hex::<64>(signature)?;
    }
    Ok(())
}

fn dependency_bodies<'a>(dependencies: &'a [DependencyPin<'a>]) -> Vec<DependencyBody<'a>> {
    dependencies
        .iter()
        .map(|dependency| DependencyBody {
            name: dependency.name,
            sha256: dependency.sha256,
        })
        .collect()
}

fn serialize_payload(
    name: &str,
    creator_did: &str,
    module_sha256: &str,
    dependencies: &[DependencyPin<'_>],
) -> Result<Vec<u8>, ModuleRecordError> {
    let bodies = dependency_bodies(dependencies);
    let payload = PayloadBody {
        creator_did,
        dependencies: &bodies,
        module_sha256,
        name,
        schema: SCHEMA,
    };
    serde_json::to_vec(&payload).map_err(|_| ModuleRecordError::RecordRefused)
}

fn serialize_record(
    name: &str,
    creator_did: &str,
    module_sha256: &str,
    dependencies: &[DependencyPin<'_>],
    signature: &str,
) -> Result<Vec<u8>, ModuleRecordError> {
    let bodies = dependency_bodies(dependencies);
    let record = RecordBody {
        creator_did,
        dependencies: &bodies,
        module_sha256,
        name,
        schema: SCHEMA,
        signature,
    };
    serde_json::to_vec(&record).map_err(|_| ModuleRecordError::RecordRefused)
}

fn dependency_count(value: &Value) -> Result<(), ModuleRecordError> {
    let Some(object) = value.as_object() else {
        return Ok(());
    };
    let Some(dependencies) = object.get("dependencies") else {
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

fn parse_record(value: &Value) -> Result<OwnedRecord, ModuleRecordError> {
    let Some(object) = value.as_object() else {
        return Err(ModuleRecordError::RecordRefused);
    };
    for key in object.keys() {
        if !is_record_key(key) {
            return Err(ModuleRecordError::UnknownField);
        }
    }
    let Some(dependencies) = object.get("dependencies") else {
        return Err(ModuleRecordError::RecordRefused);
    };
    Ok(OwnedRecord {
        schema: require_string(object, "schema")?,
        name: require_string(object, "name")?,
        creator_did: require_string(object, "creator_did")?,
        module_sha256: require_string(object, "module_sha256")?,
        dependencies: parse_dependencies(dependencies)?,
        signature: require_string(object, "signature")?,
    })
}

fn parse_dependencies(value: &Value) -> Result<Vec<OwnedDependency>, ModuleRecordError> {
    let Some(list) = value.as_array() else {
        return Err(ModuleRecordError::RecordRefused);
    };
    let mut dependencies = Vec::with_capacity(list.len());
    for item in list {
        let Some(object) = item.as_object() else {
            return Err(ModuleRecordError::RecordRefused);
        };
        for key in object.keys() {
            if key != "name" && key != "sha256" {
                return Err(ModuleRecordError::UnknownField);
            }
        }
        dependencies.push(OwnedDependency {
            name: require_string(object, "name")?,
            sha256: require_string(object, "sha256")?,
        });
    }
    Ok(dependencies)
}

fn require_string(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<String, ModuleRecordError> {
    match object.get(key) {
        Some(Value::String(text)) => Ok(text.clone()),
        _ => Err(ModuleRecordError::RecordRefused),
    }
}

fn is_record_key(key: &str) -> bool {
    matches!(
        key,
        "creator_did" | "dependencies" | "module_sha256" | "name" | "schema" | "signature"
    )
}

struct CheckedRecord {
    creator_key: VerifyingKey,
    module_sha256: [u8; 32],
    dependencies: Vec<VerifiedDependency>,
    signature: [u8; 64],
}

fn check_shape(raw: &OwnedRecord) -> Result<CheckedRecord, ModuleRecordError> {
    if raw.schema != SCHEMA {
        return Err(ModuleRecordError::BadSchema);
    }
    let pins = owned_pins(&raw.dependencies);
    validate_fields(
        &raw.name,
        &raw.creator_did,
        &raw.module_sha256,
        &pins,
        Some(&raw.signature),
    )?;
    let mut dependencies = Vec::with_capacity(raw.dependencies.len());
    for dependency in &raw.dependencies {
        dependencies.push(VerifiedDependency {
            name: dependency.name.clone(),
            sha256: decode_lower_hex(&dependency.sha256)?,
        });
    }
    Ok(CheckedRecord {
        creator_key: decode_canonical_ed25519_did_key(&raw.creator_did)?,
        module_sha256: decode_lower_hex(&raw.module_sha256)?,
        dependencies,
        signature: decode_lower_hex(&raw.signature)?,
    })
}

/// Whether a record can hold this name for a module or one of its parts.
pub fn check_dependency_name(name: &str) -> Result<(), ModuleRecordError> {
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

fn decode_lower_hex<const N: usize>(text: &str) -> Result<[u8; N], ModuleRecordError> {
    if text.len() != N * 2 {
        return Err(ModuleRecordError::NoncanonicalHex);
    }
    let bytes = text.as_bytes();
    let mut out = [0u8; N];
    for (index, slot) in out.iter_mut().enumerate() {
        let high = hex_value(bytes[index * 2])?;
        let low = hex_value(bytes[index * 2 + 1])?;
        *slot = (high << 4) | low;
    }
    Ok(out)
}

fn hex_value(byte: u8) -> Result<u8, ModuleRecordError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        _ => Err(ModuleRecordError::NoncanonicalHex),
    }
}

fn same_dependencies(pinned: &[VerifiedDependency], got: &[ModuleDependency<'_>]) -> bool {
    pinned.len() == got.len()
        && pinned.iter().zip(got.iter()).all(|(pinned, got)| {
            pinned.name == got.name && pinned.sha256 == content_sha256(got.bytes)
        })
}

fn encode_base58(input: &[u8; 34]) -> String {
    let leading_zeros = input.iter().take_while(|byte| **byte == 0).count();
    let mut value = *input;
    let mut reversed = Vec::new();
    while value.iter().any(|byte| *byte != 0) {
        let mut remainder = 0u32;
        for byte in &mut value {
            let acc = (remainder << 8) | u32::from(*byte);
            *byte = (acc / 58) as u8;
            remainder = acc % 58;
        }
        reversed.push(BASE58_ALPHABET[remainder as usize] as char);
    }
    let mut out = String::with_capacity(leading_zeros + reversed.len());
    for _ in 0..leading_zeros {
        out.push('1');
    }
    for ch in reversed.iter().rev() {
        out.push(*ch);
    }
    out
}

fn decode_base58(text: &str) -> Option<[u8; 34]> {
    if text.is_empty() {
        return None;
    }
    let mut out = [0u8; 34];
    for byte in text.bytes() {
        let digit = BASE58_ALPHABET.iter().position(|ch| *ch == byte)? as u32;
        let mut carry = digit;
        for slot in out.iter_mut().rev() {
            let acc = u32::from(*slot) * 58 + carry;
            *slot = (acc & 0xff) as u8;
            carry = acc >> 8;
        }
        if carry != 0 {
            return None;
        }
    }
    let leading_ones = text.bytes().take_while(|byte| *byte == b'1').count();
    let leading_zeros = out.iter().take_while(|byte| **byte == 0).count();
    if leading_ones != leading_zeros {
        return None;
    }
    if encode_base58(&out) != text {
        return None;
    }
    Some(out)
}

struct JsonCursor<'a> {
    bytes: &'a [u8],
    index: usize,
    depth: u32,
}

fn scan_json(bytes: &[u8]) -> Result<(), ModuleRecordError> {
    let mut cursor = JsonCursor {
        bytes,
        index: 0,
        depth: 0,
    };
    cursor.skip_ws();
    cursor.parse_value()?;
    cursor.skip_ws();
    if cursor.index != bytes.len() {
        return Err(ModuleRecordError::RecordRefused);
    }
    Ok(())
}

impl JsonCursor<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.index).copied()
    }

    fn bump(&mut self) -> Result<u8, ModuleRecordError> {
        let byte = self.peek().ok_or(ModuleRecordError::RecordRefused)?;
        self.index += 1;
        Ok(byte)
    }

    fn expect(&mut self, expected: u8) -> Result<(), ModuleRecordError> {
        if self.bump()? == expected {
            Ok(())
        } else {
            Err(ModuleRecordError::RecordRefused)
        }
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.index += 1;
        }
    }

    fn enter(&mut self) -> Result<(), ModuleRecordError> {
        self.depth += 1;
        if self.depth > MAX_JSON_DEPTH {
            Err(ModuleRecordError::RecordTooDeep)
        } else {
            Ok(())
        }
    }

    fn parse_value(&mut self) -> Result<(), ModuleRecordError> {
        match self.peek() {
            Some(b'n') => self.parse_literal(b"null"),
            Some(b't') => self.parse_literal(b"true"),
            Some(b'f') => self.parse_literal(b"false"),
            Some(b'"') => {
                self.parse_string()?;
                Ok(())
            }
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            _ => Err(ModuleRecordError::RecordRefused),
        }
    }

    fn parse_literal(&mut self, text: &[u8]) -> Result<(), ModuleRecordError> {
        for expected in text {
            if self.bump()? != *expected {
                return Err(ModuleRecordError::RecordRefused);
            }
        }
        Ok(())
    }

    fn parse_object(&mut self) -> Result<(), ModuleRecordError> {
        self.enter()?;
        self.expect(b'{')?;
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.index += 1;
            self.depth -= 1;
            return Ok(());
        }
        let mut seen = BTreeSet::new();
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            if !seen.insert(key) {
                return Err(ModuleRecordError::DuplicateKey);
            }
            self.skip_ws();
            self.expect(b':')?;
            self.skip_ws();
            self.parse_value()?;
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.index += 1,
                Some(b'}') => {
                    self.index += 1;
                    self.depth -= 1;
                    return Ok(());
                }
                _ => return Err(ModuleRecordError::RecordRefused),
            }
        }
    }

    fn parse_array(&mut self) -> Result<(), ModuleRecordError> {
        self.enter()?;
        self.expect(b'[')?;
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.index += 1;
            self.depth -= 1;
            return Ok(());
        }
        loop {
            self.skip_ws();
            self.parse_value()?;
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.index += 1,
                Some(b']') => {
                    self.index += 1;
                    self.depth -= 1;
                    return Ok(());
                }
                _ => return Err(ModuleRecordError::RecordRefused),
            }
        }
    }

    fn parse_number(&mut self) -> Result<(), ModuleRecordError> {
        if self.peek() == Some(b'-') {
            self.index += 1;
        }
        match self.peek() {
            Some(b'0') => self.index += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.index += 1;
                }
            }
            _ => return Err(ModuleRecordError::RecordRefused),
        }
        if self.peek() == Some(b'.') {
            self.index += 1;
            let start = self.index;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.index += 1;
            }
            if self.index == start {
                return Err(ModuleRecordError::RecordRefused);
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.index += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.index += 1;
            }
            let start = self.index;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.index += 1;
            }
            if self.index == start {
                return Err(ModuleRecordError::RecordRefused);
            }
        }
        Ok(())
    }

    fn parse_string(&mut self) -> Result<String, ModuleRecordError> {
        self.expect(b'"')?;
        let mut out = Vec::new();
        loop {
            match self.bump()? {
                b'"' => {
                    return String::from_utf8(out).map_err(|_| ModuleRecordError::RecordRefused);
                }
                b'\\' => self.push_escape(&mut out)?,
                byte if byte < 0x20 => return Err(ModuleRecordError::RecordRefused),
                byte => out.push(byte),
            }
        }
    }

    fn push_escape(&mut self, out: &mut Vec<u8>) -> Result<(), ModuleRecordError> {
        match self.bump()? {
            b'"' => out.push(b'"'),
            b'\\' => out.push(b'\\'),
            b'/' => out.push(b'/'),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'u' => {
                let ch = self.decode_unicode()?;
                let mut buf = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
            _ => return Err(ModuleRecordError::RecordRefused),
        }
        Ok(())
    }

    fn decode_unicode(&mut self) -> Result<char, ModuleRecordError> {
        let unit = self.hex4()?;
        if (0xD800..=0xDBFF).contains(&unit) {
            if self.bump()? != b'\\' || self.bump()? != b'u' {
                return Err(ModuleRecordError::RecordRefused);
            }
            let low = self.hex4()?;
            if !(0xDC00..=0xDFFF).contains(&low) {
                return Err(ModuleRecordError::RecordRefused);
            }
            let scalar = 0x10000 + (((unit - 0xD800) << 10) | (low - 0xDC00));
            return char::from_u32(scalar).ok_or(ModuleRecordError::RecordRefused);
        }
        if (0xDC00..=0xDFFF).contains(&unit) {
            return Err(ModuleRecordError::RecordRefused);
        }
        char::from_u32(unit).ok_or(ModuleRecordError::RecordRefused)
    }

    fn hex4(&mut self) -> Result<u32, ModuleRecordError> {
        let mut value = 0u32;
        for _ in 0..4 {
            let digit = match self.bump()? {
                byte @ b'0'..=b'9' => byte - b'0',
                byte @ b'a'..=b'f' => byte - b'a' + 10,
                byte @ b'A'..=b'F' => byte - b'A' + 10,
                _ => return Err(ModuleRecordError::RecordRefused),
            };
            value = (value << 4) | u32::from(digit);
        }
        Ok(value)
    }
}

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    const RFC_KEY: [u8; 32] = [
        0xd7, 0x5a, 0x98, 0x01, 0x82, 0xb1, 0x0a, 0xb7, 0xd5, 0x4b, 0xfe, 0xd3, 0xc9, 0x64, 0x07,
        0x3a, 0x0e, 0xe1, 0x72, 0xf3, 0xda, 0xa6, 0x23, 0x25, 0xaf, 0x02, 0x1a, 0x68, 0xf7, 0x07,
        0x51, 0x1a,
    ];
    const RFC_DID: &str = "did:key:z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw";

    fn refusal(result: Result<VerifiedModuleRecord, ModuleRecordError>, words: &str) {
        match result {
            Ok(_) => panic!("expected {words}"),
            Err(error) => assert_eq!(error.to_string(), words, "expected {words}"),
        }
    }

    fn sample_record(did: &str) -> Vec<u8> {
        let hash = "ab".repeat(32);
        let signature = "cd".repeat(64);
        canonical_record_bytes("demo", did, &hash, &[], &signature).unwrap()
    }

    fn did_for_raw_key(bytes: [u8; 32]) -> String {
        let mut payload = [0u8; 34];
        payload[..2].copy_from_slice(&MULTICODEC_ED25519_PUB);
        payload[2..].copy_from_slice(&bytes);
        format!("did:key:z{}", encode_base58(&payload))
    }

    #[test]
    fn canonical_payload_bytes_are_sorted_and_compact() {
        let hash = "ab".repeat(32);
        let dep_hash = "cd".repeat(32);
        let pins = [DependencyPin {
            name: "left",
            sha256: &dep_hash,
        }];
        let payload = canonical_payload_bytes(RFC_DID, RFC_DID, &hash, &pins).unwrap_err();
        assert_eq!(payload.to_string(), "bad name");
        let payload = canonical_payload_bytes("demo", RFC_DID, &hash, &pins).unwrap();
        let expected = format!(
            "{{\"creator_did\":\"{RFC_DID}\",\"dependencies\":[{{\"name\":\"left\",\"sha256\":\"{dep_hash}\"}}],\"module_sha256\":\"{hash}\",\"name\":\"demo\",\"schema\":\"elastos.module.v1\"}}"
        );
        assert_eq!(payload, expected.into_bytes());
    }

    #[test]
    fn domain_separated_digest_covers_domain_zero_and_payload() {
        let mut mixed = Vec::new();
        mixed.extend_from_slice(DOMAIN.as_bytes());
        mixed.push(0);
        mixed.extend_from_slice(b"{}");
        assert_eq!(
            domain_separated_digest(DOMAIN, b"{}"),
            content_sha256(&mixed)
        );
        assert_ne!(
            domain_separated_digest(DOMAIN, b"{}"),
            domain_separated_digest("elastos.module.v2", b"{}")
        );
    }

    #[test]
    fn ed25519_did_round_trip_matches_the_identity_vector() {
        let did = encode_ed25519_did_key(&RFC_KEY).unwrap();
        assert_eq!(did, RFC_DID);
        let key = decode_canonical_ed25519_did_key(&did).unwrap();
        assert_eq!(key.as_bytes(), &RFC_KEY);
        assert!(decode_canonical_ed25519_did_key(&did.to_ascii_uppercase()).is_err());
        assert!(decode_canonical_ed25519_did_key("did:key:not-a-key").is_err());
    }

    #[test]
    fn ed25519_did_rejects_noncanonical_weak_and_torsion_points() {
        let weak = [
            236, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
            255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 127,
        ];
        let noncanonical = [
            0xf0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0x7f,
        ];
        let alias = [
            0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00,
        ];
        let torsion = (curve25519_dalek::constants::ED25519_BASEPOINT_POINT
            + curve25519_dalek::constants::EIGHT_TORSION[1])
            .compress()
            .to_bytes();
        for bytes in [weak, noncanonical, alias, torsion] {
            assert!(encode_ed25519_did_key(&bytes).is_err());
            assert!(decode_canonical_ed25519_did_key(&did_for_raw_key(bytes)).is_err());
        }
    }

    #[test]
    fn record_parser_classifies_refusals_without_error_text() {
        let did = encode_ed25519_did_key(&RFC_KEY).unwrap();
        let trust = [did.as_str()];
        let record = sample_record(&did);
        let text = String::from_utf8(record.clone()).unwrap();
        refusal(
            verify_module_record(b"\"unknown field\"", b"module", &[], &trust),
            "record refused",
        );
        let duplicate = text.replacen("\"name\":", "\"name\":\"left\",\"name\":", 1);
        refusal(
            verify_module_record(duplicate.as_bytes(), b"module", &[], &trust),
            "duplicate key",
        );
        let unknown = text.replacen("{", "{\"extra\":\"x\",", 1);
        refusal(
            verify_module_record(unknown.as_bytes(), b"module", &[], &trust),
            "unknown field",
        );
        let spaced = text.replacen("{", "{ ", 1);
        refusal(
            verify_module_record(spaced.as_bytes(), b"module", &[], &trust),
            "noncanonical json",
        );
        let upper = text.replacen("cd", "Cd", 1);
        refusal(
            verify_module_record(upper.as_bytes(), b"module", &[], &trust),
            "noncanonical hex",
        );
        let bad_schema = text.replacen(SCHEMA, "elastos.module.v2", 1);
        refusal(
            verify_module_record(bad_schema.as_bytes(), b"module", &[], &trust),
            "bad schema",
        );
        let bad_name = text.replacen("\"name\":\"demo\"", "\"name\":\"../x\"", 1);
        refusal(
            verify_module_record(bad_name.as_bytes(), b"module", &[], &trust),
            "bad name",
        );
        refusal(
            verify_module_record(b"not-json", b"module", &[], &trust),
            "record refused",
        );
        refusal(
            verify_module_record(&vec![b'{'; MAX_RECORD_BYTES + 1], b"module", &[], &trust),
            "oversize record",
        );
        refusal(
            verify_module_record(
                &nested_object(MAX_JSON_DEPTH as usize + 1),
                b"m",
                &[],
                &trust,
            ),
            "record too deep",
        );
        refusal(
            verify_module_record(&many_dependency_record(), b"m", &[], &trust),
            "too many dependencies",
        );
        refusal(
            verify_module_record(&record, b"module", &[], &[]),
            "empty trusted creator set",
        );
        refusal(
            verify_module_record(&record, b"module", &[], &[" "]),
            "blank trusted creator",
        );
        refusal(
            verify_module_record(&record, b"module", &[], &["did:key:not-a-key"]),
            "noncanonical trusted creator",
        );
    }

    fn custom_section(name: &[u8], data: &[u8]) -> Vec<u8> {
        let mut payload = vec![name.len() as u8];
        payload.extend_from_slice(name);
        payload.extend_from_slice(data);
        let mut section = vec![0u8, payload.len() as u8];
        section.extend_from_slice(&payload);
        section
    }

    #[test]
    fn split_module_record_removes_exactly_the_one_record_section() {
        let header = b"\0asm\x01\0\0\0";
        let other = custom_section(b"other", b"kept");
        let record = custom_section(SCHEMA.as_bytes(), b"{\"r\":1}");
        let mut wasm = header.to_vec();
        wasm.extend_from_slice(&other);
        wasm.extend_from_slice(&record);
        wasm.extend_from_slice(&other);
        let (module, data) = split_module_record(&wasm).unwrap();
        let mut expected = header.to_vec();
        expected.extend_from_slice(&other);
        expected.extend_from_slice(&other);
        assert_eq!(module, expected);
        assert_eq!(data, b"{\"r\":1}");
        assert_eq!(module_record_sections(&wasm).unwrap(), 1);
        assert_eq!(module_record_sections(&expected).unwrap(), 0);

        let mut twice = wasm.clone();
        twice.extend_from_slice(&record);
        assert_eq!(
            split_module_record(&twice).unwrap_err().to_string(),
            "duplicate elastos.module.v1 custom section"
        );
        assert_eq!(
            split_module_record(&expected).unwrap_err().to_string(),
            "missing module record section"
        );
        assert_eq!(
            split_module_record(b"\0asx\x01\0\0\0")
                .unwrap_err()
                .to_string(),
            "module is not wasm"
        );
        let mut truncated = wasm.clone();
        truncated.pop();
        assert_eq!(
            split_module_record(&truncated).unwrap_err().to_string(),
            "module is not wasm"
        );
        let did = encode_ed25519_did_key(&RFC_KEY).unwrap();
        refusal(
            verify_signed_wasm(&expected, &[], &[did.as_str()]),
            "missing module record section",
        );
    }

    fn many_dependency_record() -> Vec<u8> {
        let hash = "ab".repeat(32);
        let mut dependencies = String::from("[");
        for index in 0..=MAX_DEPENDENCIES {
            if index > 0 {
                dependencies.push(',');
            }
            dependencies.push_str(&format!("{{\"name\":\"d{index}\",\"sha256\":\"{hash}\"}}"));
        }
        dependencies.push(']');
        let signature = "cd".repeat(64);
        let module_hash = "ef".repeat(32);
        format!(
            "{{\"creator_did\":\"{RFC_DID}\",\"dependencies\":{dependencies},\"module_sha256\":\"{module_hash}\",\"name\":\"demo\",\"schema\":\"{SCHEMA}\",\"signature\":\"{signature}\"}}"
        )
        .into_bytes()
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
