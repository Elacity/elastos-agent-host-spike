//! Versioned signatures over exact payload bytes. Callers own signer trust and
//! parse the returned payload only after verification.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::Signer;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

/// The most bytes of a signed envelope, in every domain but [`REVIEW_DOMAIN`].
pub const MAX_ENVELOPE_BYTES: usize = 64 * 1024;
/// The domain of the signed security review.
pub const REVIEW_DOMAIN: &str = "elastos.security-audit.v1";
/// The most bytes of a signed security review. One that names every file of the scope, with
/// all six families and 60 findings in the longest words of SECURITY.md and SCOPE.json,
/// takes about 84,800 bytes; the limit is that and a quarter more, for files to come.
/// Only a file that a person names on the command line is this large. What arrives from
/// other Homes, such as an app catalog, keeps the smaller limit above.
pub const MAX_REVIEW_BYTES: usize = 104 * 1024;

fn max_bytes(domain: &str) -> usize {
    if domain == REVIEW_DOMAIN {
        MAX_REVIEW_BYTES
    } else {
        MAX_ENVELOPE_BYTES
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvelopeV1 {
    pub v: u8,
    pub payload_b64: String,
    pub signatures: Vec<EnvelopeSignature>,
    pub signer_did: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvelopeSignature {
    pub alg: String,
    pub kid: String,
    pub sig: String,
}

pub struct SignaturePolicy<'a> {
    pub required: &'a [&'a str],
    pub optional: &'a [&'a str],
}

/// Base64url multihash: sha2-256 code 0x12, length 0x20, and key digest.
pub fn key_id(public_key: &[u8]) -> String {
    let mut multihash = vec![0x12, 0x20];
    multihash.extend_from_slice(&Sha256::digest(public_key));
    URL_SAFE_NO_PAD.encode(multihash)
}

/// SHA-256("elastos.sig.v1" || NUL || domain || NUL || u32be(len) || bytes).
fn digest(payload: &[u8], domain: &str) -> anyhow::Result<[u8; 32]> {
    anyhow::ensure!(
        !domain.is_empty() && domain.len() <= 64 && domain.is_ascii() && !domain.contains('\0'),
        "invalid signature domain"
    );
    let length = u32::try_from(payload.len())?;
    let mut hash = Sha256::new();
    hash.update(b"elastos.sig.v1\0");
    hash.update(domain.as_bytes());
    hash.update([0]);
    hash.update(length.to_be_bytes());
    hash.update(payload);
    Ok(hash.finalize().into())
}

pub fn sign_envelope(
    key: &ed25519_dalek::SigningKey,
    payload: &[u8],
    domain: &str,
) -> anyhow::Result<Vec<u8>> {
    let max_bytes = max_bytes(domain);
    let encoded = base64::encoded_len(payload.len(), false);
    anyhow::ensure!(encoded.is_some_and(|n| n <= max_bytes), "oversize payload");
    let signature = key.sign(&digest(payload, domain)?);
    let envelope = EnvelopeV1 {
        v: 1,
        payload_b64: URL_SAFE_NO_PAD.encode(payload),
        signatures: vec![EnvelopeSignature {
            alg: "ed25519".into(),
            kid: key_id(key.verifying_key().as_bytes()),
            sig: hex::encode(signature.to_bytes()),
        }],
        signer_did: elastos_identity::encode_signing_key_did(key),
    };
    let bytes = serde_json::to_vec(&envelope)?;
    anyhow::ensure!(bytes.len() <= max_bytes, "oversize envelope");
    Ok(bytes)
}

