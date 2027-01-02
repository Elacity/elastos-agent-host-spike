//! Software release-prepared attestations; callers supply independently verified release facts.
use crate::crypto::sign_in_domain;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
const DOMAIN: &str = "elastos.protected-content.play-receipt.v1";
const SCHEMA: &str = "elastos.protected-content.play-receipt/v1";
const EVENT: &str = "first-segment-release-prepared";
const MAX_INTEGER: u64 = (1 << 53) - 1;
pub const MAX_PLAY_RECEIPT_BYTES: usize = 4 * 1024;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayReceipt {
    pub schema: String,
    pub event: String,
    pub issuer_did: String,
    pub content_cid: String,
    pub rights_id: String,
    pub content_access_id: String,
    pub player_capsule_cid: String,
    pub viewer_did: String,
    pub audit_request_id: String,
    pub runtime_session_binding: String,
    pub window_start: u64,
    pub window_end: u64,
    pub nonce: String,
    pub play_counter: u64,
    pub first_segment_index: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedPlayReceipt {
    pub payload: PlayReceipt,
    pub signature: String,
    pub signer_did: String,
}
pub fn canonical_bytes(value: &impl Serialize) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&serde_json::to_value(value)?)?)
}
impl PlayReceipt {
    /// One play-start per authorized release, independent of nonce and time.
    pub fn identity(&self) -> (&str, &str, u64) {
        (&self.issuer_did, &self.audit_request_id, self.play_counter)
    }
    pub fn validate(&self) -> Result<()> {
        let p = self;
        let cid = crate::content::require_fetch_receipt_cid;
        let did = crate::crypto::decode_did_key;
        let id = nonzero_lower_hex;
        let window = p.window_end > p.window_start && p.window_end <= MAX_INTEGER;
        for (name, valid) in [
            ("schema", p.schema == SCHEMA),
            ("event", p.event == EVENT),
            ("play_counter", p.play_counter == 1),
            (
                "first_segment_index",
                p.first_segment_index <= u64::from(u32::MAX),
            ),
            ("window_start", (1..=MAX_INTEGER).contains(&p.window_start)),
            ("window_end", window),
            ("content_cid", cid(&p.content_cid).is_ok()),
            ("player_capsule_cid", cid(&p.player_capsule_cid).is_ok()),
            ("issuer_did", did(&p.issuer_did).is_ok()),
            ("viewer_did", did(&p.viewer_did).is_ok()),
            ("rights_id", id(&p.rights_id, 64)),
            ("content_access_id", id(&p.content_access_id, 32)),
            ("audit_request_id", id(&p.audit_request_id, 64)),
            (
                "runtime_session_binding",
                id(&p.runtime_session_binding, 64),
            ),
            ("nonce", lower_hex(&p.nonce, 32)),
        ] {
            ensure!(valid, "{name}");
        }
        Ok(())
    }
}

/// Load the existing Runtime identity; receipt signing never provisions an identity.
pub fn sign(data_dir: &Path, payload: PlayReceipt) -> Result<SignedPlayReceipt> {
    let key = elastos_identity::existing_runtime_signer(data_dir)?;
    payload.validate()?;
    ensure!(payload.issuer_did == key.did(), "issuer_did");
    let canonical = canonical_bytes(&payload)?;
    let (signature, signer_did) =
        sign_in_domain(&key.for_person(&payload.viewer_did), DOMAIN, &canonical)?;
    Ok(SignedPlayReceipt {
        payload,
        signature,
        signer_did,
    })
}

