//! Software release-prepared attestations; callers supply independently verified release facts.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
const DOMAIN: &str = "elastos.protected-content.play-receipt.v1";
const SCHEMA: &str = "elastos.protected-content.play-receipt/v1";
const EVENT: &str = "first-segment-release-prepared";
const MAX_INTEGER: u64 = (1 << 53) - 1;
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
        let window = p.window_end > p.window_start && p.window_end <= MAX_INTEGER;
        let session = lower_hex(&p.runtime_session_binding, 64);
        for (name, valid) in [
            ("schema", p.schema == SCHEMA),
            ("event", p.event == EVENT),
            ("play_counter", p.play_counter == 1),
            ("first_segment_index", p.first_segment_index == 0),
            ("window_start", (1..=MAX_INTEGER).contains(&p.window_start)),
            ("window_end", window),
            ("content_cid", cid(&p.content_cid).is_ok()),
            ("player_capsule_cid", cid(&p.player_capsule_cid).is_ok()),
            ("issuer_did", did(&p.issuer_did).is_ok()),
            ("viewer_did", did(&p.viewer_did).is_ok()),
            ("rights_id", lower_hex(&p.rights_id, 64)),
            ("content_access_id", lower_hex(&p.content_access_id, 32)),
            ("audit_request_id", lower_hex(&p.audit_request_id, 64)),
            ("runtime_session_binding", session),
            ("nonce", lower_hex(&p.nonce, 32)),
        ] {
            ensure!(valid, "{name}");
        }
        Ok(())
    }
}

/// Load the existing Runtime identity; receipt signing never provisions an identity.
pub fn sign(data_dir: &Path, payload: PlayReceipt) -> Result<SignedPlayReceipt> {
    let (key, did) =
        crate::collaboration_profile_authority::load_existing_device_signing_key(data_dir)?
            .context("play_receipt_identity_missing")?;
    payload.validate()?;
    ensure!(payload.issuer_did == did, "issuer_did");
    let (signature, signer_did) =
        crate::crypto::domain_separated_sign(&key, DOMAIN, &canonical_bytes(&payload)?);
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
    let signed: SignedPlayReceipt = serde_json::from_slice(bytes)?;
    ensure!(canonical_bytes(&signed)? == bytes, "canonical encoding");
    ensure!(signed.signer_did == expected_did, "signer_did");
    ensure!(signed.payload.issuer_did == signed.signer_did, "issuer_did");
    let actual = serde_json::to_value(&signed.payload)?;
    let expected = serde_json::to_value(expected)?;
    for (name, value) in expected.as_object().context("release fields")? {
        ensure!(actual[name] == *value, "{name}");
    }
    signed.payload.validate()?;
    ensure!(lower_hex(&signed.signature, 128), "signature");
    crate::crypto::verify_domain_separated_signature(
        &signed.signer_did,
        DOMAIN,
        &canonical_bytes(&signed.payload)?,
        &signed.signature,
    )
    .context("signature")?;
    Ok(signed)
}

pub fn receipt_hash(receipt: &SignedPlayReceipt) -> Result<[u8; 32]> {
    Ok(Sha256::digest(canonical_bytes(receipt)?).into())
}
fn lower_hex(value: &str, size: usize) -> bool {
    let valid = |b| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    value.len() == size && value.bytes().all(valid)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    const GOLDEN: &str = r#"{"audit_request_id":"3333333333333333333333333333333333333333333333333333333333333333","content_access_id":"22222222222222222222222222222222","content_cid":"bafkreigh2akiscaildcw4535x3zjrq6z3rdgoczj3pxb5sl2jvuxv3h4iq","event":"first-segment-release-prepared","first_segment_index":0,"issuer_did":"did:key:z6MkkQpGQmMDT2ziug3UAMfkK5vdA58vyvAmypNyBRdxBNB5","nonce":"55555555555555555555555555555555","play_counter":1,"player_capsule_cid":"bafkreigh2akiscaildcw4535x3zjrq6z3rdgoczj3pxb5sl2jvuxv3h4iq","rights_id":"1111111111111111111111111111111111111111111111111111111111111111","runtime_session_binding":"4444444444444444444444444444444444444444444444444444444444444444","schema":"elastos.protected-content.play-receipt/v1","viewer_did":"did:key:z6MkkQpGQmMDT2ziug3UAMfkK5vdA58vyvAmypNyBRdxBNB5","window_end":2,"window_start":1}"#;
    const SIGNATURE: &str = "4b3bee27588e80884b1cf31c72b0ee64c626a3b8836d954f99e44bbc6457d1c11b245ce767c142260065358d7048059919996645714224407b09c309c950720e";
    #[test]
    fn play_receipt_golden_bytes_and_tamper_refusal() {
        let payload: PlayReceipt = serde_json::from_str(GOLDEN).unwrap();
        assert_eq!(canonical_bytes(&payload).unwrap(), GOLDEN.as_bytes());
        let signed = SignedPlayReceipt {
            payload: payload.clone(),
            signature: SIGNATURE.into(),
            signer_did: payload.issuer_did.clone(),
        };
        let bytes = canonical_bytes(&signed).unwrap();
        let check = |wire: &[u8]| verify(wire, &payload.issuer_did, &payload);
        assert_eq!(check(&bytes).unwrap(), signed);
        let refuse = |wire: Vec<u8>, name: &str| {
            let err = check(&wire).unwrap_err().to_string();
            assert!(err.contains(name), "{name}: {err}");
        };
        for (name, value) in serde_json::to_value(&payload).unwrap().as_object().unwrap() {
            let mut changed = serde_json::to_value(&signed).unwrap();
            changed["payload"][name] = match value {
                Value::String(s) => json!(format!("{s}x")),
                Value::Number(_) => json!(u64::from(name == "first_segment_index")),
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
        let text = String::from_utf8(bytes.clone()).unwrap();
        for (head, name) in [
            ("{", "signature"),
            (r#""payload":{"#, "nonce"),
            (r#""payload":{"#, "unknown"),
        ] {
            let wire = text.replacen(head, &format!("{head}\"{name}\":\"x\","), 1);
            refuse(wire.into_bytes(), name);
        }
        refuse(format!("{text}\n").into_bytes(), "canonical");
        let mut other = payload.clone();
        other.nonce = "66".repeat(16);
        let mut seen = std::collections::HashSet::new();
        assert!(seen.insert(payload.identity()));
        assert!(!seen.insert(other.identity()));
        other.audit_request_id = "77".repeat(32);
        assert_ne!(payload.identity(), other.identity());
        other = payload.clone();
        other.issuer_did = other_did;
        assert_ne!(payload.identity(), other.identity());
    }

    #[cfg(unix)]
    #[test]
    fn play_receipt_signs_golden_bytes_with_existing_device_key() {
        let payload: PlayReceipt = serde_json::from_str(GOLDEN).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let missing = sign(dir.path(), payload.clone()).unwrap_err().to_string();
        assert!(missing.contains("identity_missing"));
        assert!(!dir.path().join("identity").exists());
        // Reuse the device-key fixture from collaboration_profile_authority tests.
        std::fs::create_dir(dir.path().join("identity")).unwrap();
        std::fs::write(dir.path().join("identity/device.key"), [31; 32]).unwrap();
        let signed = sign(dir.path(), payload.clone()).unwrap();
        assert_eq!(signed.signature, SIGNATURE);
        assert_eq!(signed.payload, payload);
        assert_eq!(signed.signer_did, payload.issuer_did);
    }
}