pub fn verify_envelope(
    bytes: &[u8],
    domain: &str,
    policy: &SignaturePolicy<'_>,
) -> anyhow::Result<(Vec<u8>, String)> {
    anyhow::ensure!(bytes.len() <= max_bytes(domain), "oversize envelope");
    let envelope: EnvelopeV1 = serde_json::from_slice(bytes)?;
    anyhow::ensure!(envelope.v == 1, "unsupported envelope version");
    anyhow::ensure!(
        (1..=4).contains(&envelope.signatures.len()),
        "invalid signature count"
    );
    let payload = URL_SAFE_NO_PAD.decode(&envelope.payload_b64)?;
    anyhow::ensure!(
        URL_SAFE_NO_PAD.encode(&payload) == envelope.payload_b64,
        "noncanonical payload encoding"
    );
    let digest = digest(&payload, domain)?;
    let mut algorithms = HashSet::new();
    let mut kids = HashSet::new();
    let mut verified = HashSet::new();
    for signature in &envelope.signatures {
        anyhow::ensure!(
            !signature.alg.is_empty()
                && signature.alg.len() <= 32
                && signature.alg.is_ascii()
                && signature.kid.len() <= 4096,
            "invalid signature metadata"
        );
        anyhow::ensure!(
            algorithms.insert(signature.alg.as_str()) && kids.insert(signature.kid.as_str()),
            "duplicate signature"
        );
        if signature.alg != "ed25519" {
            continue;
        }
        let elastos_identity::DidKeyPublic::Ed25519(key) =
            elastos_identity::decode_did_key_public(&envelope.signer_did)?;
        anyhow::ensure!(
            signature.kid == key_id(key.as_bytes()),
            "signature kid mismatch"
        );
        anyhow::ensure!(
            signature.sig.len() == 128
                && signature
                    .sig
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "invalid signature hex"
        );
        let signature_bytes = hex::decode(&signature.sig)?;
        key.verify_strict(
            &digest,
            &ed25519_dalek::Signature::from_slice(&signature_bytes)?,
        )?;
        // Both lists empty admits any supported algorithm. An optional list
        // admits only the algorithms it names, even when required is empty.
        if (policy.required.is_empty() && policy.optional.is_empty())
            || policy.required.contains(&"ed25519")
            || policy.optional.contains(&"ed25519")
        {
            verified.insert("ed25519");
        }
    }
    anyhow::ensure!(!verified.is_empty(), "missing supported signature");
    for required in policy.required {
        anyhow::ensure!(
            verified.contains(required),
            "missing required signature: {required}"
        );
    }
    Ok((payload, envelope.signer_did))
}

