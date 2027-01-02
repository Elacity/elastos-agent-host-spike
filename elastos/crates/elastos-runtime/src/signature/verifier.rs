//! Signature verification for capsules

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use ed25519_dalek::{Signature, Signer, VerifyingKey};
use sha2::{Digest, Sha256};

use elastos_common::{CapsuleManifest, ElastosError, Result};

use crate::bootstrap::TrustedPublisher;

/// Re-export for use by CLI
pub use ed25519_dalek::SigningKey;

/// Verifies capsule signatures
pub struct SignatureVerifier {
    /// Trusted public keys for verification
    trusted_keys: Vec<VerifyingKey>,
    /// Publishers the person approved. The bundle check reads these rows.
    /// They are not added to `trusted_keys`.
    approved_publishers: Vec<TrustedPublisher>,
}

impl SignatureVerifier {
    /// Create a new signature verifier with no trusted keys
    pub fn new() -> Self {
        Self {
            trusted_keys: Vec::new(),
            approved_publishers: Vec::new(),
        }
    }

    /// Add a trusted public key. Weak (small-order) keys are refused.
    pub fn add_trusted_key(&mut self, key: VerifyingKey) -> Result<()> {
        if key.is_weak() {
            return Err(ElastosError::InvalidManifest(
                "Invalid public key: weak key".into(),
            ));
        }
        if !self.trusted_keys.iter().any(|k| k == &key) {
            self.trusted_keys.push(key);
        }
        Ok(())
    }

    /// Add a trusted key from hex-encoded bytes
    pub fn add_trusted_key_hex(&mut self, hex_key: &str) -> Result<()> {
        let bytes = hex::decode(hex_key.trim())
            .map_err(|e| ElastosError::InvalidManifest(format!("Invalid hex key: {}", e)))?;

        let key_bytes: [u8; 32] = bytes
            .try_into()
            .map_err(|_| ElastosError::InvalidManifest("Key must be 32 bytes".into()))?;

        let key = VerifyingKey::from_bytes(&key_bytes)
            .map_err(|e| ElastosError::InvalidManifest(format!("Invalid public key: {}", e)))?;

        self.add_trusted_key(key)
    }

    /// Get the number of trusted keys
    pub fn trusted_key_count(&self) -> usize {
        self.trusted_keys.len()
    }

    /// Remember one approved publisher for the bundle check to read.
    pub fn add_approved_publisher(&mut self, publisher: TrustedPublisher) {
        self.approved_publishers.push(publisher);
    }

    /// Approved publishers, in the order they were remembered.
    pub fn approved_publishers(&self) -> &[TrustedPublisher] {
        &self.approved_publishers
    }

    /// Verify a capsule's signature and name the trusted key that verified it
    ///
    /// The signature covers: SHA256(manifest_json_without_signature) || SHA256(content).
    /// `Some(key)` is the matched trusted key; `None` means no trusted key matched.
    pub fn verify_capsule(
        &self,
        manifest: &CapsuleManifest,
        content_hash: &[u8],
    ) -> Result<Option<VerifyingKey>> {
        let signature_b64 = manifest
            .signature
            .as_ref()
            .ok_or_else(|| ElastosError::InvalidManifest("Missing signature".into()))?;

        let sig_bytes = BASE64.decode(signature_b64).map_err(|e| {
            ElastosError::InvalidManifest(format!("Invalid signature encoding: {}", e))
        })?;

        let signature = Signature::from_slice(&sig_bytes)
            .map_err(|e| ElastosError::InvalidManifest(format!("Invalid signature: {}", e)))?;

        // Build the message that was signed
        let message = build_signing_message(manifest, content_hash)?;

        Ok(self.verify_signed_message(&message, &signature))
    }

    /// Also used for manifests whose signing text includes explicit dependency CIDs.
    pub fn verify_signed_message(
        &self,
        message: &[u8],
        signature: &Signature,
    ) -> Option<VerifyingKey> {
        self.trusted_keys
            .iter()
            .copied()
            .find(|key| key.verify_strict(message, signature).is_ok())
    }

