//! Software release-prepared attestations; callers supply independently verified release facts.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, path::Path};
const DOMAIN: &str = "elastos.protected-content.play-receipt.v1";
const SCHEMA: &str = "elastos.protected-content.play-receipt/v1";
const EVENT: &str = "first-segment-release-prepared";
const MAX_PLAY_BATCH_BYTES: usize = 1024 * 1024;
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
            ("first_segment_index", p.first_segment_index == 0),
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
    let (key, did) = elastos_identity::load_existing_did(data_dir)?;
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

pub type PlayBatchCommitment = ([u8; 32], u32);
// Leaves are ordered by raw SHA-256 receipt hash; each play identity occurs once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PlayBatch {
    count: u32,
    root: [u8; 32],
    receipt_hashes: Vec<[u8; 32]>,
    receipts: Vec<SignedPlayReceipt>,
    proofs: Vec<PlayInclusionProof>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayInclusionProof {
    pub index: u32,
    pub count: u32,
    pub siblings: Vec<[u8; 32]>,
}
// Domain separation: leaf = SHA256(0x00 || canonical envelope); inner = SHA256(0x01 || left || right).
fn merkle_hash(tag: u8, bytes: &[u8]) -> [u8; 32] {
    Sha256::digest([&[tag], bytes].concat()).into()
}
impl PlayBatch {
    /// Verify signatures only; the caller owns release/Profile/launch authority checks.
    pub fn freeze(receipts: &[SignedPlayReceipt], expected_did: &str) -> Result<Self> {
        ensure!((1..=256).contains(&receipts.len()), "batch count");
        let mut ordered = Vec::new();
        let mut identities = HashSet::new();
        for receipt in receipts {
            let bytes = canonical_bytes(receipt)?;
            verify(&bytes, expected_did, &receipt.payload)?;
            ensure!(
                identities.insert(receipt.payload.identity()),
                "duplicate play"
            );
            ordered.push((receipt_hash(receipt)?, receipt.clone()));
        }
        ordered.sort_by_key(|(hash, _)| *hash);
        ensure!(ordered.windows(2).all(|w| w[0].0 != w[1].0), "duplicate");
        let count = ordered.len() as u32;
        let (receipt_hashes, receipts): (Vec<_>, Vec<_>) = ordered.into_iter().unzip();
        let mut proofs: Vec<_> = (0..count)
            .map(|index| PlayInclusionProof {
                index,
                count,
                siblings: Vec::new(),
            })
            .collect();
        let mut level: Vec<_> = receipts
            .iter()
            .map(|r| Ok(merkle_hash(0, &canonical_bytes(r)?)))
            .collect::<Result<_>>()?;
        let mut depth = 0;
        while level.len() > 1 {
            for proof in &mut proofs {
                let sibling = ((proof.index as usize) >> depth) ^ 1;
                if let Some(hash) = level.get(sibling) {
                    proof.siblings.push(*hash);
                }
            }
            // Promote an unpaired final node unchanged; a singleton root is its leaf.
            level = level
                .chunks(2)
                .map(|pair| match pair {
                    [left, right] => merkle_hash(1, &[left.as_slice(), right.as_slice()].concat()),
                    _ => pair[0],
                })
                .collect();
            depth += 1;
        }
        Ok(Self {
            count,
            root: level[0],
            receipt_hashes,
            receipts,
            proofs,
        })
    }
    pub fn receipts(&self) -> &[SignedPlayReceipt] {
        &self.receipts
    }
    pub fn proofs(&self) -> &[PlayInclusionProof] {
        &self.proofs
    }
    pub fn receipt_hashes(&self) -> &[[u8; 32]] {
        &self.receipt_hashes
    }
    pub fn commitment(&self) -> PlayBatchCommitment {
        (self.root, self.count)
    }
    pub fn export_private(&self, path: &Path, expected_did: &str) -> Result<()> {
        let bytes = canonical_bytes(self)?;
        verify_batch_export(&bytes, expected_did, self.commitment())?;
        crate::protected_content_runtime::write_owner_only_bytes(path, &bytes)
    }
}
/// The expected commitment comes from independently retained batch or anchor evidence.
pub fn verify_batch_export(bytes: &[u8], did: &str, pin: PlayBatchCommitment) -> Result<PlayBatch> {
    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct WireBatch {
        count: u32,
        root: [u8; 32],
        receipt_hashes: Vec<[u8; 32]>,
        receipts: Vec<SignedPlayReceipt>,
        proofs: Vec<PlayInclusionProof>,
    }
    ensure!(bytes.len() <= MAX_PLAY_BATCH_BYTES, "play batch size");
    let wire: WireBatch = serde_json::from_slice(bytes)?;
    ensure!((wire.root, wire.count) == pin, "batch commitment");
    ensure!((1..=256).contains(&wire.count), "batch count");
    ensure!(
        wire.receipt_hashes.len() <= 256
            && wire.receipts.len() <= 256
            && wire.proofs.len() <= 256
            && wire.proofs.iter().all(|proof| proof.siblings.len() <= 256),
        "batch vector length"
    );
    ensure!(canonical_bytes(&wire)? == bytes, "canonical batch");
    let batch = PlayBatch::freeze(&wire.receipts, did)?;
    ensure!(
        batch.commitment() == pin
            && batch.receipt_hashes == wire.receipt_hashes
            && batch.receipts == wire.receipts
            && batch.proofs == wire.proofs,
        "batch mismatch"
    );
    Ok(batch)
}
pub fn verify_play_inclusion(
    bytes: &[u8],
    did: &str,
    expected: &PlayReceipt,
    (root, count): PlayBatchCommitment,
    proof: &PlayInclusionProof,
) -> Result<()> {
    verify(bytes, did, expected)?;
    ensure!(
        (1..=256).contains(&count) && proof.count == count && proof.index < count,
        "proof index/count"
    );
    let (mut index, mut width) = (proof.index, count);
    let mut hash = merkle_hash(0, bytes);
    let mut siblings = proof.siblings.iter();
    while width > 1 {
        if index ^ 1 < width {
            let sibling = siblings.next().context("missing sibling")?;
            let pair = if index & 1 == 0 {
                [hash, *sibling]
            } else {
                [*sibling, hash]
            };
            hash = merkle_hash(1, &[pair[0].as_slice(), pair[1].as_slice()].concat());
        }
        index /= 2;
        width = width.div_ceil(2);
    }
    ensure!(siblings.next().is_none() && hash == root, "proof mismatch");
    Ok(())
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
    fn distinct_receipts(count: usize) -> Vec<SignedPlayReceipt> {
        (1..=count)
            .map(|i| {
                let mut payload: PlayReceipt = serde_json::from_str(GOLDEN).unwrap();
                payload.audit_request_id = format!("{i:064x}");
                sign_with_seed([31; 32], payload)
            })
            .collect()
    }
    #[test]
    fn play_receipt_refuses_oversized_input_before_parsing() {
        let receipt = distinct_receipts(1).remove(0);
        let mut bytes = canonical_bytes(&receipt).unwrap();
        bytes.resize(MAX_PLAY_RECEIPT_BYTES, b' ');
        assert_eq!(
            verify(&bytes, &receipt.signer_did, &receipt.payload)
                .unwrap_err()
                .to_string(),
            "canonical encoding"
        );
        bytes.push(b' ');
        assert_eq!(
            verify(&bytes, &receipt.signer_did, &receipt.payload)
                .unwrap_err()
                .to_string(),
            "play receipt exceeds byte limit"
        );
        bytes[0] = b'!';
        assert_eq!(
            verify(&bytes, &receipt.signer_did, &receipt.payload)
                .unwrap_err()
                .to_string(),
            "play receipt exceeds byte limit"
        );
    }
    #[test]
    fn play_batch_refuses_oversized_export_before_parsing() {
        let receipts = distinct_receipts(1);
        let did = &receipts[0].signer_did;
        let batch = PlayBatch::freeze(&receipts, did).unwrap();
        let mut bytes = canonical_bytes(&batch).unwrap();
        bytes.resize(MAX_PLAY_BATCH_BYTES, b' ');
        assert_eq!(
            verify_batch_export(&bytes, did, batch.commitment())
                .unwrap_err()
                .to_string(),
            "canonical batch"
        );
        bytes.push(b' ');
        assert_eq!(
            verify_batch_export(&bytes, did, batch.commitment())
                .unwrap_err()
                .to_string(),
            "play batch size"
        );
        bytes[0] = b'!';
        assert_eq!(
            verify_batch_export(&bytes, did, batch.commitment())
                .unwrap_err()
                .to_string(),
            "play batch size"
        );
    }
    #[test]
    fn play_batch_refuses_oversized_vectors_before_canonical_encoding() {
        let receipts = distinct_receipts(1);
        let did = &receipts[0].signer_did;
        let batch = PlayBatch::freeze(&receipts, did).unwrap();
        for field in ["receipt_hashes", "receipts", "proofs", "siblings"] {
            let mut wire = serde_json::to_value(&batch).unwrap();
            let vector = if field == "siblings" {
                &mut wire["proofs"][0][field]
            } else {
                &mut wire[field]
            };
            let entry = if field == "siblings" {
                serde_json::to_value([0_u8; 32]).unwrap()
            } else {
                vector[0].clone()
            };
            *vector = serde_json::Value::Array(vec![entry; 257]);
            let mut bytes = canonical_bytes(&wire).unwrap();
            bytes.push(b'\n');
            assert!(bytes.len() <= MAX_PLAY_BATCH_BYTES);
            assert_eq!(
                verify_batch_export(&bytes, did, batch.commitment())
                    .unwrap_err()
                    .to_string(),
                "batch vector length",
                "{field}"
            );
            assert_eq!(
                verify_batch_export(&bytes, did, (batch.root, batch.count + 1))
                    .unwrap_err()
                    .to_string(),
                "batch commitment"
            );
        }
    }
    #[test]
    fn play_batch_refuses_repeated_play_with_distinct_nonce_or_window() {
        let receipt = distinct_receipts(1).remove(0);
        let did = &receipt.signer_did;
        for change_window in [false, true] {
            let mut payload = receipt.payload.clone();
            if change_window {
                payload.window_start += 1;
                payload.window_end += 1;
            } else {
                payload.nonce = "66".repeat(16);
            }
            let retry = sign_with_seed([31; 32], payload);
            assert_eq!(receipt.payload.identity(), retry.payload.identity());
            assert_ne!(
                receipt_hash(&receipt).unwrap(),
                receipt_hash(&retry).unwrap()
            );
            let err = PlayBatch::freeze(&[receipt.clone(), retry], did).unwrap_err();
            assert_eq!(err.to_string(), "duplicate play");
        }
    }
    #[test]
    fn play_batch_count_limit_uses_distinct_valid_receipts() {
        let receipts = distinct_receipts(257);
        let did = &receipts[0].signer_did;
        let batch = PlayBatch::freeze(&receipts[..256], did).unwrap();
        assert_eq!(batch.commitment().1, 256);
        assert_eq!(batch.receipt_hashes().len(), 256);
        assert_eq!(
            PlayBatch::freeze(&receipts, did).unwrap_err().to_string(),
            "batch count"
        );
    }
    #[test]
    fn play_batch_export_requires_pinned_commitment_and_canonical_bytes() {
        let receipts = distinct_receipts(3);
        let did = &receipts[0].signer_did;
        let batch = PlayBatch::freeze(&receipts, did).unwrap();
        let bytes = canonical_bytes(&batch).unwrap();
        for pin in [
            (batch.root.map(|b| b ^ 1), batch.count),
            (batch.root, batch.count + 1),
        ] {
            assert_eq!(
                verify_batch_export(&bytes, did, pin)
                    .unwrap_err()
                    .to_string(),
                "batch commitment"
            );
        }
        let mut noncanonical = bytes;
        noncanonical.push(b'\n');
        assert_eq!(
            verify_batch_export(&noncanonical, did, batch.commitment())
                .unwrap_err()
                .to_string(),
            "canonical batch"
        );
    }
    #[test]
    fn play_inclusion_refuses_cross_batch_roots_and_trailing_siblings() {
        let receipts = distinct_receipts(6);
        let did = &receipts[0].signer_did;
        for n in [1, 3] {
            let batch = PlayBatch::freeze(&receipts[..n], did).unwrap();
            let other = PlayBatch::freeze(&receipts[n..2 * n], did).unwrap();
            assert_ne!(batch.commitment(), other.commitment());
            for (receipt, proof) in batch.receipts().iter().zip(batch.proofs()) {
                let bytes = canonical_bytes(receipt).unwrap();
                let check = |pin, proof: &PlayInclusionProof| {
                    verify_play_inclusion(&bytes, did, &receipt.payload, pin, proof)
                };
                check(batch.commitment(), proof).unwrap();
                assert_eq!(
                    check(other.commitment(), proof).unwrap_err().to_string(),
                    "proof mismatch"
                );
                let mut trailing = proof.clone();
                trailing.siblings.push([0; 32]);
                assert_eq!(
                    check(batch.commitment(), &trailing)
                        .unwrap_err()
                        .to_string(),
                    "proof mismatch"
                );
            }
        }
    }
    #[cfg(unix)]
    #[test]
    fn play_batch_odd_tree_golden_and_duplicate_refusal() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        let key_path = dir.path().join("identity/device.key");
        std::fs::write(&key_path, [31; 32]).unwrap();
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let mut payload: PlayReceipt = serde_json::from_str(GOLDEN).unwrap();
        let did = payload.issuer_did.clone();
        let mut receipts: Vec<_> = (1..=5)
            .map(|i| {
                payload.audit_request_id = format!("{i:064x}");
                sign(dir.path(), payload.clone()).unwrap()
            })
            .collect();
        for (n, root) in [1, 2, 3, 5].into_iter().zip([
            "aefae3eb12139f62af9e4a8172052d8fedeece2bf82b029623a8be2d832b5870",
            "e6d7502a01245119d7e74541fad853809ac2736ab676ae631063155edf478196",
            "96282e2b5b6a79ade51289070ee7c482aeac06ab2dfee75802c411927281660d",
            "de1d77979b693ea195720a7f808a223133feab2f419d2aa981fb882a58afe361",
        ]) {
            let batch = PlayBatch::freeze(&receipts[..n], &did).unwrap();
            assert_eq!(hex::encode(batch.root), root);
            let commitment = batch.commitment();
            let wire = canonical_bytes(&batch).unwrap();
            assert_eq!(verify_batch_export(&wire, &did, commitment).unwrap(), batch);
            let reversed: Vec<_> = receipts[..n].iter().rev().cloned().collect();
            assert_eq!(PlayBatch::freeze(&reversed, &did).unwrap(), batch);
            for (receipt, proof) in batch.receipts().iter().zip(batch.proofs()) {
                let bytes = canonical_bytes(receipt).unwrap();
                let check = |p: &PlayInclusionProof| {
                    verify_play_inclusion(&bytes, &did, &receipt.payload, commitment, p)
                };
                check(proof).unwrap();
                let mut bad = proof.clone();
                bad.index = batch.count;
                assert!(check(&bad).is_err());
                bad = proof.clone();
                bad.count += 1;
                assert!(check(&bad).is_err());
                if !proof.siblings.is_empty() {
                    bad = proof.clone();
                    bad.siblings[0][0] ^= 1;
                    assert!(check(&bad).is_err());
                }
            }
            if n > 1 {
                let mut changed = batch.clone();
                changed.receipts.swap(0, 1);
                assert!(
                    verify_batch_export(&canonical_bytes(&changed).unwrap(), &did, commitment)
                        .is_err()
                );
            }
            let path = dir.path().join("private/batch.json");
            batch.export_private(&path, &did).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), wire);
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(path.parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
        assert!(PlayBatch::freeze(&[], &did).is_err());
        assert!(PlayBatch::freeze(&[receipts[0].clone(), receipts[0].clone()], &did).is_err());
        receipts[0].signature = "00".repeat(64);
        assert!(PlayBatch::freeze(&receipts, &did).is_err());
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
                edit(p0, |p| p.first_segment_index = 1),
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