/// Verify supplied facts and signature; the caller verifies release/Profile/launch evidence.
pub fn verify(
    bytes: &[u8],
    expected_did: &str,
    expected: &PlayReceipt,
) -> Result<SignedPlayReceipt> {
    ensure!(!bytes.is_empty(), "play receipt is empty");
    let within_limit = bytes.len() <= MAX_PLAY_RECEIPT_BYTES;
    ensure!(within_limit, "play receipt exceeds byte limit");
    let signed: SignedPlayReceipt = serde_json::from_slice(bytes)?;
    ensure!(canonical_bytes(&signed)? == bytes, "canonical encoding");
    ensure!(signed.signer_did == expected_did, "signer_did");
    let actual = serde_json::to_value(&signed.payload)?;
    let expected = serde_json::to_value(expected)?;
    for (name, value) in expected.as_object().context("release fields")? {
        ensure!(actual[name] == *value, "{name}");
    }
    validate_signed(&signed)?;
    Ok(signed)
}

pub fn receipt_hash(receipt: &SignedPlayReceipt) -> Result<[u8; 32]> {
    validate_signed(receipt)?;
    Ok(Sha256::digest(canonical_bytes(receipt)?).into())
}

fn validate_signed(signed: &SignedPlayReceipt) -> Result<()> {
    signed.payload.validate()?;
    ensure!(signed.payload.issuer_did == signed.signer_did, "issuer_did");
    ensure!(lower_hex(&signed.signature, 128), "signature");
    crate::crypto::verify_domain_separated_signature(
        &signed.signer_did,
        DOMAIN,
        &canonical_bytes(&signed.payload)?,
        &signed.signature,
    )
    .context("signature")?;
    Ok(())
}

fn lower_hex(value: &str, size: usize) -> bool {
    let valid = |b| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    value.len() == size && value.bytes().all(valid)
}