    /// Whether `key` is one of the trusted keys. Membership only: this is NOT
    /// a signature check. A key that is merely named beside some bytes is a
    /// claim, and a trusted name proves nothing about who signed. Every
    /// trusted key is read, so the answer takes the same work wherever `key`
    /// sits in the list.
    pub fn trusts(&self, key: &VerifyingKey) -> bool {
        self.trusted_keys.iter().filter(|t| *t == key).count() > 0
    }
}

impl Default for SignatureVerifier {
    fn default() -> Self {
        Self::new()
    }
}

/// Build the message to sign/verify
///
/// Format: SHA256(manifest_json_without_signature) || content_hash
fn build_signing_message(manifest: &CapsuleManifest, content_hash: &[u8]) -> Result<Vec<u8>> {
    // Create a copy of manifest without the signature for hashing
    let mut manifest_for_hash = manifest.clone();
    manifest_for_hash.signature = None;

    let manifest_json = serde_json::to_string(&manifest_for_hash).map_err(|e| {
        ElastosError::InvalidManifest(format!("Failed to serialize manifest: {}", e))
    })?;

    let manifest_hash = Sha256::digest(manifest_json.as_bytes());

    let mut message = Vec::with_capacity(64);
    message.extend_from_slice(&manifest_hash);
    message.extend_from_slice(content_hash);

    Ok(message)
}

/// Sign a capsule manifest and content
pub fn sign_capsule(
    signing_key: &SigningKey,
    manifest: &mut CapsuleManifest,
    content_hash: &[u8],
) -> Result<()> {
    // Clear any existing signature before signing
    manifest.signature = None;

    let message = build_signing_message(manifest, content_hash)?;
    let signature = signing_key.sign(&message);

    manifest.signature = Some(BASE64.encode(signature.to_bytes()));

    Ok(())
}

/// Generate a new signing keypair
pub fn generate_keypair() -> (SigningKey, VerifyingKey) {
    let signing_key = SigningKey::generate(&mut rand10::rng());
    let verifying_key = signing_key.verifying_key();
    (signing_key, verifying_key)
}

