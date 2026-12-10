//! The detached publisher claim, `elastos.capsule.claim/v1`.
//!
//! Minimal on purpose (review answer 8): the CID, what the capsule says it is,
//! and who says so. Provenance is a separate record ([`crate::provenance`]).

use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::{ffi::OsStr, os::fd::AsRawFd, path::Path};

use crate::{sign, Refusal};

pub const CLAIM_SCHEMA: &str = "elastos.capsule.claim/v1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    pub cid: String,
    pub name: String,
    pub version: String,
    pub role: String,
    pub publisher_did: String,
}

/// `{"schema", "claim", "signature"}`. The signer is `claim.publisher_did`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedClaim {
    pub schema: String,
    pub claim: Claim,
    pub signature: String,
}

/// Canonical bytes: sorted keys, no whitespace.
pub(crate) fn canonical<T: Serialize>(value: &T) -> Vec<u8> {
    // Through `Value`, whose map is sorted, so field order does not matter.
    serde_json::to_vec(&serde_json::to_value(value).unwrap()).unwrap()
}

impl Claim {
    pub fn sign(self, key: &SigningKey) -> SignedClaim {
        let (signature, _) = sign::sign(key, CLAIM_SCHEMA, &canonical(&self));
        SignedClaim {
            schema: CLAIM_SCHEMA.to_string(),
            claim: self,
            signature,
        }
    }
}

impl SignedClaim {
    /// Strict parse: unknown fields and another schema are refused.
    pub fn parse(bytes: &[u8]) -> Result<SignedClaim, Refusal> {
        let claim: SignedClaim = serde_json::from_slice(bytes)
            .map_err(|err| Refusal::ClaimMalformed(format!("claim: {err}")))?;
        if claim.schema != CLAIM_SCHEMA {
            return Err(Refusal::ClaimMalformed(format!(
                "claim schema {:?}, expected {CLAIM_SCHEMA}",
                claim.schema
            )));
        }
        Ok(claim)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        canonical(self)
    }

    pub fn verify(&self) -> Result<(), Refusal> {
        sign::verify(
            &self.claim.publisher_did,
            CLAIM_SCHEMA,
            &canonical(&self.claim),
            &self.signature,
        )
        .map_err(Refusal::SignatureInvalid)
    }
}

/// Sign the packed closure with a caller-owned, hex-encoded 32-byte seed file.
pub fn sign_bundle(
    bundle: &Path,
    key_path: &Path,
    out: Option<&Path>,
) -> Result<SignedClaim, Refusal> {
    use crate::{admit, listing};
    let closure = listing::read_closure(bundle)?;
    let manifest = admit::parse_manifest(&closure.manifest)?;
    let [schema, name, version, role] = ["schema", "name", "version", "role"]
        .map(|field| manifest[field].as_str().unwrap_or_default().to_owned());
    if schema != "elastos.capsule/v1"
        || name.is_empty()
        || !["app", "viewer", "provider", "shell", "content"].contains(&role.as_str())
    {
        return Err(Refusal::ClaimMalformed(
            "expected capsule v1, name and capsule role".into(),
        ));
    }
    admit::parse_version(&name, &version)?;
    let bytes = read_bounded(key_path, 128)?;
    let mut seed = [0; 32];
    hex::decode_to_slice(bytes.trim_ascii(), &mut seed)
        .map_err(|_| Refusal::ClaimMalformed("key: expected 32-byte hex seed".into()))?;
    let key = SigningKey::from_bytes(&seed);
    let signed = Claim {
        cid: listing::cid_of(&closure.entries),
        name,
        version,
        role,
        publisher_did: sign::did(&key),
    }
    .sign(&key);
    if let Some(out) = out {
        write_detached(bundle, out, &signed.to_bytes())?;
    }
    Ok(signed)
}

/// Verify a bounded detached claim through the same checks as admission.
pub fn verify_bundle_claim(bundle: &Path, claim_path: &Path) -> Result<Claim, Refusal> {
    let signed = SignedClaim::parse(&read_bounded(claim_path, 16384)?)?;
    crate::admit::verify_claim(bundle, &signed)
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, Refusal> {
    use crate::listing::{open_dir, open_regular_at, real_path};
    let (path, _) = real_path(path)?;
    let parent = open_dir(path.parent().unwrap_or(Path::new(".")))?;
    let file = open_regular_at(
        &parent,
        path.file_name()
            .ok_or_else(|| Refusal::PathInvalid("expected file path".into()))?,
        &path.display().to_string(),
    )?;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| crate::io(e, &path))?;
    if bytes.len() as u64 > limit {
        return Err(Refusal::ClaimMalformed("input exceeds size limit".into()));
    }
    Ok(bytes)
}

fn write_detached(bundle: &Path, out: &Path, bytes: &[u8]) -> Result<(), Refusal> {
    use crate::listing::{c_name, check_prefixes, open_at, open_dir, stat_at, Kind};
    let out = check_prefixes(out)?;
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let dir = open_dir(parent)?;
    let name = out
        .file_name()
        .ok_or_else(|| Refusal::PathInvalid("expected output file".into()))?;
    let actual = parent
        .canonicalize()
        .map_err(|e| crate::io(e, parent))?
        .join(name);
    if actual.starts_with(bundle.canonicalize().map_err(|e| crate::io(e, bundle))?) {
        return Err(Refusal::PathInvalid("claim belongs outside bundle".into()));
    }
    match stat_at(&dir, name, "claim output")? {
        None | Some(Kind::File) => {}
        _ => return Err(Refusal::SpecialFile("claim output".into())),
    }
    let temp = format!(".claim-{}-{}", std::process::id(), rand::random::<u64>());
    let mut file = open_at(
        &dir,
        OsStr::new(&temp),
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        "claim temporary file",
    )?;
    let temp = c_name(OsStr::new(&temp), "claim temporary file")?;
    let name = c_name(name, "claim output")?;
    let fd = dir.as_raw_fd();
    let result = (|| {
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| crate::io(e, &out))?;
        if unsafe { libc::renameat(fd, temp.as_ptr(), fd, name.as_ptr()) } < 0 {
            return Err(crate::io(std::io::Error::last_os_error(), &out));
        }
        Ok(())
    })();
    unsafe {
        libc::unlinkat(fd, temp.as_ptr(), 0);
    }
    result
}