#[cfg(test)]
mod tests {
    use super::*;
    const DOMAIN: &str = "elastos.home.launch.v4";
    const POLICY: SignaturePolicy<'_> = SignaturePolicy {
        required: &["ed25519"],
        optional: &[],
    };

    fn fixture() -> (Vec<u8>, Vec<u8>) {
        let payload = b"{ \"text\": \"e\\u0301\", \"n\": 1.0 }".to_vec();
        let key = ed25519_dalek::SigningKey::from_bytes(&[43; 32]);
        let bytes = sign_envelope(&key, &payload, DOMAIN).unwrap();
        (bytes, payload)
    }

    #[test]
    fn exact_bytes_and_domain_vector() {
        let (bytes, payload) = fixture();
        assert_eq!(verify_envelope(&bytes, DOMAIN, &POLICY).unwrap().0, payload);
        assert!(verify_envelope(&bytes, "other", &POLICY).is_err());
        for optional in [&[][..], &["ed25519"][..]] {
            let policy = SignaturePolicy {
                required: &[],
                optional,
            };
            assert!(verify_envelope(&bytes, DOMAIN, &policy).is_ok());
        }
        let mut preimage = b"elastos.sig.v1\0elastos.home.launch.v4\0".to_vec();
        preimage.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        preimage.extend_from_slice(&payload);
        let expected: [u8; 32] = Sha256::digest(preimage).into();
        assert_eq!(digest(&payload, DOMAIN).unwrap(), expected);
        assert_eq!(
            hex::encode(expected),
            "22e29c85ada5c26c47bcf29eea1f6f056b9b7e6ba6cc7d3eb4fea5941d25b93f"
        );
        let envelope: EnvelopeV1 = serde_json::from_slice(&bytes).unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[43; 32]);
        let mut multihash = vec![0x12, 0x20];
        multihash.extend_from_slice(&Sha256::digest(key.verifying_key().as_bytes()));
        assert_eq!(
            URL_SAFE_NO_PAD.decode(&envelope.signatures[0].kid).unwrap(),
            multihash
        );
    }

    #[test]
    fn unknown_extra_and_required_policy() {
        let (bytes, _) = fixture();
        let mut envelope: EnvelopeV1 = serde_json::from_slice(&bytes).unwrap();
        envelope.signatures.push(EnvelopeSignature {
            alg: "future".into(),
            kid: "future-key".into(),
            sig: "opaque".into(),
        });
        let bytes = serde_json::to_vec(&envelope).unwrap();
        assert!(verify_envelope(&bytes, DOMAIN, &POLICY).is_ok());
        let future_required = SignaturePolicy {
            required: &["ed25519", "future"],
            optional: &[],
        };
        assert!(verify_envelope(&bytes, DOMAIN, &future_required).is_err());
        envelope.signatures.remove(0);
        assert!(verify_envelope(&serde_json::to_vec(&envelope).unwrap(), DOMAIN, &POLICY).is_err());
    }

    #[test]
    fn malformed_duplicate_and_oversize_vectors() {
        let (bytes, _) = fixture();
        let original: EnvelopeV1 = serde_json::from_slice(&bytes).unwrap();
        for change in 0..8 {
            let mut envelope = original.clone();
            match change {
                0 => envelope.signatures.push(envelope.signatures[0].clone()),
                1 => envelope.signatures[0].kid = envelope.signer_did.clone(),
                2 => envelope.payload_b64 = URL_SAFE_NO_PAD.encode(b"tampered"),
                3 => envelope.signatures[0].sig = "00".repeat(64),
                4 => envelope.signatures.clear(),
                5 => envelope.v = 2,
                6 => {
                    let mut extra = envelope.signatures[0].clone();
                    extra.alg = "future".into();
                    envelope.signatures.push(extra);
                }
                _ => {
                    let mut extra = envelope.signatures[0].clone();
                    extra.kid = "other".into();
                    envelope.signatures.push(extra);
                }
            }
            assert!(
                verify_envelope(&serde_json::to_vec(&envelope).unwrap(), DOMAIN, &POLICY).is_err(),
                "case {change}"
            );
        }
        let duplicate = String::from_utf8(bytes)
            .unwrap()
            .replacen("\"v\":1", "\"v\":1,\"v\":1", 1);
        assert!(verify_envelope(duplicate.as_bytes(), DOMAIN, &POLICY).is_err());
        assert!(verify_envelope(&vec![b' '; MAX_ENVELOPE_BYTES + 1], DOMAIN, &POLICY).is_err());
        let key = ed25519_dalek::SigningKey::from_bytes(&[43; 32]);
        assert!(sign_envelope(&key, &vec![0; MAX_ENVELOPE_BYTES], DOMAIN).is_err());
        let mut five = original;
        five.signatures = (0..5)
            .map(|i| EnvelopeSignature {
                alg: format!("future{i}"),
                kid: format!("key{i}"),
                sig: String::new(),
            })
            .collect();
        assert!(verify_envelope(&serde_json::to_vec(&five).unwrap(), DOMAIN, &POLICY).is_err());
    }

    /// The review has the larger limit, and no other domain gets it.
    #[test]
    fn each_domain_ends_at_its_own_limit() {
        let key = ed25519_dalek::SigningKey::from_bytes(&[43; 32]);
        let refusal = |bytes: &[u8], domain| {
            let refused = verify_envelope(bytes, domain, &POLICY).unwrap_err();
            refused.to_string()
        };
        for (domain, limit) in [
            (DOMAIN, MAX_ENVELOPE_BYTES),
            ("elastos.capsule.catalog.v1", MAX_ENVELOPE_BYTES),
            (REVIEW_DOMAIN, MAX_REVIEW_BYTES),
        ] {
            let around = sign_envelope(&key, b"", domain).unwrap().len();
            let mut payload = vec![b' '; (limit - around) * 3 / 4];
            let mut full = sign_envelope(&key, &payload, domain).unwrap();
            full.resize(limit, b' ');
            assert_eq!(verify_envelope(&full, domain, &POLICY).unwrap().0, payload);
            full.push(b' ');
            assert_eq!(refusal(&full, domain), "oversize envelope");
            // Refused for its size, before anybody looks whether it is JSON.
            assert_eq!(refusal(&vec![0; limit + 1], domain), "oversize envelope");
            payload.push(b' ');
            assert!(sign_envelope(&key, &payload, domain).is_err());
        }
    }

    #[test]
    fn optional_clause_accepts_when_allowed_and_refuses_when_excluded_or_empty() {
        let (bytes, _) = fixture();
        let allowed = SignaturePolicy {
            required: &[],
            optional: &["ed25519"],
        };
        assert!(verify_envelope(&bytes, DOMAIN, &allowed).is_ok());
        let excluded = SignaturePolicy {
            required: &[],
            optional: &["ml-dsa-65"],
        };
        assert!(verify_envelope(&bytes, DOMAIN, &excluded).is_err());
        assert!(verify_envelope(
            &bytes,
            DOMAIN,
            &SignaturePolicy {
                required: &[],
                optional: &["future"],
            },
        )
        .is_err());
        let empty = SignaturePolicy {
            required: &["ml-dsa-65"],
            optional: &[],
        };
        assert!(verify_envelope(&bytes, DOMAIN, &empty).is_err());
    }
}