/// Hash content using SHA-256
pub fn hash_content(content: &[u8]) -> Vec<u8> {
    Sha256::digest(content).to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_common::{CapsuleType, Permissions, ResourceLimits};

    fn create_test_manifest() -> CapsuleManifest {
        CapsuleManifest {
            schema: elastos_common::SCHEMA_V1.into(),
            version: "0.1.0".into(),
            name: "test-capsule".into(),
            description: Some("Test".into()),
            author: Some("Test Author".into()),
            role: elastos_common::CapsuleRole::App,
            capsule_type: CapsuleType::Wasm,
            runtime_abi: None,
            bus_contract: None,
            wit_world_sha256: None,
            wit_interfaces: Default::default(),
            execution: None,
            projections: Vec::new(),
            entrypoint: "main.wasm".into(),
            requires: Vec::new(),
            provides: None,
            authority: None,
            capabilities: Vec::new(),
            interfaces: Vec::new(),
            resources: ResourceLimits::default(),
            permissions: Permissions::default(),
            microvm: None,
            providers: None,
            icon: None,
            viewer: None,
            window_policy: None,
            model_content: None,
            agent: None,
            asks: Vec::new(),
            access: None,
            part_makers: Default::default(),
            signature: None,
        }
    }

    #[test]
    fn test_generate_keypair() {
        let (signing_key, verifying_key) = generate_keypair();
        assert_eq!(signing_key.verifying_key(), verifying_key);
    }

    #[test]
    fn test_sign_and_verify() {
        let (signing_key, verifying_key) = generate_keypair();

        let mut manifest = create_test_manifest();
        let content = b"test content";
        let content_hash = hash_content(content);

        // Sign
        sign_capsule(&signing_key, &mut manifest, &content_hash).unwrap();
        assert!(manifest.signature.is_some());

        // Verify
        let mut verifier = SignatureVerifier::new();
        verifier.add_trusted_key(verifying_key).unwrap();

        let result = verifier.verify_capsule(&manifest, &content_hash).unwrap();
        assert_eq!(result, Some(verifying_key));
    }

    #[test]
    fn verify_capsule_returns_the_matched_trusted_key() {
        let first = SigningKey::from_bytes(&[5u8; 32]).verifying_key();
        let second = SigningKey::from_bytes(&[6u8; 32]).verifying_key();
        assert_ne!(first, second);
        let mut manifest = create_test_manifest();
        let content_hash = hash_content(b"test content");
        sign_capsule(
            &SigningKey::from_bytes(&[6u8; 32]),
            &mut manifest,
            &content_hash,
        )
        .unwrap();

        let mut verifier = SignatureVerifier::new();
        verifier.add_trusted_key(first).unwrap();
        verifier.add_trusted_key(second).unwrap();

        assert_eq!(
            verifier.verify_capsule(&manifest, &content_hash).unwrap(),
            Some(second)
        );
    }

    /// The agent declaration is under the signature: adding it to a signed
    /// manifest fails verification.
    #[test]
    fn agent_declaration_added_after_signing_fails_verification() {
        let (signing_key, verifying_key) = generate_keypair();
        let mut manifest = create_test_manifest();
        let content_hash = hash_content(b"test content");
        sign_capsule(&signing_key, &mut manifest, &content_hash).unwrap();
        let mut verifier = SignatureVerifier::new();
        verifier.add_trusted_key(verifying_key).unwrap();
        assert!(verifier
            .verify_capsule(&manifest, &content_hash)
            .unwrap()
            .is_some());
        manifest.agent = Some(elastos_common::AgentDeclaration {
            kind: elastos_common::AgentKind::Agent,
        });
        assert_eq!(
            verifier.verify_capsule(&manifest, &content_hash).unwrap(),
            None
        );
    }

    #[test]
    fn test_verify_with_wrong_key() {
        let (signing_key, _) = generate_keypair();
        let (_, wrong_verifying_key) = generate_keypair();

        let mut manifest = create_test_manifest();
        let content = b"test content";
        let content_hash = hash_content(content);

        sign_capsule(&signing_key, &mut manifest, &content_hash).unwrap();

        let mut verifier = SignatureVerifier::new();
        verifier.add_trusted_key(wrong_verifying_key).unwrap();

        let result = verifier.verify_capsule(&manifest, &content_hash).unwrap();
        assert_eq!(result, None);
    }

    #[test]
    fn test_verify_tampered_content() {
        let (signing_key, verifying_key) = generate_keypair();

        let mut manifest = create_test_manifest();
        let content = b"original content";
        let content_hash = hash_content(content);

        sign_capsule(&signing_key, &mut manifest, &content_hash).unwrap();

        // Try to verify with different content
        let tampered_hash = hash_content(b"tampered content");

        let mut verifier = SignatureVerifier::new();
        verifier.add_trusted_key(verifying_key).unwrap();

        let result = verifier.verify_capsule(&manifest, &tampered_hash).unwrap();
        assert_eq!(result, None);
    }

    #[test]
    fn test_verify_tampered_manifest() {
        let (signing_key, verifying_key) = generate_keypair();

        let mut manifest = create_test_manifest();
        let content = b"test content";
        let content_hash = hash_content(content);

        sign_capsule(&signing_key, &mut manifest, &content_hash).unwrap();

        // Tamper with manifest
        manifest.name = "tampered-name".into();

        let mut verifier = SignatureVerifier::new();
        verifier.add_trusted_key(verifying_key).unwrap();

        let result = verifier.verify_capsule(&manifest, &content_hash).unwrap();
        assert_eq!(result, None);
    }

    #[test]
    fn trusts_answers_membership_and_nothing_else() {
        let (_, trusted) = generate_keypair();
        let (_, stranger) = generate_keypair();

        let empty = SignatureVerifier::new();
        assert!(!empty.trusts(&trusted), "an empty verifier trusts no key");

        let mut verifier = SignatureVerifier::new();
        verifier.add_trusted_key(trusted).unwrap();
        assert!(verifier.trusts(&trusted));
        assert!(!verifier.trusts(&stranger));
        // Adding the same key twice keeps one entry and the same answer.
        verifier.add_trusted_key(trusted).unwrap();
        assert_eq!(verifier.trusted_key_count(), 1);
        assert!(verifier.trusts(&trusted));
    }

    #[test]
    fn test_add_trusted_key_hex() {
        let (_, verifying_key) = generate_keypair();
        let hex_key = hex::encode(verifying_key.as_bytes());

        let mut verifier = SignatureVerifier::new();
        verifier.add_trusted_key_hex(&hex_key).unwrap();

        assert_eq!(verifier.trusted_key_count(), 1);
    }

    #[test]
    fn test_verify_without_trusted_keys() {
        let (signing_key, _) = generate_keypair();

        let mut manifest = create_test_manifest();
        let content_hash = hash_content(b"test");

        sign_capsule(&signing_key, &mut manifest, &content_hash).unwrap();

        let verifier = SignatureVerifier::new();
        let result = verifier.verify_capsule(&manifest, &content_hash).unwrap();
        assert_eq!(result, None); // No trusted keys, so verification fails
    }

    #[test]
    fn test_verify_missing_signature() {
        let manifest = create_test_manifest(); // No signature

        let verifier = SignatureVerifier::new();
        let result = verifier.verify_capsule(&manifest, &[]);

        assert!(result.is_err());
    }

    fn identity_point_key() -> [u8; 32] {
        let mut bytes = [0u8; 32];
        bytes[0] = 1;
        bytes
    }

    #[test]
    fn weak_trusted_key_does_not_verify_arbitrary_capsule() {
        let key = VerifyingKey::from_bytes(&identity_point_key()).unwrap();
        let mut manifest = create_test_manifest();
        manifest.name = "arbitrary".into();
        let mut sig = [0u8; 64];
        sig[0] = 1;
        manifest.signature = Some(BASE64.encode(sig));
        let verifier = SignatureVerifier {
            trusted_keys: vec![key],
            approved_publishers: Vec::new(),
        };
        let result = verifier
            .verify_capsule(&manifest, &hash_content(b"any entrypoint"))
            .unwrap();
        assert_eq!(result, None);
    }

    #[test]
    fn weak_trusted_key_is_refused_when_added() {
        let mut verifier = SignatureVerifier::new();
        assert!(verifier
            .add_trusted_key_hex(&hex::encode(identity_point_key()))
            .is_err());
        let key = VerifyingKey::from_bytes(&identity_point_key()).unwrap();
        assert!(verifier.add_trusted_key(key).is_err());
        assert_eq!(verifier.trusted_key_count(), 0);
    }

    #[test]
    fn real_key_signature_still_verifies_strictly() {
        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let mut manifest = create_test_manifest();
        let content_hash = hash_content(b"entrypoint");
        sign_capsule(&signing_key, &mut manifest, &content_hash).unwrap();
        let mut verifier = SignatureVerifier::new();
        verifier
            .add_trusted_key_hex(&hex::encode(signing_key.verifying_key().as_bytes()))
            .unwrap();
        assert!(verifier
            .verify_capsule(&manifest, &content_hash)
            .unwrap()
            .is_some());
    }

    /// S0-compat: a one-entry map signed at the parent commit still verifies.
    #[test]
    fn pre_s0_one_entry_provider_signature_still_verifies() {
        const SIGNED: &str = r#"{"schema":"elastos.capsule/v1","version":"0.1.0","name":"legacy-one-provider","description":null,"author":null,"role":"app","type":"wasm","runtime_abi":null,"bus_contract":null,"wit_world_sha256":null,"execution":null,"projections":[],"entrypoint":"main.wasm","requires":[],"provides":null,"authority":null,"capabilities":[],"interfaces":[],"resources":{"memory_mb":64,"cpu_shares":100,"gpu":false},"permissions":{"host_process":false,"guest_network":false,"storage":[],"messaging":[]},"microvm":null,"providers":{"local":"built-in"},"icon":null,"viewer":null,"signature":"UbUqTHh5HA7mIWlILZ29Em9IG6wrJ21gmZ6il57cSHPcjFOYm7AwM5qeiXYi/5WHaRIh/28ozMxP9I4C9MwxBQ=="}"#;
        const KEY_HEX: &str = "0d7550754e0800a5d237eef5826035766b9b3e5a15868a940ab289958788e3b0";
        let manifest: CapsuleManifest = serde_json::from_str(SIGNED).unwrap();
        let mut verifier = SignatureVerifier::new();
        verifier.add_trusted_key_hex(KEY_HEX).unwrap();
        assert!(verifier
            .verify_capsule(&manifest, &hash_content(b"legacy entrypoint"))
            .unwrap()
            .is_some());
    }

    /// P8-a: a paid item's `access` policy is under the manifest signature,
    /// and a manifest without it signs the bytes it signed before the field
    /// existed. Changing, removing or adding the policy after signing fails
    /// verification.
    #[test]
    fn manifest_access_policy_is_signed_and_absent_field_keeps_old_signing_bytes() {
        // Absent: no key in the signed text, and the vector signed before
        // the field existed still verifies.
        let free_text = serde_json::to_string(&create_test_manifest()).unwrap();
        assert!(!free_text.contains("access"), "{free_text}");
        pre_s0_one_entry_provider_signature_still_verifies();

        let key = SigningKey::from_bytes(&[0x41; 32]);
        let content_hash = hash_content(b"paid component");
        let mut verifier = SignatureVerifier::new();
        verifier.add_trusted_key(key.verifying_key()).unwrap();
        let verified =
            |manifest: &CapsuleManifest| verifier.verify_capsule(manifest, &content_hash).unwrap();
        let contract = format!("0x{}", "ab".repeat(20));
        let policy = elastos_common::AccessPolicy {
            chain: "base-mainnet".into(),
            contract: contract.clone(),
            item_id: "7".into(),
            witnesses: Vec::new(),
        };

        // Present: in the signed text, and the signature covers it.
        let mut paid = create_test_manifest();
        paid.access = Some(policy.clone());
        sign_capsule(&key, &mut paid, &content_hash).unwrap();
        let signed_text = serde_json::to_string(&paid).unwrap();
        let field =
            format!(r#""access":{{"chain":"base-mainnet","contract":"{contract}","item_id":"7"}}"#);
        assert!(signed_text.contains(&field), "{signed_text}");
        assert_eq!(verified(&paid), Some(key.verifying_key()));
        let parsed: CapsuleManifest = serde_json::from_str(&signed_text).unwrap();
        assert_eq!(verified(&parsed), Some(key.verifying_key()));

        // Each field changed, then the whole policy removed: refused.
        let mut changed = [paid.clone(), paid.clone(), paid.clone()];
        changed[0].access.as_mut().unwrap().chain = "base-sepolia".into();
        changed[1].access.as_mut().unwrap().contract = format!("0x{}", "cd".repeat(20));
        changed[2].access.as_mut().unwrap().item_id = "8".into();
        for manifest in &changed {
            assert_eq!(verified(manifest), None, "{:?}", manifest.access);
        }
        let mut removed = paid.clone();
        removed.access = None;
        assert_eq!(verified(&removed), None);

        // Whom the app believes is signed too: one witness exchanged, or all
        // of them taken away so that it believes its Home again.
        let witness = |name: &str| elastos_common::access_witness::AccessWitness {
            key: format!("did:key:{name}"),
            address: format!("https://{name}.example"),
        };
        let mut witnessed = create_test_manifest();
        witnessed.access = Some(elastos_common::AccessPolicy {
            witnesses: ["a", "b", "c"].map(witness).into(),
            ..policy.clone()
        });
        sign_capsule(&key, &mut witnessed, &content_hash).unwrap();
        assert_eq!(verified(&witnessed), Some(key.verifying_key()));
        for witnesses in [vec![], ["a", "b", "d"].map(witness).into()] {
            let mut changed = witnessed.clone();
            changed.access.as_mut().unwrap().witnesses = witnesses;
            assert_eq!(verified(&changed), None);
        }

        // Added to a manifest signed without it: refused.
        let mut free = create_test_manifest();
        sign_capsule(&key, &mut free, &content_hash).unwrap();
        assert_eq!(verified(&free), Some(key.verifying_key()));
        free.access = Some(policy);
        assert_eq!(verified(&free), None);
    }

    fn provider_manifest(pairs: &[(&str, &str)]) -> CapsuleManifest {
        let mut manifest = create_test_manifest();
        manifest.providers = Some(
            pairs
                .iter()
                .map(|(scheme, source)| (scheme.to_string(), source.to_string()))
                .collect(),
        );
        manifest
    }

    /// S0: the signing bytes put provider keys in map order.
    #[test]
    fn signed_multi_provider_manifest_verifies_after_a_parse() {
        let content = b"multi provider content";
        let manifest = provider_manifest(&[
            ("zeta", "z"),
            ("mu", "m"),
            ("beta", "b"),
            ("alpha", "a"),
            ("eta", "e"),
            ("kappa", "k"),
        ]);
        let signed_bytes = serde_json::to_string(&manifest).unwrap();
        assert!(signed_bytes.contains(
            r#""providers":{"alpha":"a","beta":"b","eta":"e","kappa":"k","mu":"m","zeta":"z"}"#
        ));
        let key = SigningKey::from_bytes(&[0x33; 32]);
        let mut message = Sha256::digest(signed_bytes.as_bytes()).to_vec();
        message.extend_from_slice(&hash_content(content));
        let mut parsed: CapsuleManifest = serde_json::from_str(&signed_bytes).unwrap();
        parsed.signature = Some(BASE64.encode(key.sign(&message).to_bytes()));
        let mut verifier = SignatureVerifier::new();
        verifier.add_trusted_key(key.verifying_key()).unwrap();
        assert!(verifier
            .verify_capsule(&parsed, &hash_content(content))
            .unwrap()
            .is_some());
    }

    /// S0-multi: a signature over a legacy hash order is refused; re-signing verifies.
    #[test]
    fn legacy_order_multi_provider_signature_is_refused_and_re_signs() {
        let content = b"legacy order content";
        let sorted =
            r#""providers":{"alpha":"a","beta":"b","eta":"e","kappa":"k","mu":"m","zeta":"z"}"#;
        let unsorted =
            r#""providers":{"zeta":"z","mu":"m","beta":"b","alpha":"a","eta":"e","kappa":"k"}"#;
        let manifest = provider_manifest(&[
            ("alpha", "a"),
            ("beta", "b"),
            ("eta", "e"),
            ("kappa", "k"),
            ("mu", "m"),
            ("zeta", "z"),
        ]);
        let legacy_bytes = serde_json::to_string(&manifest)
            .unwrap()
            .replace(sorted, unsorted);
        let key = SigningKey::from_bytes(&[0x34; 32]);
        let mut message = Sha256::digest(legacy_bytes.as_bytes()).to_vec();
        message.extend_from_slice(&hash_content(content));
        let mut parsed: CapsuleManifest = serde_json::from_str(&legacy_bytes).unwrap();
        parsed.signature = Some(BASE64.encode(key.sign(&message).to_bytes()));
        let mut verifier = SignatureVerifier::new();
        verifier.add_trusted_key(key.verifying_key()).unwrap();
        assert_eq!(
            verifier
                .verify_capsule(&parsed, &hash_content(content))
                .unwrap(),
            None
        );
        sign_capsule(&key, &mut parsed, &hash_content(content)).unwrap();
        assert!(verifier
            .verify_capsule(&parsed, &hash_content(content))
            .unwrap()
            .is_some());
    }
}