fn nonzero_lower_hex(value: &str, size: usize) -> bool {
    lower_hex(value, size) && value.bytes().any(|b| b != b'0')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    const GOLDEN: &str = r#"{"audit_request_id":"3333333333333333333333333333333333333333333333333333333333333333","content_access_id":"22222222222222222222222222222222","content_cid":"bafkreigh2akiscaildcw4535x3zjrq6z3rdgoczj3pxb5sl2jvuxv3h4iq","event":"first-segment-release-prepared","first_segment_index":0,"issuer_did":"did:key:z6MkkQpGQmMDT2ziug3UAMfkK5vdA58vyvAmypNyBRdxBNB5","nonce":"55555555555555555555555555555555","play_counter":1,"player_capsule_cid":"bafkreigh2akiscaildcw4535x3zjrq6z3rdgoczj3pxb5sl2jvuxv3h4iq","rights_id":"1111111111111111111111111111111111111111111111111111111111111111","runtime_session_binding":"4444444444444444444444444444444444444444444444444444444444444444","schema":"elastos.protected-content.play-receipt/v1","viewer_did":"did:key:z6MkkQpGQmMDT2ziug3UAMfkK5vdA58vyvAmypNyBRdxBNB5","window_end":2,"window_start":1}"#;
    const SIGNATURE: &str = "4b3bee27588e80884b1cf31c72b0ee64c626a3b8836d954f99e44bbc6457d1c11b245ce767c142260065358d7048059919996645714224407b09c309c950720e";
    const OTHER_CID: &str = "bafkreiexeojjebb246sivqmgnpofipuzhepe3t5c656s34piqcdkr5doxa";

    fn golden_payload() -> PlayReceipt {
        serde_json::from_str(GOLDEN).unwrap()
    }

    fn edit(base: &PlayReceipt, f: impl FnOnce(&mut PlayReceipt)) -> PlayReceipt {
        let mut p = base.clone();
        f(&mut p);
        p
    }

    fn sign_with_seed(seed: [u8; 32], payload: PlayReceipt) -> SignedPlayReceipt {
        let (key, _) = elastos_identity::derive_did(&seed);
        let bytes = canonical_bytes(&payload).unwrap();
        let (signature, signer_did) = crate::crypto::domain_separated_sign(&key, DOMAIN, &bytes);
        SignedPlayReceipt {
            payload,
            signature,
            signer_did,
        }
    }

    fn verify_err(wire: &[u8], did: &str, expected: &PlayReceipt) -> String {
        verify(wire, did, expected).unwrap_err().to_string()
    }

    #[test]
    fn play_receipt_golden_bytes_and_tamper_refusal() {
        let payload = golden_payload();
        assert_eq!(canonical_bytes(&payload).unwrap(), GOLDEN.as_bytes());
        let signed = sign_with_seed([31; 32], payload.clone());
        assert_eq!(signed.signer_did, payload.issuer_did);
        assert_eq!(signed.signature, SIGNATURE);
        let did = &payload.issuer_did;
        let sig = SIGNATURE;
        let head = format!(r#"{{"payload":{GOLDEN},"signature":"{sig}""#);
        let golden_signed = format!(r#"{head},"signer_did":"{did}"}}"#);
        let bytes = canonical_bytes(&signed).unwrap();
        assert_eq!(bytes, golden_signed.as_bytes());
        let verified = verify(&bytes, did, &payload).unwrap();
        assert_eq!(verified, signed);
        let expected_hash: [u8; 32] = Sha256::digest(golden_signed.as_bytes()).into();
        assert_eq!(receipt_hash(&signed).unwrap(), expected_hash);
        assert_ne!(expected_hash, [0u8; 32]);
        let refuse = |wire: Vec<u8>, name: &str| {
            let err = verify_err(&wire, did, &payload);
            assert!(err.contains(name), "{name}: {err}");
        };
        for (name, value) in serde_json::to_value(&payload).unwrap().as_object().unwrap() {
            let mut changed = serde_json::to_value(&signed).unwrap();
            changed["payload"][name] = match value {
                Value::String(s) => json!(format!("{s}x")),
                Value::Number(_) => json!(if name == "first_segment_index" {
                    u64::from(u32::MAX) + 1
                } else {
                    0
                }),
                _ => panic!("unexpected field {name}"),
            };
            refuse(canonical_bytes(&changed).unwrap(), name);
            let bad: PlayReceipt = serde_json::from_value(changed["payload"].take()).unwrap();
            assert!(
                bad.validate().unwrap_err().to_string().contains(name),
                "{name}"
            );
        }
        let other_did = elastos_identity::derive_did(&[32; 32]).1;
        for (name, value) in [
            ("signer_did", other_did.clone()),
            ("signature", "00".repeat(64)),
            ("unknown", String::new()),
        ] {
            let mut changed = serde_json::to_value(&signed).unwrap();
            changed[name] = json!(value);
            refuse(canonical_bytes(&changed).unwrap(), name);
        }
        let text = String::from_utf8(bytes).unwrap();
        for (head, name) in [
            ("{", "signature"),
            (r#""payload":{"#, "nonce"),
            (r#""payload":{"#, "unknown"),
        ] {
            let wire = text.replacen(head, &format!("{head}\"{name}\":\"x\","), 1);
            refuse(wire.into_bytes(), name);
        }
        refuse(format!("{text}\n").into_bytes(), "canonical");
        let reordered_head = format!(r#"{{"signer_did":"{did}","signature":"{sig}""#);
        let reordered = format!(r#"{reordered_head},"payload":{GOLDEN}}}"#);
        refuse(reordered.into_bytes(), "canonical");
        let (key, _) = elastos_identity::derive_did(&[31; 32]);
        let other_domain = "elastos.protected-content.play-receipt.v2";
        let (wrong_sig, _) =
            crate::crypto::domain_separated_sign(&key, other_domain, GOLDEN.as_bytes());
        let wrong_domain = SignedPlayReceipt {
            payload: payload.clone(),
            signature: wrong_sig,
            signer_did: payload.issuer_did.clone(),
        };
        refuse(canonical_bytes(&wrong_domain).unwrap(), "signature");
        let expected_id = (
            payload.issuer_did.as_str(),
            payload.audit_request_id.as_str(),
            payload.play_counter,
        );
        assert_eq!(payload.identity(), expected_id);
        let mut other = edit(&payload, |p| {
            p.nonce = "66".repeat(16);
            p.window_start = 10;
            p.window_end = 20;
        });
        let mut seen = std::collections::HashSet::new();
        assert!(seen.insert(payload.identity()));
        assert!(!seen.insert(other.identity()));
        other.audit_request_id = "77".repeat(32);
        assert_ne!(payload.identity(), other.identity());
        other = edit(&payload, |p| p.issuer_did = other_did);
        assert_ne!(payload.identity(), other.identity());
        other = edit(&payload, |p| p.play_counter = 2);
        assert_ne!(payload.identity(), other.identity());
    }

    #[test]
    fn play_receipt_verify_enforces_authority_and_canonical_signature() {
        let payload = golden_payload();
        let golden_signed = sign_with_seed([31; 32], payload.clone());
        let other_did = elastos_identity::derive_did(&[32; 32]).1;

        // Validly signed by another key: only signer_did == expected_did refuses it.
        let other_payload = edit(&payload, |p| p.issuer_did = other_did.clone());
        let other_signed = sign_with_seed([32; 32], other_payload.clone());
        let other_bytes = canonical_bytes(&other_signed).unwrap();
        let verified = verify(&other_bytes, &other_did, &other_payload).unwrap();
        assert_eq!(verified, other_signed);
        let other_hash = receipt_hash(&other_signed).unwrap();
        let golden_hash = receipt_hash(&golden_signed).unwrap();
        assert_ne!(other_hash, golden_hash);
        let err = verify_err(&other_bytes, &payload.issuer_did, &other_payload);
        assert!(err.contains("signer_did"), "{err}");

        // Validly signed with issuer_did != signer_did matching expected_did and expected.
        let mismatched = sign_with_seed([32; 32], payload.clone());
        let mismatched_bytes = canonical_bytes(&mismatched).unwrap();
        let err = verify_err(&mismatched_bytes, &other_did, &payload);
        assert!(err.contains("issuer_did"), "{err}");
        let err = receipt_hash(&mismatched).unwrap_err().to_string();
        assert!(err.contains("issuer_did"), "{err}");

        // Validly signed receipts with distinct valid authority fields must fail expected check.
        let base = edit(&payload, |p| p.window_end = 3);
        let base_signed = sign_with_seed([31; 32], base.clone());
        let base_bytes = canonical_bytes(&base_signed).unwrap();
        let other_issuer = edit(&base, |p| p.issuer_did = other_did.clone());
        let err = verify_err(&base_bytes, &base.issuer_did, &other_issuer);
        assert!(err.contains("issuer_did"), "{err}");
        let cid2 = OTHER_CID;
        let mut diff_session = base.clone();
        diff_session.runtime_session_binding = "dd".repeat(32);
        for (name, altered) in [
            ("content_cid", edit(&base, |p| p.content_cid = cid2.into())),
            ("rights_id", edit(&base, |p| p.rights_id = "aa".repeat(32))),
            (
                "content_access_id",
                edit(&base, |p| p.content_access_id = "bb".repeat(16)),
            ),
            (
                "player_capsule_cid",
                edit(&base, |p| p.player_capsule_cid = cid2.into()),
            ),
            ("viewer_did", edit(&base, |p| p.viewer_did = other_did)),
            (
                "audit_request_id",
                edit(&base, |p| p.audit_request_id = "cc".repeat(32)),
            ),
            ("runtime_session_binding", diff_session),
            ("window_start", edit(&base, |p| p.window_start = 2)),
            ("window_end", edit(&base, |p| p.window_end = 4)),
            ("nonce", edit(&base, |p| p.nonce = "ee".repeat(16))),
            (
                "first_segment_index",
                edit(&base, |p| p.first_segment_index = 1),
            ),
        ] {
            let signed = sign_with_seed([31; 32], altered.clone());
            let wire = canonical_bytes(&signed).unwrap();
            let verified = verify(&wire, &base.issuer_did, &altered).unwrap();
            assert_eq!(verified, signed);
            let err = verify_err(&wire, &base.issuer_did, &base);
            assert!(err.contains(name), "{name}: {err}");
        }

        // Uppercase signature hex verifies in hex::decode; lower_hex must refuse it.
        let mut upper = golden_signed.clone();
        upper.signature = upper.signature.to_ascii_uppercase();
        assert_ne!(upper.signature, SIGNATURE);
        let upper_bytes = canonical_bytes(&upper).unwrap();
        let err = verify_err(&upper_bytes, &upper.signer_did, &upper.payload);
        assert!(err.contains("signature"), "{err}");
        let err = receipt_hash(&upper).unwrap_err().to_string();
        assert!(err.contains("signature"), "{err}");

        // Forged signature in receipt_hash must fail even when fields and hex shape are valid.
        let mut forged = golden_signed;
        forged.signature = "00".repeat(64);
        let err = receipt_hash(&forged).unwrap_err().to_string();
        assert!(err.contains("signature"), "{err}");

        // Validly signed invalid payloads matching expected must still fail validate().
        let p0 = &payload;
        let mut zero_session = payload.clone();
        zero_session.runtime_session_binding = "00".repeat(32);
        for (name, invalid) in [
            ("schema", edit(p0, |p| p.schema = "bad".into())),
            ("event", edit(p0, |p| p.event = "bad".into())),
            ("play_counter", edit(p0, |p| p.play_counter = 2)),
            (
                "first_segment_index",
                edit(p0, |p| p.first_segment_index = u64::from(u32::MAX) + 1),
            ),
            ("window_start", edit(p0, |p| p.window_start = 0)),
            ("window_end", edit(p0, |p| p.window_end = 1)),
            ("window_end", edit(p0, |p| p.window_end = MAX_INTEGER + 1)),
            ("content_cid", edit(p0, |p| p.content_cid = "bad".into())),
            (
                "player_capsule_cid",
                edit(p0, |p| p.player_capsule_cid = "bad".into()),
            ),
            ("viewer_did", edit(p0, |p| p.viewer_did = "bad".into())),
            ("rights_id", edit(p0, |p| p.rights_id = "00".repeat(32))),
            (
                "content_access_id",
                edit(p0, |p| p.content_access_id = "00".repeat(16)),
            ),
            (
                "audit_request_id",
                edit(p0, |p| p.audit_request_id = "00".repeat(32)),
            ),
            ("runtime_session_binding", zero_session),
            ("nonce", edit(p0, |p| p.nonce = "AA".repeat(16))),
        ] {
            let signed = sign_with_seed([31; 32], invalid.clone());
            let wire = canonical_bytes(&signed).unwrap();
            let err = verify_err(&wire, &signed.signer_did, &invalid);
            assert!(err.contains(name), "{name}: {err}");
            let err = receipt_hash(&signed).unwrap_err().to_string();
            assert!(err.contains(name), "{name}: {err}");
        }
    }

    #[test]
    fn play_receipt_verify_bounds_input_bytes_before_deserializing() {
        let payload = golden_payload();
        let signed = sign_with_seed([31; 32], payload.clone());
        let bytes = canonical_bytes(&signed).unwrap();

        let err = verify_err(b"", &payload.issuer_did, &payload);
        assert!(err.contains("empty"), "{err}");

        let mut padded = bytes;
        padded.resize(MAX_PLAY_RECEIPT_BYTES + 1, b' ');
        let err = verify_err(&padded, &payload.issuer_did, &payload);
        assert!(err.contains("byte limit"), "{err}");

        let mut huge = serde_json::to_value(&signed).unwrap();
        huge["payload"]["nonce"] = json!("5".repeat(MAX_PLAY_RECEIPT_BYTES));
        let huge_bytes = canonical_bytes(&huge).unwrap();
        assert!(huge_bytes.len() > MAX_PLAY_RECEIPT_BYTES);
        let err = verify_err(&huge_bytes, &payload.issuer_did, &payload);
        assert!(err.contains("byte limit"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn play_receipt_sign_uses_checked_identity_loader_and_enforces_authority() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let dir = tempfile::tempdir().unwrap();
        let err = sign(dir.path(), golden_payload()).unwrap_err().to_string();
        assert!(err.contains("missing"), "{err}");
        assert!(!dir.path().join("identity").exists());

        // Symlinked identity/ directory must be refused by the checked loader.
        let outside = tempfile::tempdir().unwrap();
        let out = outside.path();
        let (_, outside_did) = elastos_identity::load_or_create_did(out).unwrap();
        let linked = tempfile::tempdir().unwrap();
        let src = out.join("identity");
        let dst = linked.path().join("identity");
        symlink(&src, &dst).unwrap();
        let outside_payload = edit(&golden_payload(), |p| p.issuer_did = outside_did);
        assert!(sign(linked.path(), outside_payload).is_err());

        // Provision through elastos_identity so identity/, lock, and 0o600 key are valid.
        let (_, did) = elastos_identity::load_or_create_did(dir.path()).unwrap();
        let payload = edit(&golden_payload(), |p| p.issuer_did = did.clone());
        let signed = sign(dir.path(), payload.clone()).unwrap();
        let bytes = canonical_bytes(&signed).unwrap();
        let verified = verify(&bytes, &did, &payload).unwrap();
        assert_eq!(verified, signed);

        // sign() must validate payload fields and reject an issuer_did mismatch.
        let bad_counter = edit(&payload, |p| p.play_counter = 2);
        let err = sign(dir.path(), bad_counter).unwrap_err().to_string();
        assert!(err.contains("play_counter"), "{err}");

        let zero_audit = edit(&payload, |p| p.audit_request_id = "00".repeat(32));
        let err = sign(dir.path(), zero_audit).unwrap_err().to_string();
        assert!(err.contains("audit_request_id"), "{err}");

        let other_did = elastos_identity::derive_did(&[32; 32]).1;
        assert_ne!(did, other_did);
        let wrong_issuer = edit(&payload, |p| p.issuer_did = other_did);
        let err = sign(dir.path(), wrong_issuer).unwrap_err().to_string();
        assert!(err.contains("issuer_did"), "{err}");

        // Loose mode on device.key must be refused (proves load_existing_did is used).
        let key_path = dir.path().join("identity").join("device.key");
        let loose = std::fs::Permissions::from_mode(0o644);
        std::fs::set_permissions(&key_path, loose).unwrap();
        let err = sign(dir.path(), payload.clone()).unwrap_err().to_string();
        assert!(err.contains("owner-only"), "{err}");

        let strict = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(&key_path, strict).unwrap();
        assert!(sign(dir.path(), payload.clone()).is_ok());

        // Missing device.key inside an existing identity/ directory must fail closed.
        std::fs::remove_file(&key_path).unwrap();
        let err = sign(dir.path(), payload).unwrap_err().to_string();
        assert!(err.contains("missing"), "{err}");
    }

    #[cfg(not(unix))]
    #[test]
    fn play_receipt_sign_refuses_unsupported_platform() {
        let dir = tempfile::tempdir().unwrap();
        let err = sign(dir.path(), golden_payload()).unwrap_err();
        let kind = err
            .downcast_ref::<std::io::Error>()
            .map(std::io::Error::kind);
        assert_eq!(kind, Some(std::io::ErrorKind::Unsupported));
        assert!(err.to_string().contains("unsupported on this platform"));
        assert!(!dir.path().join("identity").exists());
    }
}