#[cfg(test)]
#[test]
fn audit_requires_closed_headings() {
    use crate::audit_record::tests::{check, setup};
    let (dir, mut record) = setup();
    let path = dir.path().join("SECURITY.md");
    let low = serde_json::json!({"id":"Slow requests","severity":"Low","status":"AcceptedFollowUp",
        "regression_test":null,"tracking_issue":"#1","security":true,"changed_code":false});
    let mut boundary = low.clone();
    boundary["id"] = "Runtime owns Carrier admission".into();
    boundary["severity"] = "Medium".into();
    // Calling a Medium entry "not a security finding" does not let it stay.
    let mut medium = low.clone();
    (medium["severity"], medium["security"]) = ("Medium".into(), false.into());
    let findings = record["findings"].as_array_mut().unwrap();
    findings.extend([low, boundary, medium]);
    let verify = || check(dir.path(), &record);
    let open = "## Open Findings\nThese findings are open.\n";
    let resolved = "## Resolved Findings\n";
    for title in [
        "Capability state and key rotation are not restart safe",
        "I/O bridge line reads are not bounded while reading",
        "Whole-object Carrier fetch replies are held in memory",
    ] {
        let entry = format!("### {title}\n**Severity:** Low\n");
        std::fs::write(&path, format!("{open}{entry}{resolved}")).unwrap();
        assert_eq!(verify().unwrap_err().0, "A required fix is still open");
        std::fs::write(&path, format!("{open}{resolved}{entry}")).unwrap();
        verify().unwrap();
    }
    let serious = "A Critical or High finding is open";
    let unclear = "An open finding has no clear severity";
    let unnamed = "An open finding has no heading";
    let unsigned = "An open finding is not accepted in the signed record";
    for (entry, outcome) in [
        ("", None),
        ("None.\n", None),
        ("### Slow requests\n**Severity:** Low\n- Detail\n", None),
        (
            "### Slow requests\n**Severity:** Low\n# Architecture\n- Note\n",
            None,
        ),
        ("### Slow requests\n**Severity:** High\n", Some(serious)),
        (
            "### Slow requests\n**Severity:** critical (was Low)\n",
            Some(serious),
        ),
        (
            "### Slow requests\n**Severity:** Medium\n",
            Some("A Medium finding is open"),
        ),
        (
            "### Runtime owns Carrier admission\n**Severity:** Medium\n",
            None,
        ),
        ("### Other finding\n**Severity:** Low\n", Some(unsigned)),
        ("### Slow requests\n", Some(unclear)),
        ("### Slow requests\n**Severity:** Unknown\n", Some(unclear)),
        (
            "### Slow requests\n**Severity:** Low\n**Severity:** High\n",
            Some(unclear),
        ),
        ("- Open bug\n", Some(unnamed)),
        ("    # Code\n- Open bug\n", Some(unnamed)),
        (" \t## Code\n- Open bug\n", Some(unnamed)),
        ("```sh\n# Code\n```\n- Open bug\n", Some(unnamed)),
        ("~~~\n```\n## Code\n~~~\n- Open bug\n", Some(unnamed)),
        (
            "````\n```\n``` sh\n## Code\n````\n- Open bug\n",
            Some(unnamed),
        ),
        ("   ## Next\n- Note\n", None),
        (
            "<!--\n## Next\n-->\n- Open bug\n",
            Some("Open Findings hides text in a comment"),
        ),
        ("1. Open bug\n", Some(unnamed)),
        ("**Severity:** Low\n", Some(unnamed)),
        (
            "\n## Other\n## OPEN FINDINGS ##\n- Open bug\n",
            Some(unnamed),
        ),
    ] {
        std::fs::write(&path, format!("{open}{entry}{resolved}")).unwrap();
        assert_eq!(verify().err().map(|e| e.0), outcome, "{entry}");
    }
    std::fs::write(&path, "").unwrap();
    assert_eq!(verify().unwrap_err().0, "Missing Open Findings section");
    std::fs::write(&path, [255]).unwrap();
    assert_eq!(verify().unwrap_err().0, "Invalid SECURITY.md text");
}
