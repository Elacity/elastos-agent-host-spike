use super::super::*;
use super::store::*;
use super::*;
use sha3::Keccak256;
use std::collections::BTreeSet;

#[cfg(test)]
mod exact_signed_transaction_tests {
    use super::*;
    use k256::ecdsa::SigningKey;

    fn trim_integer(bytes: &[u8]) -> &[u8] {
        let first = bytes
            .iter()
            .position(|byte| *byte != 0)
            .unwrap_or(bytes.len());
        &bytes[first..]
    }

    fn signing_key(byte: u8) -> SigningKey {
        SigningKey::from_bytes((&[byte; 32]).into()).unwrap()
    }

    fn address_for_key(key: &SigningKey) -> String {
        let point = key.verifying_key().to_encoded_point(false);
        let digest = Keccak256::digest(&point.as_bytes()[1..]);
        format!("0x{}", hex::encode(&digest[12..]))
    }

    fn sign_intent(intent: &Value, key: &SigningKey) -> String {
        let chain_id = intent["chain_id"].as_u64().unwrap();
        let nonce = exact_payload_quantity(intent, "nonce").unwrap();
        let gas_price = exact_payload_quantity(intent, "gas_price").unwrap();
        let gas_limit = exact_payload_quantity(intent, "gas_limit").unwrap();
        let to = exact_payload_bytes(intent, "to").unwrap();
        let value = exact_payload_quantity(intent, "value").unwrap();
        let data = exact_payload_bytes(intent, "data").unwrap();
        let chain_id_bytes = chain_id.to_be_bytes();
        let signing_payload = rlp_encode_list(&[
            rlp_encode_bytes(&nonce),
            rlp_encode_bytes(&gas_price),
            rlp_encode_bytes(&gas_limit),
            rlp_encode_bytes(&to),
            rlp_encode_bytes(&value),
            rlp_encode_bytes(&data),
            rlp_encode_bytes(trim_integer(&chain_id_bytes)),
            rlp_encode_bytes(&[]),
            rlp_encode_bytes(&[]),
        ]);
        let signing_hash = Keccak256::digest(signing_payload);
        let (signature, recovery_id) = key.sign_prehash_recoverable(&signing_hash).unwrap();
        let signature = signature.to_bytes();
        let v = chain_id * 2 + 35 + u64::from(recovery_id.to_byte());
        let v_bytes = v.to_be_bytes();
        let signed = rlp_encode_list(&[
            rlp_encode_bytes(&nonce),
            rlp_encode_bytes(&gas_price),
            rlp_encode_bytes(&gas_limit),
            rlp_encode_bytes(&to),
            rlp_encode_bytes(&value),
            rlp_encode_bytes(&data),
            rlp_encode_bytes(trim_integer(&v_bytes)),
            rlp_encode_bytes(trim_integer(&signature[..32])),
            rlp_encode_bytes(trim_integer(&signature[32..])),
        ]);
        format!("0x{}", hex::encode(signed))
    }

    fn effect_for_key(key: &SigningKey) -> RuntimeTransactionEffect {
        let address = address_for_key(key);
        let effect_id = format!("transaction-effect:sha256:{}", "a".repeat(64));
        let request_sha256 = "b".repeat(64);
        let account_id = format!("wallet:eip155:20:{address}");
        let authority = TransactionAuthorityBinding {
            principal_id: "principal:test".to_string(),
            session_id: "session:test".to_string(),
            proof_binding_id: Some("proof:test".to_string()),
            grant_id: "grant:test".to_string(),
            actor: BROWSER_CAPSULE_ID.to_string(),
            launch_id: "launch:test".to_string(),
        };
        let intent = json!({
            "schema": "elastos.chain.unsigned_transaction_intent/v1",
            "transaction_type": "eip155_legacy",
            "network": { "id": "esc-mainnet", "chain_id": 20 },
            "from": address,
            "to": "0x2222222222222222222222222222222222222222",
            "value": "0x1",
            "data": "0x",
            "chain_id": 20,
            "nonce": "0x1",
            "gas_price": "0x3b9aca00",
            "gas_limit": "0x5208",
            "requires_wallet_approval": true,
            "wallet_intent": "transaction_intent",
            "effect_id": effect_id,
            "source": BROWSER_TRANSACTION_SOURCE,
            "request_sha256": request_sha256,
            "account_id": account_id,
            "chain_namespace": "eip155:20",
            "principal_id": authority.principal_id,
            "session_id": authority.session_id,
            "proof_binding_id": authority.proof_binding_id,
            "grant_id": authority.grant_id,
            "launch_id": authority.launch_id,
            "requested_by_actor": authority.actor,
            "method": "eth_sendTransaction"
        });
        RuntimeTransactionEffect {
            schema: TRANSACTION_EFFECT_SCHEMA.to_string(),
            effect_id,
            source: BROWSER_TRANSACTION_SOURCE.to_string(),
            authority,
            request_sha256,
            request_binding: json!({}),
            approval_request_id: "wallet-request:test".to_string(),
            wallet_request_sha256: format!("request:sha256:{}", "c".repeat(64)),
            approval_expires_at: 2,
            approval_reason: "test exact signed transaction".to_string(),
            account_id,
            address,
            chain_namespace: "eip155:20".to_string(),
            network: "esc-mainnet".to_string(),
            intent,
            state: TransactionEffectState::ApprovalPending,
            approval_snapshot: None,
            signed_transaction: None,
            wallet_binding: None,
            wallet_transaction_hash: None,
            signed_result: None,
            receipt: None,
            external_fee_recovery: None,
            requested_audit_completed: false,
            projection_completed: false,
            completion_audit_completed: false,
            completion_error: None,
            finalized_creator_revert: false,
            stale_nonce_retired: false,
            created_at: 1,
            updated_at: 1,
        }
    }

    #[test]
    fn exact_eip155_signature_binds_reviewed_fields_signer_chain_and_hash() {
        let key = signing_key(0x11);
        let effect = effect_for_key(&key);
        let signed = sign_intent(&effect.intent, &key);
        let exact = validate_signed_evm_transaction_authority(&effect, &signed).unwrap();
        assert_eq!(exact.canonical, signed);
        assert_eq!(
            exact.transaction_hash,
            format!(
                "0x{}",
                hex::encode(Keccak256::digest(
                    hex::decode(signed.trim_start_matches("0x")).unwrap()
                ))
            )
        );
    }

    #[test]
    fn exact_eip155_signature_rejects_reviewed_value_substitution() {
        let key = signing_key(0x11);
        let mut effect = effect_for_key(&key);
        let signed = sign_intent(&effect.intent, &key);
        effect.intent["value"] = json!("0x2");
        let err = validate_signed_evm_transaction_authority(&effect, &signed).unwrap_err();
        assert!(err.to_string().contains("exact reviewed transaction"));
    }

    #[test]
    fn exact_eip155_signature_rejects_wrong_signer_and_chain() {
        let key = signing_key(0x11);
        let effect = effect_for_key(&key);
        let wrong_signer = sign_intent(&effect.intent, &signing_key(0x12));
        assert!(
            validate_signed_evm_transaction_authority(&effect, &wrong_signer)
                .unwrap_err()
                .to_string()
                .contains("signer")
        );

        let mut wrong_chain_intent = effect.intent.clone();
        wrong_chain_intent["chain_id"] = json!(21);
        let wrong_chain = sign_intent(&wrong_chain_intent, &key);
        assert!(
            validate_signed_evm_transaction_authority(&effect, &wrong_chain)
                .unwrap_err()
                .to_string()
                .contains("chain id")
        );
    }

    #[test]
    fn pre_hardening_v1_signed_effect_remains_restart_readable() {
        let key = signing_key(0x11);
        let mut effect = effect_for_key(&key);
        for field in [
            "effect_id",
            "source",
            "request_sha256",
            "account_id",
            "chain_namespace",
            "principal_id",
            "session_id",
            "proof_binding_id",
            "grant_id",
            "launch_id",
            "requested_by_actor",
            "method",
        ] {
            effect.intent.as_object_mut().unwrap().remove(field);
        }
        let signed = sign_intent(&effect.intent, &key);
        let exact = validate_signed_evm_transaction_authority(&effect, &signed).unwrap();
        effect.signed_transaction = Some(signed);
        effect.wallet_binding = Some(RuntimeTransactionWalletBinding::ManagedSigned {
            signed_transaction_sha256: exact.sha256,
        });
        effect.wallet_transaction_hash = Some(exact.transaction_hash);
        effect.state = TransactionEffectState::Signed;
        effect.validate(&effect.authority.principal_id).unwrap();
    }

    #[test]
    fn ethereum_integer_and_signature_canonicality_are_enforced() {
        assert!(canonical_unsigned_integer(&[], "nonce").is_ok());
        assert!(canonical_unsigned_integer(&[0], "nonce").is_err());
        let mut r = [0u8; 32];
        r[31] = 1;
        let mut high_s = [0u8; 32];
        high_s.copy_from_slice(
            &hex::decode("fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140")
                .unwrap(),
        );
        let signature = k256::ecdsa::Signature::from_scalars(r, high_s).unwrap();
        assert!(validate_low_s_signature(&signature).is_err());
    }

    #[test]
    fn update_stamp_reads_the_clock_once_and_never_precedes_creation() {
        // The creation stamp is `created_at`; the clock is already 30 s behind
        // it when the mutation starts and 60 s behind if a second read were
        // taken. The mutation must consume one value (its own read, clamped at
        // the creation stamp) and never observe the later scripted reading.
        let key = signing_key(0x11);
        let mut effect = effect_for_key(&key);
        let created_at = 1_800_000_000u64;
        effect.created_at = created_at;
        effect.updated_at = created_at;
        let clock =
            crate::test_clock::arm(created_at.saturating_sub(30), created_at.saturating_sub(60));
        stamp_effect_updated_at(&mut effect);
        let reads = crate::test_clock::reads();
        drop(clock);
        assert_eq!(reads, 1, "the mutation must read the clock once");
        assert_eq!(effect.updated_at, effect.created_at);
        effect.validate("principal:test").unwrap();
    }
}

#[cfg(test)]
mod approved_request_resume_tests {
    #[cfg(unix)]
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[cfg(unix)]
    use std::sync::{Arc, OnceLock};

    #[cfg(unix)]
    use async_trait::async_trait;
    #[cfg(unix)]
    use elastos_runtime::provider::{
        Provider, ProviderError, ProviderRegistry, ResourceRequest, ResourceResponse,
    };
    use elastos_wallet_contract::VerifiedWalletInvocationContext;
    #[cfg(unix)]
    use elastos_wallet_contract::{
        WalletProviderOperationV2, WalletProviderRequestV2, WalletProviderResponseV2,
        WalletResultV2,
    };
    use k256::ecdsa::SigningKey;
    #[cfg(unix)]
    use tokio::sync::Mutex;

    use super::*;

    #[test]
    fn transaction_read_path_spellings_use_fixed_response() {
        let mut shown = Vec::new();
        for text in [
            "prefix{/data/private}",
            "prefix</data/private>",
            "prefix|/data/private",
            "prefix@/data/private",
            "file://localhost/data/private",
        ] {
            let (status, message) = transaction_effect_read_error(anyhow::anyhow!(text));
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
            if message
                != "transaction request failed on this Runtime; the Runtime log has the cause"
            {
                shown.push(text);
            }
        }
        assert!(shown.is_empty(), "paths shown: {shown:?}");
        for kept in [
            "resource localhost://Users/person/Documents/a.txt",
            "Documents/a.txt needs recovery",
        ] {
            let (status, message) = transaction_effect_read_error(anyhow::anyhow!(kept));
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(
                message,
                format!("failed to read Runtime transaction effects: {kept}")
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn transaction_effect_damaged_store_keeps_guidance_without_disk_path() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_gateway_state(dir.path(), None);
        let principal = "principal:test";
        crate::auth::store_test_principal_root_protection(&state.data_dir, principal);
        let (root, uri, path) = transaction_effect_location(&state, principal).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::auth::write_principal_root_object(
            &state.data_dir,
            principal,
            &root,
            &uri,
            &path,
            b"{}",
        )
        .unwrap();
        let mut damaged = std::fs::read(&path).unwrap();
        damaged[9] = 0xff;
        std::fs::write(&path, &damaged).unwrap();
        let (status, message) = load_transaction_effect_store(&state, principal).unwrap_err();
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(
            !message.contains(&state.data_dir.display().to_string()),
            "{message}"
        );
        assert!(message.contains("upload it again in Library"), "{message}");
        assert_eq!(std::fs::read(path).unwrap(), damaged);
    }

    #[cfg(unix)]
    #[test]
    fn transaction_effect_raw_parse_error_uses_fixed_response() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_gateway_state(dir.path(), None);
        let (_, _, path) = transaction_effect_location(&state, "principal:test").unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"invalid JSON").unwrap();
        let (status, message) =
            load_transaction_effect_store(&state, "principal:test").unwrap_err();
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            message,
            "transaction request failed on this Runtime; the Runtime log has the cause"
        );
    }

    #[cfg(unix)]
    struct MockApprovedWalletProvider {
        approvals: Mutex<Vec<Value>>,
        list_mode: ApprovalListMode,
        list_calls: AtomicUsize,
        request_approval_calls: AtomicUsize,
        attach_calls: AtomicUsize,
        requests: Mutex<Vec<Value>>,
    }

    #[cfg(unix)]
    #[derive(Clone, Copy)]
    enum ApprovalListMode {
        Stored,
        Unavailable,
        Malformed,
    }

    #[cfg(unix)]
    impl MockApprovedWalletProvider {
        fn new(approvals: Vec<Value>) -> Self {
            Self {
                approvals: Mutex::new(approvals),
                list_mode: ApprovalListMode::Stored,
                list_calls: AtomicUsize::new(0),
                request_approval_calls: AtomicUsize::new(0),
                attach_calls: AtomicUsize::new(0),
                requests: Mutex::new(Vec::new()),
            }
        }

        fn unavailable_list(mut self) -> Self {
            self.list_mode = ApprovalListMode::Unavailable;
            self
        }

        fn malformed_list(mut self) -> Self {
            self.list_mode = ApprovalListMode::Malformed;
            self
        }

        fn build_approval(
            &self,
            wallet_request: &WalletProviderRequestV2,
        ) -> Result<Value, ProviderError> {
            let WalletProviderOperationV2::RequestApproval {
                account_id,
                chain_namespace,
                intent,
                resource,
                reason,
                payload,
                expires_at,
            } = &wallet_request.operation
            else {
                return Err(ProviderError::Provider(
                    "build_approval requires Wallet RequestApproval".to_string(),
                ));
            };
            let address = payload.get("from").and_then(Value::as_str).ok_or_else(|| {
                ProviderError::Provider(
                    "RequestApproval payload is missing its originating address".to_string(),
                )
            })?;
            let payload_hash = format!(
                "sha256:{}",
                runtime_transaction_request_sha256(payload)
                    .map_err(|err| ProviderError::Provider(err.to_string()))?
            );
            Ok(json!({
                "schema": "elastos.wallet.approval_request/v1",
                "request_id": wallet_request.request_id,
                "wallet_request_sha256": wallet_request.request_sha256,
                "authority_binding": wallet_request.session_binding,
                "status": "pending",
                "intent": intent,
                "requested_by_actor": wallet_request.authority.actor,
                "resource": resource,
                "reason": reason,
                "account_id": account_id,
                "chain_namespace": chain_namespace,
                "address": address,
                "proof_binding_id": wallet_request.authority.proof_binding_id,
                "payload_hash": payload_hash,
                "payload": payload,
                "principal_id": wallet_request.authority.principal_id,
                "session_id": wallet_request.authority.session_id,
                "launch_id": wallet_request.authority.launch_id,
                "created_at": wallet_request.issued_at,
                "expires_at": expires_at,
            }))
        }
    }

    #[cfg(unix)]
    #[async_trait]
    impl Provider for MockApprovedWalletProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider(
                "test wallet provider supports only raw operations".to_string(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["wallet"]
        }

        fn name(&self) -> &'static str {
            "mock-approved-wallet-provider"
        }

        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            self.requests.lock().await.push(request.clone());
            let wallet_request: WalletProviderRequestV2 =
                serde_json::from_value(request.get("request").cloned().ok_or_else(|| {
                    ProviderError::Provider("missing Wallet request".to_string())
                })?)
                .map_err(|err| ProviderError::Provider(err.to_string()))?;
            let data = match wallet_request.operation {
                WalletProviderOperationV2::RequestApproval {
                    ref account_id,
                    ref chain_namespace,
                    ref intent,
                    ref resource,
                    ref reason,
                    ref payload,
                    expires_at,
                } => {
                    self.request_approval_calls.fetch_add(1, Ordering::SeqCst);
                    let mut approvals = self.approvals.lock().await;
                    let approval = if let Some(existing) = approvals.iter().find(|approval| {
                        approval.get("request_id").and_then(Value::as_str)
                            == Some(wallet_request.request_id.as_str())
                    }) {
                        if existing.get("account_id").and_then(Value::as_str)
                            != Some(account_id.as_str())
                            || existing.get("chain_namespace").and_then(Value::as_str)
                                != Some(chain_namespace.as_str())
                            || existing.get("intent").and_then(Value::as_str)
                                != Some(intent.as_str())
                            || existing.get("resource").and_then(Value::as_str)
                                != Some(resource.as_str())
                            || existing.get("reason").and_then(Value::as_str)
                                != Some(reason.as_str())
                            || existing.get("payload") != Some(payload)
                            || existing.get("expires_at").and_then(Value::as_u64)
                                != Some(expires_at)
                            || existing
                                .get("wallet_request_sha256")
                                .and_then(Value::as_str)
                                != Some(wallet_request.request_sha256.as_str())
                            || existing.get("principal_id").and_then(Value::as_str)
                                != Some(wallet_request.authority.principal_id.as_str())
                            || existing.get("session_id").and_then(Value::as_str)
                                != Some(wallet_request.authority.session_id.as_str())
                            || existing.get("launch_id").and_then(Value::as_str)
                                != Some(wallet_request.authority.launch_id.as_str())
                        {
                            return Err(ProviderError::Provider(
                                "RequestApproval binding mismatch in exact approval test"
                                    .to_string(),
                            ));
                        }
                        existing.clone()
                    } else {
                        let approval = self.build_approval(&wallet_request)?;
                        approvals.push(approval.clone());
                        approval
                    };
                    json!({ "approval_request": approval })
                }
                WalletProviderOperationV2::ListApprovals { .. } => {
                    self.list_calls.fetch_add(1, Ordering::SeqCst);
                    match self.list_mode {
                        ApprovalListMode::Stored => {
                            let approvals = self.approvals.lock().await.clone();
                            json!({ "approval_requests": approvals })
                        }
                        ApprovalListMode::Unavailable => {
                            return Err(ProviderError::Provider(
                                "wallet approval list unavailable in exact approval test"
                                    .to_string(),
                            ));
                        }
                        ApprovalListMode::Malformed => {
                            json!({ "approval_requests": "malformed" })
                        }
                    }
                }
                WalletProviderOperationV2::AttachValidatedChainOutcome { ref outcome } => {
                    self.attach_calls.fetch_add(1, Ordering::SeqCst);
                    let approvals = self.approvals.lock().await;
                    if let Some(existing) = approvals
                        .iter()
                        .find(|approval| approval["request_id"] == outcome.approval_request_id)
                    {
                        if let Some(recorded) = existing
                            .get("validated_chain_outcome")
                            .filter(|value| !value.is_null())
                        {
                            let stored: ValidatedChainOutcomeV1 =
                                serde_json::from_value(recorded.clone()).unwrap();
                            if &stored != outcome {
                                return Err(ProviderError::Provider(
                                    "validated Chain outcome substitution was rejected".into(),
                                ));
                            }
                        }
                    }
                    json!({ "attached": true })
                }
                _ => {
                    return Err(ProviderError::Provider(
                        "unsupported Wallet operation in approved resume test".to_string(),
                    ));
                }
            };
            Ok(json!({
                "status": "ok",
                "data": serde_json::to_value(WalletProviderResponseV2::for_request(
                    &wallet_request,
                    WalletResultV2::Ok { data },
                ))
                .map_err(|err| ProviderError::Provider(err.to_string()))?,
            }))
        }
    }

    #[cfg(unix)]
    struct MockBroadcastChainProvider {
        expected_network: String,
        expected_hash: String,
        calls: AtomicUsize,
        requests: Mutex<Vec<Value>>,
    }

    #[cfg(unix)]
    impl MockBroadcastChainProvider {
        fn new(expected_network: String, expected_hash: String) -> Self {
            Self {
                expected_network,
                expected_hash,
                calls: AtomicUsize::new(0),
                requests: Mutex::new(Vec::new()),
            }
        }
    }

    #[cfg(unix)]
    #[async_trait]
    impl Provider for MockBroadcastChainProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider(
                "test chain provider supports only raw operations".to_string(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["chain"]
        }

        fn name(&self) -> &'static str {
            "mock-broadcast-chain-provider"
        }

        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            self.requests.lock().await.push(request.clone());
            if request.get("op").and_then(Value::as_str) != Some("broadcast_transaction") {
                return Err(ProviderError::Provider(
                    "unexpected Chain operation in approved resume test".to_string(),
                ));
            }
            if request.get("network").and_then(Value::as_str)
                != Some(self.expected_network.as_str())
            {
                return Err(ProviderError::Provider(
                    "unexpected Chain network in approved resume test".to_string(),
                ));
            }
            let signed_transaction = request
                .get("signed_transaction")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ProviderError::Provider(
                        "missing signed transaction in approved resume test".to_string(),
                    )
                })?;
            let raw = hex::decode(signed_transaction.trim_start_matches("0x"))
                .map_err(|err| ProviderError::Provider(err.to_string()))?;
            let observed_hash = format!("0x{}", hex::encode(Keccak256::digest(raw)));
            if !observed_hash.eq_ignore_ascii_case(&self.expected_hash) {
                return Err(ProviderError::Provider(
                    "unexpected broadcast hash in approved resume test".to_string(),
                ));
            }
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(json!({
                "schema": "elastos.chain.broadcast_receipt/v1",
                "network": self.expected_network,
                "transaction_hash": self.expected_hash,
                "receipt": {
                    "transactionHash": self.expected_hash,
                }
            }))
        }
    }

    #[cfg(unix)]
    struct MockPrepareChainProvider {
        expected_request: RuntimeTransactionRequest,
        intent: Value,
        calls: AtomicUsize,
        requests: Mutex<Vec<Value>>,
    }

    #[cfg(unix)]
    impl MockPrepareChainProvider {
        fn new(expected_request: RuntimeTransactionRequest, intent: Value) -> Self {
            Self {
                expected_request,
                intent,
                calls: AtomicUsize::new(0),
                requests: Mutex::new(Vec::new()),
            }
        }
    }

    #[cfg(unix)]
    #[async_trait]
    impl Provider for MockPrepareChainProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider(
                "test chain provider supports only raw operations".to_string(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["chain"]
        }

        fn name(&self) -> &'static str {
            "mock-prepare-chain-provider"
        }

        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            self.requests.lock().await.push(request.clone());
            if request.get("op").and_then(Value::as_str) != Some("prepare_transaction") {
                return Err(ProviderError::Provider(
                    "unexpected Chain operation in exact approval test".to_string(),
                ));
            }
            if request.get("network").and_then(Value::as_str)
                != Some(self.expected_request.network.as_str())
                || !request
                    .get("from")
                    .and_then(Value::as_str)
                    .is_some_and(|from| from.eq_ignore_ascii_case(&self.expected_request.address))
                || !request
                    .get("to")
                    .and_then(Value::as_str)
                    .is_some_and(|to| to.eq_ignore_ascii_case(&self.expected_request.to))
                || request.get("value").and_then(Value::as_str)
                    != Some(self.expected_request.value.as_str())
                || request.get("data").and_then(Value::as_str)
                    != Some(self.expected_request.data.as_str())
            {
                return Err(ProviderError::Provider(
                    "prepare_transaction request binding mismatch in exact approval test"
                        .to_string(),
                ));
            }
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.intent.clone())
        }
    }

    #[cfg(unix)]
    fn test_gateway_state(
        root: &std::path::Path,
        provider_registry: Option<Arc<ProviderRegistry>>,
    ) -> GatewayState {
        let data_dir = root.join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        for principal_id in ["principal:test", "principal:other"] {
            if crate::auth::principal_stored_localhost_root(Some(&data_dir), principal_id).is_err()
            {
                crate::auth::store_test_human_principal(&data_dir, principal_id);
            }
        }
        GatewayState {
            provider_registry,
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: Arc::new(OnceLock::new()),
            cache_dir: root.join("cache"),
            data_dir,
        }
    }

    #[cfg(unix)]
    #[test]
    fn r4_transaction_effect_location_uses_resolved_root() {
        use crate::auth::r4_fixture::{store, AGENT_ROOT, HUMAN_ROOT, ID};
        use crate::auth::PrincipalKind;
        let dir = tempfile::tempdir().unwrap();
        let state = test_gateway_state(dir.path(), None);
        assert_eq!(
            load_transaction_effect_store(&state, ID).unwrap_err().1,
            "Wallet authority principal root unresolved"
        );
        for (kind, expected) in [
            (PrincipalKind::Agent, AGENT_ROOT),
            (PrincipalKind::Human, HUMAN_ROOT),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let state = test_gateway_state(dir.path(), None);
            std::fs::create_dir_all(&state.data_dir).unwrap();
            store(&state.data_dir, kind);
            let (actual, uri, path) =
                transaction_effect_location(&state, crate::auth::r4_fixture::principal_id(kind))
                    .unwrap();
            assert_eq!(actual, expected, "R4 transaction effect root");
            assert_eq!(
                uri,
                format!("{expected}/.AppData/ElastOS/Runtime/transaction-effects-v2.json")
            );
            assert_eq!(
                path,
                rooted_localhost_fs_path(&state.data_dir, &uri).unwrap()
            );
            assert!(load_transaction_effect_store(
                &state,
                crate::auth::r4_fixture::principal_id(kind)
            )
            .unwrap()
            .effects
            .is_empty());
        }
    }

    /// A persisted Browser transaction authority reaches the Browser internet
    /// check only with its principal's stored root. With no stored record it
    /// is refused first: the reason names the root, not the internet
    /// permission, and nothing under the id-rule folder is read or written.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_browser_transaction_authority_with_no_stored_root_is_refused_first() {
        use crate::auth::r4_fixture::{HUMAN_ROOT, ID};
        let dir = tempfile::tempdir().unwrap();
        let state = test_gateway_state(dir.path(), Some(Arc::new(ProviderRegistry::new())));
        // Real bytes where the principal-id rule would point.
        let decoy = rooted_localhost_fs_path(
            &state.data_dir,
            &format!("{HUMAN_ROOT}/.AppData/ElastOS/Runtime/transaction-effects.json"),
        )
        .unwrap();
        std::fs::create_dir_all(decoy.parent().unwrap()).unwrap();
        std::fs::write(&decoy, b"decoy").unwrap();
        let authority = TransactionAuthorityBinding {
            principal_id: ID.to_string(),
            session_id: "auth:r4".to_string(),
            proof_binding_id: Some("proof:r4".to_string()),
            grant_id: "grant:r4".to_string(),
            actor: BROWSER_CAPSULE_ID.to_string(),
            launch_id: "launch:r4".to_string(),
        };
        let (status, reason) = transaction_chain_data(&state, &authority, json!({}))
            .await
            .unwrap_err();
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(reason, "Wallet authority principal root unresolved");
        assert!(crate::auth::principal_object_io::reads(&state.data_dir).is_empty());
        assert!(crate::auth::principal_object_io::writes(&state.data_dir).is_empty());
        assert_eq!(std::fs::read(&decoy).unwrap(), b"decoy");
    }

    fn test_authority(
        principal_id: &str,
        session_id: &str,
        actor: &str,
        launch_id: &str,
    ) -> RuntimeWalletAuthority {
        RuntimeWalletAuthority::from_verified_context(
            VerifiedWalletInvocationContext::new(
                principal_id,
                session_id,
                Some("proof:test".to_string()),
                "grant:test",
                actor,
                launch_id,
            )
            .unwrap(),
            crate::auth::PrincipalKind::Human,
        )
    }

    fn trim_integer(bytes: &[u8]) -> &[u8] {
        let first = bytes
            .iter()
            .position(|byte| *byte != 0)
            .unwrap_or(bytes.len());
        &bytes[first..]
    }

    fn address_for_key(key: &SigningKey) -> String {
        let point = key.verifying_key().to_encoded_point(false);
        let digest = Keccak256::digest(&point.as_bytes()[1..]);
        format!("0x{}", hex::encode(&digest[12..]))
    }

    fn sign_intent(intent: &Value, key: &SigningKey) -> (String, String, String) {
        let chain_id = intent["chain_id"].as_u64().unwrap();
        let nonce = exact_payload_quantity(intent, "nonce").unwrap();
        let gas_price = exact_payload_quantity(intent, "gas_price").unwrap();
        let gas_limit = exact_payload_quantity(intent, "gas_limit").unwrap();
        let to = exact_payload_bytes(intent, "to").unwrap();
        let value = exact_payload_quantity(intent, "value").unwrap();
        let data = exact_payload_bytes(intent, "data").unwrap();
        let chain_id_bytes = chain_id.to_be_bytes();
        let signing_payload = rlp_encode_list(&[
            rlp_encode_bytes(&nonce),
            rlp_encode_bytes(&gas_price),
            rlp_encode_bytes(&gas_limit),
            rlp_encode_bytes(&to),
            rlp_encode_bytes(&value),
            rlp_encode_bytes(&data),
            rlp_encode_bytes(trim_integer(&chain_id_bytes)),
            rlp_encode_bytes(&[]),
            rlp_encode_bytes(&[]),
        ]);
        let signing_hash = Keccak256::digest(signing_payload);
        let (signature, recovery_id) = key.sign_prehash_recoverable(&signing_hash).unwrap();
        let signature = signature.to_bytes();
        let v = chain_id * 2 + 35 + u64::from(recovery_id.to_byte());
        let v_bytes = v.to_be_bytes();
        let signed = rlp_encode_list(&[
            rlp_encode_bytes(&nonce),
            rlp_encode_bytes(&gas_price),
            rlp_encode_bytes(&gas_limit),
            rlp_encode_bytes(&to),
            rlp_encode_bytes(&value),
            rlp_encode_bytes(&data),
            rlp_encode_bytes(trim_integer(&v_bytes)),
            rlp_encode_bytes(trim_integer(&signature[..32])),
            rlp_encode_bytes(trim_integer(&signature[32..])),
        ]);
        let canonical = format!("0x{}", hex::encode(&signed));
        let transaction_hash = format!("0x{}", hex::encode(Keccak256::digest(&signed)));
        let sha256 = format!("sha256:{}", hex::encode(Sha256::digest(&signed)));
        (canonical, transaction_hash, sha256)
    }

    fn approved_resume_fixture(
        authority: &RuntimeWalletAuthority,
    ) -> (
        RuntimeTransactionRequest,
        RuntimeTransactionEffect,
        Value,
        String,
    ) {
        let key = SigningKey::from_bytes((&[0x31; 32]).into()).unwrap();
        let address = address_for_key(&key);
        let request_sha256 = runtime_transaction_request_sha256(&json!({
            "domain": "resume-test",
            "binding": "creator-mint",
        }))
        .unwrap();
        let effect_id = runtime_transaction_effect_id(
            NATIVE_TRANSACTION_SOURCE,
            authority,
            &json!({
                "approval_request_id": "wallet-request:resume-approved",
                "request_sha256": request_sha256,
            }),
        )
        .unwrap();
        let request = RuntimeTransactionRequest {
            source: NATIVE_TRANSACTION_SOURCE,
            effect_id: effect_id.clone(),
            request_sha256: request_sha256.clone(),
            account_id: format!("wallet:eip155:8453:{address}"),
            address: address.clone(),
            chain_namespace: "eip155:8453".to_string(),
            network: "base-mainnet".to_string(),
            to: "0x2222222222222222222222222222222222222222".to_string(),
            value: "0x0".to_string(),
            data: "0x1234".to_string(),
            approval_reason: "Creator mint approval".to_string(),
            metadata: json!({ "flow": "protected-content-creator-mint" }),
        };
        let intent = json!({
            "schema": "elastos.chain.unsigned_transaction_intent/v1",
            "transaction_type": "eip155_legacy",
            "network": { "id": "base-mainnet", "chain_id": 8453 },
            "from": address,
            "to": request.to,
            "value": request.value,
            "data": request.data,
            "chain_id": 8453,
            "nonce": "0x1",
            "gas_price": "0x3b9aca00",
            "gas_limit": "0x5208",
            "requires_wallet_approval": true,
            "wallet_intent": "transaction_intent",
            "method": "eth_sendTransaction"
        });
        let now = now_ts();
        let approval_request_id = wallet_request_id(&effect_id, "approval");
        let mut effect = RuntimeTransactionEffect {
            schema: TRANSACTION_EFFECT_SCHEMA.to_string(),
            effect_id,
            source: NATIVE_TRANSACTION_SOURCE.to_string(),
            authority: transaction_authority(authority),
            request_sha256,
            request_binding: transaction_request_binding(&request),
            approval_request_id,
            wallet_request_sha256: format!("request:sha256:{}", "f".repeat(64)),
            approval_expires_at: now.saturating_add(600),
            approval_reason: request.approval_reason.clone(),
            account_id: request.account_id.clone(),
            address: request.address.clone(),
            chain_namespace: request.chain_namespace.clone(),
            network: request.network.clone(),
            intent,
            state: TransactionEffectState::ApprovalPending,
            approval_snapshot: None,
            signed_transaction: None,
            wallet_binding: None,
            wallet_transaction_hash: None,
            signed_result: None,
            receipt: None,
            external_fee_recovery: None,
            requested_audit_completed: false,
            projection_completed: false,
            completion_audit_completed: false,
            completion_error: None,
            finalized_creator_revert: false,
            stale_nonce_retired: false,
            created_at: now,
            updated_at: now,
        };
        effect.wallet_request_sha256 = wallet_operation_request_sha256(
            authority,
            &effect.approval_request_id,
            transaction_approval_operation(&effect),
        )
        .unwrap();
        let (signed_transaction, transaction_hash, signed_sha256) =
            sign_intent(&effect.intent, &key);
        let approval = json!({
            "schema": "elastos.wallet.approval_request/v1",
            "request_id": effect.approval_request_id,
            "wallet_request_sha256": effect.wallet_request_sha256,
            "principal_id": effect.authority.principal_id,
            "session_id": effect.authority.session_id,
            "launch_id": effect.authority.launch_id,
            "account_id": effect.account_id,
            "chain_namespace": effect.chain_namespace,
            "address": effect.address,
            "intent": "transaction_intent",
            "requested_by_actor": effect.authority.actor,
            "resource": format!("elastos://chain/{}/broadcast_transaction", effect.network),
            "reason": effect.approval_reason,
            "payload": effect.intent,
            "payload_hash": format!("sha256:{}", "a".repeat(64)),
            "authority_binding": "authority-binding:test",
            "created_at": effect.created_at,
            "expires_at": effect.approval_expires_at,
            "status": "completed",
            "signed_result": {
                "schema": "elastos.wallet.signed-transaction-result/v1",
                "request_id": effect.approval_request_id,
                "method": "eth_sendTransaction",
                "chain_namespace": effect.chain_namespace,
                "signer": effect.address,
                "payload_hash": format!("sha256:{}", "a".repeat(64)),
                "signed_transaction": signed_transaction,
                "transaction_hash": transaction_hash,
            }
        });
        effect.approval_snapshot = Some(approval.clone());
        effect.wallet_binding = Some(RuntimeTransactionWalletBinding::ManagedSigned {
            signed_transaction_sha256: signed_sha256,
        });
        effect.wallet_transaction_hash = Some(transaction_hash.clone());
        effect.signed_result = approval.get("signed_result").cloned();
        effect.wallet_binding = None;
        effect.wallet_transaction_hash = None;
        effect.signed_result = None;
        (request, effect, approval, transaction_hash)
    }

    #[cfg(unix)]
    fn exact_resume_fixture(
        authority: &RuntimeWalletAuthority,
    ) -> (
        RuntimeTransactionRequest,
        RuntimeTransactionEffect,
        Value,
        String,
    ) {
        let key = SigningKey::from_bytes((&[0x41; 32]).into()).unwrap();
        let address = address_for_key(&key);
        let request_sha256 = runtime_transaction_request_sha256(&json!({
            "domain": "exact-resume-test",
            "binding": "creator-mint",
        }))
        .unwrap();
        let mut request = RuntimeTransactionRequest {
            source: NATIVE_TRANSACTION_SOURCE,
            effect_id: String::new(),
            request_sha256: request_sha256.clone(),
            account_id: format!("wallet:eip155:8453:{address}"),
            address: address.clone(),
            chain_namespace: "eip155:8453".to_string(),
            network: "base-mainnet".to_string(),
            to: "0x2222222222222222222222222222222222222222".to_string(),
            value: "0x0".to_string(),
            data: "0x1234".to_string(),
            approval_reason: "Creator mint approval".to_string(),
            metadata: json!({ "flow": "protected-content-creator-mint" }),
        };
        let request_binding = transaction_request_binding(&request);
        request.effect_id = exact_runtime_transaction_effect_id(
            NATIVE_TRANSACTION_SOURCE,
            authority.verified_context().principal_id(),
            &request.request_sha256,
            &request_binding,
        )
        .unwrap();
        let mut intent = json!({
            "schema": "elastos.chain.unsigned_transaction_intent/v1",
            "transaction_type": "eip155_legacy",
            "network": { "id": "base-mainnet", "chain_id": 8453 },
            "from": address,
            "to": request.to,
            "value": request.value,
            "data": request.data,
            "chain_id": 8453,
            "nonce": "0x1",
            "gas_price": "0x3b9aca00",
            "gas_limit": "0x5208",
            "requires_wallet_approval": true,
            "wallet_intent": "transaction_intent",
            "method": "wallet_send"
        });
        bind_transaction_intent_runtime_context(&mut intent, &request, authority, true).unwrap();
        let now = now_ts();
        let approval_request_id = wallet_request_id(&request.effect_id, "approval");
        let mut effect = RuntimeTransactionEffect {
            schema: TRANSACTION_EFFECT_SCHEMA.to_string(),
            effect_id: request.effect_id.clone(),
            source: NATIVE_TRANSACTION_SOURCE.to_string(),
            authority: transaction_authority(authority),
            request_sha256,
            request_binding,
            approval_request_id,
            wallet_request_sha256: String::new(),
            approval_expires_at: now.saturating_add(600),
            approval_reason: request.approval_reason.clone(),
            account_id: request.account_id.clone(),
            address: request.address.clone(),
            chain_namespace: request.chain_namespace.clone(),
            network: request.network.clone(),
            intent,
            state: TransactionEffectState::Prepared,
            approval_snapshot: None,
            signed_transaction: None,
            wallet_binding: None,
            wallet_transaction_hash: None,
            signed_result: None,
            receipt: None,
            external_fee_recovery: None,
            requested_audit_completed: false,
            projection_completed: false,
            completion_audit_completed: false,
            completion_error: None,
            finalized_creator_revert: false,
            stale_nonce_retired: false,
            created_at: now,
            updated_at: now,
        };
        effect.wallet_request_sha256 = wallet_operation_request_sha256(
            authority,
            &effect.approval_request_id,
            transaction_approval_operation(&effect),
        )
        .unwrap();
        let (signed_transaction, transaction_hash, _signed_sha256) =
            sign_intent(&effect.intent, &key);
        let approval = json!({
            "schema": "elastos.wallet.approval_request/v1",
            "request_id": effect.approval_request_id,
            "wallet_request_sha256": effect.wallet_request_sha256,
            "principal_id": effect.authority.principal_id,
            "session_id": effect.authority.session_id,
            "launch_id": effect.authority.launch_id,
            "account_id": effect.account_id,
            "chain_namespace": effect.chain_namespace,
            "address": effect.address,
            "intent": "transaction_intent",
            "requested_by_actor": effect.authority.actor,
            "resource": format!("elastos://chain/{}/broadcast_transaction", effect.network),
            "reason": effect.approval_reason,
            "payload": effect.intent,
            "payload_hash": format!("sha256:{}", "b".repeat(64)),
            "authority_binding": "authority-binding:test",
            "created_at": effect.created_at,
            "expires_at": effect.approval_expires_at,
            "status": "completed",
            "signed_result": {
                "schema": "elastos.wallet.signed-transaction-result/v1",
                "request_id": effect.approval_request_id,
                "method": "eth_sendTransaction",
                "chain_namespace": effect.chain_namespace,
                "signer": effect.address,
                "payload_hash": format!("sha256:{}", "b".repeat(64)),
                "signed_transaction": signed_transaction,
                "transaction_hash": transaction_hash,
            }
        });
        (request, effect, approval, transaction_hash)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn exact_transaction_approval_creates_once_and_pending_resume_reuses_same_approval() {
        let root = tempfile::tempdir().unwrap();
        let create_authority = test_authority(
            "principal:test",
            "session:create",
            "library",
            "launch:create",
        );
        let resumed_authority = test_authority(
            "principal:test",
            "session:resumed",
            "system",
            "launch:resumed",
        );
        let (request, effect, mut approval, _hash) = exact_resume_fixture(&create_authority);
        approval["status"] = json!("pending");
        approval.as_object_mut().unwrap().remove("signed_result");
        let wallet = Arc::new(MockApprovedWalletProvider::new(vec![]));
        let chain = Arc::new(MockPrepareChainProvider::new(
            request.clone(),
            effect.intent.clone(),
        ));
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider("wallet", wallet.clone())
            .await
            .unwrap();
        registry
            .register_sub_provider("chain", chain.clone())
            .await
            .unwrap();
        let state = test_gateway_state(root.path(), Some(registry));

        let created =
            ensure_exact_runtime_transaction_approval(&state, &create_authority, request.clone())
                .await
                .unwrap();
        assert_eq!(created.effect_id, request.effect_id);
        assert_eq!(
            created
                .approval_request
                .get("request_id")
                .and_then(Value::as_str),
            Some(wallet_request_id(&request.effect_id, "approval").as_str())
        );

        let resumed =
            ensure_exact_runtime_transaction_approval(&state, &resumed_authority, request.clone())
                .await
                .unwrap();
        assert_eq!(resumed.effect_id, request.effect_id);
        assert_eq!(resumed.approval_request, created.approval_request);
        assert_eq!(wallet.list_calls.load(Ordering::SeqCst), 1);
        assert_eq!(wallet.request_approval_calls.load(Ordering::SeqCst), 1);
        assert_eq!(chain.calls.load(Ordering::SeqCst), 1);

        let persisted = load_transaction_effect_store(&state, "principal:test").unwrap();
        assert_eq!(persisted.effects.len(), 1);
        assert_eq!(
            persisted.effects[0].state,
            TransactionEffectState::ApprovalPending
        );
        assert_eq!(persisted.effects[0].authority.session_id, "session:create");
        assert_eq!(
            persisted.effects[0].approval_request_id,
            wallet_request_id(&request.effect_id, "approval")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn waiting_walletconnect_handoff_stays_in_connector_past_expiry() {
        let root = tempfile::tempdir().unwrap();
        let authority = test_authority(
            "principal:test",
            "session:create",
            "creator",
            "launch:create",
        );
        let (_, mut effect, mut approval, _) = exact_resume_fixture(&authority);
        effect.state = TransactionEffectState::ApprovalPending;
        effect.approval_expires_at = now_ts() - 1;
        effect.wallet_request_sha256 = wallet_operation_request_sha256(
            &authority,
            &effect.approval_request_id,
            transaction_approval_operation(&effect),
        )
        .unwrap();
        approval["status"] = json!("approved");
        approval["connector_id"] = json!("wallet-walletconnect");
        approval["approved_at"] = json!(now_ts() - 2);
        approval["expires_at"] = json!(effect.approval_expires_at);
        approval["wallet_request_sha256"] = json!(effect.wallet_request_sha256);
        approval["signed_result"] = Value::Null;
        effect.approval_snapshot = Some(approval.clone());
        let wallet = Arc::new(MockApprovedWalletProvider::new(vec![approval]));
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider("wallet", wallet.clone())
            .await
            .unwrap();
        let state = test_gateway_state(root.path(), Some(registry));
        let mut store = RuntimeTransactionEffectStore::empty("principal:test");
        let effect_id = effect.effect_id.clone();
        store.effects.push(effect);
        save_transaction_effect_store(&state, &store).unwrap();
        assert_eq!(
            runtime_transaction_effect_progress(&state, &authority, &effect_id)
                .await
                .unwrap(),
            RuntimeTransactionEffectProgress::InConnector("wallet-walletconnect".into())
        );
        // It may be started over only while it is known that nothing was sent.
        // A hash says that it was, also after its owner gave it up.
        let closed = RuntimeTransactionEffectProgress::ClosedWithoutSignature;
        let signed = RuntimeTransactionEffectProgress::Signed;
        let waits = RuntimeTransactionEffectProgress::InConnector("wallet-walletconnect".into());
        // Its owner's word lets them start over, and it stays not known.
        let unknown = RuntimeTransactionEffectProgress::HandoffExpired;
        for (reason, outcome, hash, expected) in [
            (
                elastos_wallet_contract::CONNECTOR_DECLINED_REASON,
                json!("declined"),
                None,
                &closed,
            ),
            (
                elastos_wallet_contract::CONNECTOR_NOT_ASKED_REASON,
                json!("declined"),
                None,
                &closed,
            ),
            (
                elastos_wallet_contract::OWNER_SAYS_NOT_SENT_REASON,
                json!("declined"),
                None,
                &unknown,
            ),
            (
                elastos_wallet_contract::OWNER_SAYS_NOT_SENT_REASON,
                json!("declined"),
                Some("0xaa"),
                &signed,
            ),
            (
                elastos_wallet_contract::WALLETCONNECT_DISMISSAL_REASON,
                Value::Null,
                None,
                &waits,
            ),
            (
                elastos_wallet_contract::WALLETCONNECT_DISMISSAL_REASON,
                Value::Null,
                Some("0xaa"),
                &signed,
            ),
        ] {
            {
                let mut approvals = wallet.approvals.lock().await;
                approvals[0]["status"] = json!("rejected");
                approvals[0]["rejection_reason"] = json!(reason);
                approvals[0]["wallet_outcome"] = outcome;
                approvals[0]["signed_result"] =
                    json!(hash.map(|hash| json!({"transaction_hash": hash})));
            }
            assert_eq!(
                &runtime_transaction_effect_progress(&state, &authority, &effect_id)
                    .await
                    .unwrap(),
                expected,
                "{reason}, hash {hash:?}"
            );
        }
        assert_eq!(wallet.request_approval_calls.load(Ordering::SeqCst), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn expired_connector_handoff_stops_mint_and_buy_without_renewal() {
        use super::super::gateway_provider_proxy::complete_runtime_custody_purchase_stage;

        let message = "This request expired. Your wallet may still have sent the transaction. Check your wallet before starting a new request.";
        for connector in ["wallet-metamask", "wallet-unisat"] {
            let root = tempfile::tempdir().unwrap();
            let authority = test_authority(
                "principal:test",
                "session:create",
                "library",
                "launch:create",
            );
            let (request, mut effect, mut approval, _hash) = exact_resume_fixture(&authority);
            effect.state = TransactionEffectState::ApprovalPending;
            effect.requested_audit_completed = true;
            effect.approval_expires_at = now_ts() - 1;
            effect.wallet_request_sha256 = wallet_operation_request_sha256(
                &authority,
                &effect.approval_request_id,
                transaction_approval_operation(&effect),
            )
            .unwrap();
            approval["status"] = json!("expired");
            approval["approved_at"] = json!(now_ts() - 2);
            approval["connector_id"] = json!(connector);
            approval["expires_at"] = json!(effect.approval_expires_at);
            approval["wallet_request_sha256"] = json!(effect.wallet_request_sha256);
            approval.as_object_mut().unwrap().remove("signed_result");
            effect.approval_snapshot = Some(approval.clone());
            let wallet = Arc::new(MockApprovedWalletProvider::new(vec![approval]));
            let mut fresh = request.clone();
            fresh.request_sha256 =
                runtime_transaction_request_sha256(&json!({ "new": true })).unwrap();
            fresh.effect_id = exact_runtime_transaction_effect_id(
                fresh.source,
                authority.verified_context().principal_id(),
                &fresh.request_sha256,
                &transaction_request_binding(&fresh),
            )
            .unwrap();
            let chain = Arc::new(MockPrepareChainProvider::new(
                fresh.clone(),
                effect.intent.clone(),
            ));
            let registry = Arc::new(ProviderRegistry::new());
            registry
                .register_sub_provider("wallet", wallet.clone())
                .await
                .unwrap();
            registry
                .register_sub_provider("chain", chain.clone())
                .await
                .unwrap();
            let state = test_gateway_state(root.path(), Some(registry));
            let mut store = RuntimeTransactionEffectStore::empty("principal:test");
            store.effects.push(effect);
            save_transaction_effect_store(&state, &store).unwrap();
            let before = serde_json::to_value(&store).unwrap();

            // Creator settles an existing handoff without republishing metadata.
            assert!(!runtime_transaction_effect_approval_lapsed(
                &state,
                &authority,
                &request.effect_id
            )
            .await
            .unwrap());
            let error = complete_runtime_transaction_effect(
                &state,
                &authority,
                RuntimeTransactionLookup::ApprovalId(&store.effects[0].approval_request_id),
                Some(&request),
                None,
            )
            .await
            .unwrap_err();
            assert_eq!(error, (StatusCode::BAD_REQUEST, message.to_string()));
            // Creator propagates this exact approval error to its failure view.
            let error =
                ensure_exact_runtime_transaction_approval(&state, &authority, request.clone())
                    .await
                    .unwrap_err();
            assert_eq!(error, (StatusCode::CONFLICT, message.to_string()));
            let outcome = complete_runtime_custody_purchase_stage(&state, &authority, &request)
                .await
                .unwrap();
            assert!(matches!(outcome, super::super::gateway_provider_proxy::RuntimeCustodyPurchaseStageOutcome::AwaitingExternalWalletResult));
            assert_eq!(wallet.request_approval_calls.load(Ordering::SeqCst), 0);
            assert_eq!(chain.calls.load(Ordering::SeqCst), 0);
            assert_eq!(
                serde_json::to_value(
                    load_transaction_effect_store(&state, "principal:test").unwrap()
                )
                .unwrap(),
                before
            );
            // History pruning also cannot recreate this effect's old approval.
            wallet.approvals.lock().await.clear();
            assert!(
                ensure_exact_runtime_transaction_approval(&state, &authority, request)
                    .await
                    .is_err()
            );
            assert_eq!(wallet.request_approval_calls.load(Ordering::SeqCst), 0);
            let accepted = ensure_exact_runtime_transaction_approval(&state, &authority, fresh)
                .await
                .unwrap();
            assert_eq!(accepted.approval_request["status"], "pending");
            assert_eq!(wallet.request_approval_calls.load(Ordering::SeqCst), 1);
            assert_eq!(chain.calls.load(Ordering::SeqCst), 1);
        }
    }

    /// Home asked Wallet, and Wallet has nothing of it any more. Once its time is
    /// over it ends, so its person can start another one, and nothing asks for it
    /// again. Until then it can wait in another sign-in, and it stays as it is.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_request_that_wallet_forgot_ends_once_its_time_is_over() {
        use super::super::gateway_provider_proxy::{
            complete_runtime_custody_purchase_stage, RuntimeCustodyPurchaseStageOutcome as Outcome,
        };

        let expired = "This request expired. Your wallet may still have sent the transaction. Check your wallet before starting a new request.";
        for (asked, copied, over) in [
            (true, true, true),
            // Wallet gave no answer, or Home stopped before it noted that.
            (true, false, true),
            // Home stopped before it asked Wallet at all.
            (false, false, true),
            (true, true, false),
        ] {
            let case = format!("asked {asked}, copied {copied}, over {over}");
            let root = tempfile::tempdir().unwrap();
            let app = test_authority("principal:test", "session:now", "library", "launch:one");
            let (request, mut effect, mut approval, _) = exact_resume_fixture(&app);
            effect.requested_audit_completed = asked;
            if copied {
                approval["status"] = json!("pending");
                approval["connector_id"] = json!("wallet-metamask");
                approval.as_object_mut().unwrap().remove("signed_result");
                effect.approval_snapshot = Some(approval);
                effect.state = TransactionEffectState::ApprovalPending;
            }
            if over {
                effect.approval_expires_at = now_ts() - 1;
            }
            let wallet = Arc::new(MockApprovedWalletProvider::new(vec![]));
            let registry = Arc::new(ProviderRegistry::new());
            registry
                .register_sub_provider("wallet", wallet.clone())
                .await
                .unwrap();
            let state = test_gateway_state(root.path(), Some(registry));
            let mut store = RuntimeTransactionEffectStore::empty("principal:test");
            store.effects.push(effect);
            save_transaction_effect_store(&state, &store).unwrap();
            let before = serde_json::to_value(&store).unwrap();

            let progress = runtime_transaction_effect_progress(&state, &app, &request.effect_id)
                .await
                .unwrap();
            let refused = ensure_exact_runtime_transaction_approval(&state, &app, request.clone())
                .await
                .unwrap_err();
            let stage = complete_runtime_custody_purchase_stage(&state, &app, &request).await;
            if over {
                assert_eq!(
                    progress,
                    RuntimeTransactionEffectProgress::Forgotten,
                    "{case}"
                );
                assert_eq!(
                    refused,
                    (StatusCode::CONFLICT, expired.to_string()),
                    "{case}"
                );
                let ended = stage.unwrap();
                assert!(matches!(ended, Outcome::Forgotten), "{case}");
                assert!(ended.ends_attempt(), "{case}");
            } else {
                assert_eq!(progress, RuntimeTransactionEffectProgress::Unknown);
                assert_eq!(refused, approval_not_listed(), "{case}");
                assert!(stage.is_err(), "{case}: the attempt stays");
            }
            assert_eq!(wallet.request_approval_calls.load(Ordering::SeqCst), 0);
            // Also that Wallet never was asked stays known.
            let after = load_transaction_effect_store(&state, "principal:test").unwrap();
            assert_eq!(serde_json::to_value(after).unwrap(), before, "{case}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn exact_transaction_approval_adopts_prepared_effect_without_duplicate() {
        let root = tempfile::tempdir().unwrap();
        let original_authority = test_authority(
            "principal:test",
            "session:original",
            "library",
            "launch:original",
        );
        let resumed_authority = test_authority(
            "principal:test",
            "session:resumed",
            "system",
            "launch:resumed",
        );
        let (request, effect, mut approval, _hash) = exact_resume_fixture(&original_authority);
        approval["status"] = json!("pending");
        approval.as_object_mut().unwrap().remove("signed_result");
        let wallet = Arc::new(MockApprovedWalletProvider::new(vec![approval.clone()]));
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider("wallet", wallet.clone())
            .await
            .unwrap();
        let state = test_gateway_state(root.path(), Some(registry));

        let mut store = RuntimeTransactionEffectStore::empty("principal:test");
        store.effects.push(effect);
        save_transaction_effect_store(&state, &store).unwrap();

        let resumed =
            ensure_exact_runtime_transaction_approval(&state, &resumed_authority, request.clone())
                .await
                .unwrap();
        assert_eq!(resumed.effect_id, request.effect_id);
        assert_eq!(
            resumed
                .approval_request
                .get("request_id")
                .and_then(Value::as_str),
            Some(wallet_request_id(&request.effect_id, "approval").as_str())
        );
        assert_eq!(wallet.list_calls.load(Ordering::SeqCst), 1);
        assert_eq!(wallet.request_approval_calls.load(Ordering::SeqCst), 0);

        let persisted = load_transaction_effect_store(&state, "principal:test").unwrap();
        assert_eq!(persisted.effects.len(), 1);
        assert_eq!(
            persisted.effects[0].authority.session_id,
            "session:original"
        );
        assert!(persisted.effects[0].approval_snapshot.is_some());
        assert!(persisted.effects[0].requested_audit_completed);
        assert_eq!(
            persisted.effects[0].state,
            TransactionEffectState::ApprovalPending
        );
        let audit_count = crate::auth::load_auth_state(&state.data_dir)
            .unwrap()
            .audit
            .iter()
            .filter(|event| {
                event.event_id
                    == format!("audit:transaction-effect:{}:requested", request.effect_id)
            })
            .count();
        assert_eq!(audit_count, 1);

        let resumed_again =
            ensure_exact_runtime_transaction_approval(&state, &resumed_authority, request.clone())
                .await
                .unwrap();
        assert_eq!(resumed_again.approval_request, resumed.approval_request);
        let persisted_again = load_transaction_effect_store(&state, "principal:test").unwrap();
        assert!(persisted_again.effects[0].requested_audit_completed);
        let audit_count_again = crate::auth::load_auth_state(&state.data_dir)
            .unwrap()
            .audit
            .iter()
            .filter(|event| {
                event.event_id
                    == format!("audit:transaction-effect:{}:requested", request.effect_id)
            })
            .count();
        assert_eq!(audit_count_again, 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn exact_transaction_approval_recreates_prepared_effect_after_authoritative_absence() {
        let root = tempfile::tempdir().unwrap();
        let original_authority = test_authority(
            "principal:test",
            "session:original",
            "library",
            "launch:original",
        );
        let resumed_authority = test_authority(
            "principal:test",
            "session:resumed",
            "system",
            "launch:resumed",
        );
        let (request, effect, _approval, _hash) = exact_resume_fixture(&original_authority);
        let wallet = Arc::new(MockApprovedWalletProvider::new(vec![]));
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider("wallet", wallet.clone())
            .await
            .unwrap();
        let state = test_gateway_state(root.path(), Some(registry));
        let mut store = RuntimeTransactionEffectStore::empty("principal:test");
        store.effects.push(effect);
        save_transaction_effect_store(&state, &store).unwrap();

        let resumed =
            ensure_exact_runtime_transaction_approval(&state, &resumed_authority, request.clone())
                .await
                .unwrap();
        assert_eq!(resumed.effect_id, request.effect_id);
        assert_eq!(
            resumed
                .approval_request
                .get("session_id")
                .and_then(Value::as_str),
            Some("session:resumed")
        );
        assert_eq!(wallet.list_calls.load(Ordering::SeqCst), 1);
        assert_eq!(wallet.request_approval_calls.load(Ordering::SeqCst), 1);

        let persisted = load_transaction_effect_store(&state, "principal:test").unwrap();
        assert_eq!(persisted.effects.len(), 1);
        assert_eq!(
            persisted.effects[0].state,
            TransactionEffectState::ApprovalPending
        );
        assert_eq!(persisted.effects[0].authority.session_id, "session:resumed");
        assert_eq!(persisted.effects[0].authority.launch_id, "launch:resumed");
        assert!(persisted.effects[0].approval_snapshot.is_some());
        assert!(persisted.effects[0].requested_audit_completed);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn exact_transaction_approval_rejects_expired_prepared_effect_before_rebind() {
        let root = tempfile::tempdir().unwrap();
        let original_authority = test_authority(
            "principal:test",
            "session:original",
            "library",
            "launch:original",
        );
        let resumed_authority = test_authority(
            "principal:test",
            "session:resumed",
            "system",
            "launch:resumed",
        );
        let (request, mut effect, _approval, _hash) = exact_resume_fixture(&original_authority);
        effect.approval_expires_at = now_ts().saturating_sub(1);
        let wallet = Arc::new(MockApprovedWalletProvider::new(vec![]));
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider("wallet", wallet.clone())
            .await
            .unwrap();
        let state = test_gateway_state(root.path(), Some(registry));
        let mut store = RuntimeTransactionEffectStore::empty("principal:test");
        store.effects.push(effect);
        save_transaction_effect_store(&state, &store).unwrap();

        let err =
            ensure_exact_runtime_transaction_approval(&state, &resumed_authority, request.clone())
                .await
                .unwrap_err();
        assert_eq!(err.0, StatusCode::CONFLICT);
        assert_eq!(wallet.list_calls.load(Ordering::SeqCst), 1);
        assert_eq!(wallet.request_approval_calls.load(Ordering::SeqCst), 0);

        let persisted = load_transaction_effect_store(&state, "principal:test").unwrap();
        assert_eq!(persisted.effects.len(), 1);
        assert_eq!(
            persisted.effects[0].authority.session_id,
            "session:original"
        );
        assert!(persisted.effects[0].approval_snapshot.is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn exact_transaction_approval_resumes_completed_effect_without_duplicate() {
        let root = tempfile::tempdir().unwrap();
        let original_authority = test_authority(
            "principal:test",
            "session:original",
            "library",
            "launch:original",
        );
        let resumed_authority = test_authority(
            "principal:test",
            "session:resumed",
            "system",
            "launch:resumed",
        );
        let (request, mut effect, approval, transaction_hash) =
            exact_resume_fixture(&original_authority);
        effect.approval_snapshot = Some(approval.clone());
        effect.wallet_binding = Some(RuntimeTransactionWalletBinding::ExternalConnector {
            connector_id: "wallet-test".to_string(),
            originating_address: effect.address.clone(),
        });
        effect.wallet_transaction_hash = Some(transaction_hash.clone());
        effect.receipt = Some(json!({
            "schema": "elastos.chain.broadcast_receipt/v1",
            "network": effect.network,
            "transaction_hash": transaction_hash,
            "receipt": {
                "transactionHash": transaction_hash,
            }
        }));
        effect.state = TransactionEffectState::Complete;
        effect.requested_audit_completed = true;
        effect.projection_completed = true;
        effect.completion_audit_completed = true;

        let wallet = Arc::new(MockApprovedWalletProvider::new(vec![approval.clone()]));
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider("wallet", wallet.clone())
            .await
            .unwrap();
        let state = test_gateway_state(root.path(), Some(registry));
        let mut store = RuntimeTransactionEffectStore::empty("principal:test");
        store.effects.push(effect);
        save_transaction_effect_store(&state, &store).unwrap();

        let resumed =
            ensure_exact_runtime_transaction_approval(&state, &resumed_authority, request.clone())
                .await
                .unwrap();
        assert_eq!(resumed.effect_id, request.effect_id);
        assert_eq!(resumed.approval_request, approval);
        assert_eq!(wallet.list_calls.load(Ordering::SeqCst), 1);
        assert_eq!(wallet.request_approval_calls.load(Ordering::SeqCst), 0);

        let persisted = load_transaction_effect_store(&state, "principal:test").unwrap();
        assert_eq!(persisted.effects.len(), 1);
        assert_eq!(persisted.effects[0].state, TransactionEffectState::Complete);
        assert_eq!(
            persisted.effects[0].authority.session_id,
            "session:original"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn exact_transaction_approval_rejects_conflicting_wallet_approval_and_bad_lists() {
        let root = tempfile::tempdir().unwrap();
        let original_authority = test_authority(
            "principal:test",
            "session:original",
            "library",
            "launch:original",
        );
        let resumed_authority = test_authority(
            "principal:test",
            "session:resumed",
            "system",
            "launch:resumed",
        );
        let (request, effect, mut approval, _hash) = exact_resume_fixture(&original_authority);
        approval["status"] = json!("pending");
        approval.as_object_mut().unwrap().remove("signed_result");

        let conflict_wallet = Arc::new(MockApprovedWalletProvider::new(vec![{
            let mut conflicting = approval.clone();
            conflicting["wallet_request_sha256"] = json!("request:sha256:conflict");
            conflicting
        }]));
        let conflict_registry = Arc::new(ProviderRegistry::new());
        conflict_registry
            .register_sub_provider("wallet", conflict_wallet.clone())
            .await
            .unwrap();
        let conflict_state = test_gateway_state(root.path(), Some(conflict_registry));
        let mut conflict_store = RuntimeTransactionEffectStore::empty("principal:test");
        conflict_store.effects.push(effect.clone());
        save_transaction_effect_store(&conflict_state, &conflict_store).unwrap();
        let err = ensure_exact_runtime_transaction_approval(
            &conflict_state,
            &resumed_authority,
            request.clone(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::CONFLICT);
        assert_eq!(conflict_wallet.list_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            conflict_wallet
                .request_approval_calls
                .load(Ordering::SeqCst),
            0
        );

        for wallet in [
            Arc::new(MockApprovedWalletProvider::new(vec![]).unavailable_list()),
            Arc::new(MockApprovedWalletProvider::new(vec![]).malformed_list()),
            Arc::new(MockApprovedWalletProvider::new(vec![
                approval.clone(),
                approval.clone(),
            ])),
        ] {
            let isolated_root = tempfile::tempdir().unwrap();
            let registry = Arc::new(ProviderRegistry::new());
            registry
                .register_sub_provider("wallet", wallet.clone())
                .await
                .unwrap();
            let state = test_gateway_state(isolated_root.path(), Some(registry));
            let mut store = RuntimeTransactionEffectStore::empty("principal:test");
            store.effects.push(effect.clone());
            save_transaction_effect_store(&state, &store).unwrap();
            let err = ensure_exact_runtime_transaction_approval(
                &state,
                &resumed_authority,
                request.clone(),
            )
            .await
            .unwrap_err();
            assert!(err.0 == StatusCode::SERVICE_UNAVAILABLE || err.0 == StatusCode::CONFLICT);
            assert_eq!(wallet.list_calls.load(Ordering::SeqCst), 1);
            assert_eq!(wallet.request_approval_calls.load(Ordering::SeqCst), 0);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn exact_transaction_approval_rejects_substituted_bindings_and_wrong_approval_id() {
        let root = tempfile::tempdir().unwrap();
        let authority = test_authority(
            "principal:test",
            "session:original",
            "library",
            "launch:original",
        );
        let (request, effect, _approval, _hash) = exact_resume_fixture(&authority);
        let state = test_gateway_state(root.path(), None);

        let substituted_principal = test_authority(
            "principal:other",
            "session:resumed",
            "system",
            "launch:resumed",
        );
        let err = ensure_exact_runtime_transaction_approval(
            &state,
            &substituted_principal,
            request.clone(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::CONFLICT);

        for mutate in [
            |request: &mut RuntimeTransactionRequest| {
                request.account_id = "wallet:eip155:8453:substituted".to_string();
            },
            |request: &mut RuntimeTransactionRequest| {
                request.address = "0x9999999999999999999999999999999999999999".to_string();
            },
            |request: &mut RuntimeTransactionRequest| {
                request.request_sha256 = "b".repeat(64);
            },
            |request: &mut RuntimeTransactionRequest| {
                request.data = "0xbeef".to_string();
            },
            |request: &mut RuntimeTransactionRequest| {
                request.source = BROWSER_TRANSACTION_SOURCE;
            },
            |request: &mut RuntimeTransactionRequest| {
                request.chain_namespace = "eip155:20".to_string();
                request.network = "esc-mainnet".to_string();
            },
            |request: &mut RuntimeTransactionRequest| {
                request.effect_id = format!("transaction-effect:sha256:{}", "c".repeat(64));
            },
        ] {
            let mut substituted = request.clone();
            mutate(&mut substituted);
            let err = ensure_exact_runtime_transaction_approval(&state, &authority, substituted)
                .await
                .unwrap_err();
            assert_eq!(err.0, StatusCode::CONFLICT);
        }

        let mut tampered_effect = effect;
        tampered_effect.approval_request_id = "wallet-request:tampered".to_string();
        let mut store = RuntimeTransactionEffectStore::empty("principal:test");
        store.effects.push(tampered_effect);
        save_transaction_effect_store(&state, &store).unwrap();
        let err = ensure_exact_runtime_transaction_approval(&state, &authority, request)
            .await
            .unwrap_err();
        assert_eq!(err.0, StatusCode::CONFLICT);
    }

    #[test]
    fn approved_request_effect_index_requires_exact_bindings() {
        let authority = test_authority(
            "principal:test",
            "session:original",
            "library",
            "launch:original",
        );
        let (request, effect, _approval, _hash) = approved_resume_fixture(&authority);
        let mut store = RuntimeTransactionEffectStore::empty("principal:test");
        store.effects.push(effect);

        assert_eq!(
            approved_request_effect_index(
                &store,
                store.effects[0].approval_request_id.as_str(),
                &request,
            )
            .unwrap(),
            0
        );

        let status = approved_request_effect_index(&store, "wallet-request:missing", &request)
            .unwrap_err()
            .0;
        assert_eq!(status, StatusCode::NOT_FOUND);

        for mutate in [
            |request: &mut RuntimeTransactionRequest| {
                request.account_id = "wallet:eip155:8453:substituted".to_string();
            },
            |request: &mut RuntimeTransactionRequest| {
                request.address = "0x9999999999999999999999999999999999999999".to_string();
            },
            |request: &mut RuntimeTransactionRequest| {
                request.request_sha256 = "b".repeat(64);
            },
            |request: &mut RuntimeTransactionRequest| {
                request.data = "0xbeef".to_string();
            },
            |request: &mut RuntimeTransactionRequest| {
                request.chain_namespace = "eip155:20".to_string();
                request.network = "esc-mainnet".to_string();
            },
        ] {
            let mut substituted = request.clone();
            mutate(&mut substituted);
            let err = approved_request_effect_index(
                &store,
                store.effects[0].approval_request_id.as_str(),
                &substituted,
            )
            .unwrap_err();
            assert_eq!(err.0, StatusCode::CONFLICT);
            assert!(err.1.contains("recovery binding mismatch"));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn approved_request_resume_completes_exact_effect_after_session_restart() {
        let root = tempfile::tempdir().unwrap();
        let original_authority = test_authority(
            "principal:test",
            "session:original",
            "library",
            "launch:original",
        );
        let resumed_authority = test_authority(
            "principal:test",
            "session:resumed",
            "system",
            "launch:resumed",
        );
        let (request, effect, approval, transaction_hash) =
            approved_resume_fixture(&original_authority);
        let wallet = Arc::new(MockApprovedWalletProvider::new(vec![approval.clone()]));
        let chain = Arc::new(MockBroadcastChainProvider::new(
            request.network.clone(),
            transaction_hash.clone(),
        ));
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider("wallet", wallet.clone())
            .await
            .unwrap();
        registry
            .register_sub_provider("chain", chain.clone())
            .await
            .unwrap();
        let state = test_gateway_state(root.path(), Some(registry));

        let mut store = RuntimeTransactionEffectStore::empty("principal:test");
        store.effects.push(effect);
        save_transaction_effect_store(&state, &store).unwrap();

        let completion = complete_runtime_transaction_effect(
            &state,
            &resumed_authority,
            RuntimeTransactionLookup::ApprovalId(store.effects[0].approval_request_id.as_str()),
            Some(&request),
            None,
        )
        .await
        .unwrap();

        assert!(!completion.completion_pending);
        assert!(completion.completion_error.is_none());
        assert_eq!(completion.transaction_hash, transaction_hash);
        assert_eq!(
            completion
                .approval_request
                .get("session_id")
                .and_then(Value::as_str),
            Some("session:original")
        );
        assert_eq!(wallet.list_calls.load(Ordering::SeqCst), 1);
        assert_eq!(wallet.attach_calls.load(Ordering::SeqCst), 1);
        assert_eq!(chain.calls.load(Ordering::SeqCst), 1);

        let persisted = load_transaction_effect_store(&state, "principal:test").unwrap();
        let persisted_effect = persisted.effects.first().unwrap();
        assert_eq!(persisted_effect.state, TransactionEffectState::Complete);
        assert_eq!(persisted_effect.authority.session_id, "session:original");
        assert_eq!(persisted_effect.authority.launch_id, "launch:original");
        assert!(persisted_effect.receipt.is_some());

        // The seeded record is the one `resolve` reads for this fixture root.
        assert!(crate::auth::ResolvedPrincipalRoot::resolve(
            &state.data_dir,
            &crate::api::gateway::gateway_home_token::home_launch_auth_data_dir(&state.data_dir),
            "principal:test",
        )
        .is_ok());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn approved_request_resume_rejects_substituted_principal() {
        let root = tempfile::tempdir().unwrap();
        let original_authority = test_authority(
            "principal:test",
            "session:original",
            "library",
            "launch:original",
        );
        let substituted_authority = test_authority(
            "principal:other",
            "session:resumed",
            "system",
            "launch:resumed",
        );
        let (request, effect, _approval, _hash) = approved_resume_fixture(&original_authority);
        let state = test_gateway_state(root.path(), None);

        let mut store = RuntimeTransactionEffectStore::empty("principal:test");
        store.effects.push(effect);
        save_transaction_effect_store(&state, &store).unwrap();

        let err = complete_runtime_transaction_effect(
            &state,
            &substituted_authority,
            RuntimeTransactionLookup::ApprovalId(store.effects[0].approval_request_id.as_str()),
            Some(&request),
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::NOT_FOUND);
    }

    /// A full list makes room for the next payment: site and Send attempts
    /// that ended and were not sent go, the oldest first. Purchases and
    /// publications, open requests and requests that another wallet got stay,
    /// the last ones as long as Wallet holds them. Of the payments that went,
    /// only those that were surely not sent can be asked again.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_full_list_makes_room_for_the_next_payment() {
        const METAMASK: Option<&str> = Some("wallet-metamask");
        const SENT_UNKNOWN: &str = "sent on, expired, unknown";
        const NO_COPY: &str = "sent on, expired, no copy";
        const NO_COPY_UNKNOWN: &str = "sent on, expired, no copy, unknown";
        for (actor, connector, end, data_bytes, room) in [
            (BROWSER_CAPSULE_ID, None, "expired", 2, true),
            (WALLET_CAPSULE_ID, None, "expired", 2, true),
            // Only Wallet knows that it signed this one, and nobody has told it yet
            // that Home stopped before it could send it.
            (WALLET_CAPSULE_ID, None, "completed, expired", 2, false),
            // Full by size, long before 128 payments.
            (BROWSER_CAPSULE_ID, None, "expired", 14_000, true),
            ("library", None, "expired", 2, false),
            (BROWSER_CAPSULE_ID, None, "pending", 2, false),
            // Only Wallet knows of a rejection.
            (BROWSER_CAPSULE_ID, None, "rejected", 2, true),
            ("library", None, "rejected", 2, false),
            // Only Wallet knows what another wallet got. That one may have sent it.
            (BROWSER_CAPSULE_ID, METAMASK, "sent on, expired", 2, false),
            (BROWSER_CAPSULE_ID, METAMASK, "sent on, rejected", 2, false),
            (BROWSER_CAPSULE_ID, METAMASK, "sent on, approved", 2, false),
            (BROWSER_CAPSULE_ID, METAMASK, "sent on, declined", 2, true),
            // Its owner says that it was not sent, and the other wallet did not.
            (BROWSER_CAPSULE_ID, METAMASK, "sent on, given up", 2, false),
            // It ended before the other wallet got it.
            (BROWSER_CAPSULE_ID, METAMASK, "expired", 2, true),
            (BROWSER_CAPSULE_ID, METAMASK, "rejected", 2, true),
            ("library", METAMASK, "expired", 2, false),
            (BROWSER_CAPSULE_ID, METAMASK, "pending", 2, false),
            // Wallet holds a hundred other requests and none of these.
            (BROWSER_CAPSULE_ID, METAMASK, "expired, unknown", 2, true),
            (WALLET_CAPSULE_ID, METAMASK, "expired, unknown", 2, true),
            (BROWSER_CAPSULE_ID, METAMASK, SENT_UNKNOWN, 2, true),
            // Home asked Wallet and stopped before it copied the answer.
            (BROWSER_CAPSULE_ID, METAMASK, NO_COPY, 2, false),
            (BROWSER_CAPSULE_ID, METAMASK, NO_COPY_UNKNOWN, 2, true),
            (WALLET_CAPSULE_ID, METAMASK, NO_COPY_UNKNOWN, 2, true),
            ("library", METAMASK, "expired, unknown", 2, false),
            // The next purchase of the same item finds this one here.
            (
                "marketplace",
                METAMASK,
                "sent on, given up, expired, unknown",
                2,
                false,
            ),
            (BROWSER_CAPSULE_ID, METAMASK, "pending, unknown", 2, false),
            // Wallet answers without a list.
            (BROWSER_CAPSULE_ID, METAMASK, "expired, no list", 2, false),
            // The other wallet sent it, and Home knows its receipt.
            (BROWSER_CAPSULE_ID, METAMASK, "completed", 2, true),
        ] {
            let case = format!("{actor} {connector:?} {end} data={data_bytes}");
            let root = tempfile::tempdir().unwrap();
            let data = format!("0x{}", "12".repeat(data_bytes));
            let earlier = test_authority("principal:test", "session:earlier", actor, "launch:one");
            let (_, mut effect, mut record, hash) = approved_resume_fixture(&earlier);
            effect.intent["data"] = json!(data);
            effect.created_at = 1;
            let now = now_ts();
            let over = end.contains("expired") || end.contains("approved");
            effect.approval_expires_at = if over { now - 1 } else { now + 600 };
            record["payload"] = effect.intent.clone();
            record["connector_id"] = json!(connector);
            record["expires_at"] = json!(effect.approval_expires_at);
            record["status"] = json!("pending");
            record["signed_result"] = Value::Null;
            effect.approval_snapshot = Some(record.clone());
            if end == "completed" {
                complete_through_metamask(&mut effect, &hash);
            }
            let mut records = Vec::new();
            let mut store = RuntimeTransactionEffectStore::empty("principal:test");
            let one = serde_json::to_vec_pretty(&effect).unwrap().len();
            for index in 0..MAX_TRANSACTION_EFFECTS.min(MAX_TRANSACTION_EFFECT_STORE_BYTES / one) {
                effect.effect_id = format!("transaction-effect:sha256:{index:064x}");
                effect.approval_request_id = format!("wallet-request:{index}");
                effect.updated_at = 1000 - index as u64;
                record["request_id"] = json!(effect.approval_request_id);
                record["status"] = json!("pending");
                effect.approval_snapshot = Some(record.clone());
                if end == "completed" {
                    complete_through_metamask(&mut effect, &format!("0x{index:064x}"));
                }
                // Wallet's own record goes on after Home copied it.
                let mut known = record.clone();
                let status = end.trim_start_matches("sent on, ");
                let status = status.split(',').next().unwrap();
                let ended = ["declined", "given up"].contains(&status);
                known["status"] = json!(if ended { "rejected" } else { status });
                if end.starts_with("sent on, ") {
                    known["approved_at"] = json!(now - 30);
                }
                if ended {
                    known["wallet_outcome"] = json!("declined");
                }
                if status == "given up" {
                    known["rejection_reason"] =
                        json!(elastos_wallet_contract::OWNER_SAYS_NOT_SENT_REASON);
                }
                if end == SENT_UNKNOWN {
                    // The site asked again, and Home copied Wallet's record then.
                    effect.approval_snapshot = Some(known.clone());
                }
                if end.contains("no copy") {
                    effect.approval_snapshot = None;
                    effect.requested_audit_completed = true;
                }
                if end.ends_with("unknown") {
                    known["request_id"] = json!(format!("wallet-request:other-{index}"));
                }
                if !end.ends_with("unknown") || index < 100 {
                    records.push(known);
                }
                store.effects.push(effect.clone());
            }
            let oldest = store.effects.last().unwrap().effect_id.clone();
            let second = store.effects[store.effects.len() - 2].effect_id.clone();

            let wallet = test_authority(
                "principal:test",
                "session:now",
                WALLET_CAPSULE_ID,
                "launch:two",
            );
            let (mut request, prepared, _, _) = approved_resume_fixture(&wallet);
            request.data = data.clone();
            let mut intent = prepared.intent;
            intent["data"] = json!(data);
            let registry = Arc::new(ProviderRegistry::new());
            let mut approvals = MockApprovedWalletProvider::new(records);
            if end.ends_with("no list") {
                approvals = approvals.malformed_list();
            }
            registry
                .register_sub_provider("wallet", Arc::new(approvals))
                .await
                .unwrap();
            let chain = MockPrepareChainProvider::new(request.clone(), intent);
            registry
                .register_sub_provider("chain", Arc::new(chain))
                .await
                .unwrap();
            let state = test_gateway_state(root.path(), Some(registry));
            save_transaction_effect_store(&state, &store).unwrap();
            let before = store.effects.len();

            let asked = ensure_runtime_transaction_approval(&state, &wallet, request.clone()).await;
            let kept = load_transaction_effect_store(&state, "principal:test").unwrap();
            let has = |id: &str| kept.effects.iter().any(|effect| effect.effect_id == id);
            assert_eq!(asked.is_ok(), room, "{case}: {asked:?}");
            assert_eq!(has(&request.effect_id), room, "{case}");
            assert_eq!(has(&oldest), !room, "{case}");
            assert!(room || kept.effects.len() == before, "{case}");
            if !room {
                continue;
            }

            // Another payment takes one more place. Then the site of each
            // payment that went asks for it again.
            let ask = async |effect_id: &str, source: &'static str| {
                let mut request = request.clone();
                request.effect_id = effect_id.to_string();
                request.source = source;
                ensure_runtime_transaction_approval(&state, &wallet, request).await
            };
            let next = format!("transaction-effect:sha256:{}", "f".repeat(64));
            ask(&next, NATIVE_TRANSACTION_SOURCE).await.unwrap();
            // A site's payment is noted by its window and what it asked for.
            let mut listed = load_transaction_effect_store(&state, "principal:test").unwrap();
            let window = transaction_authority(&wallet);
            let site = site_payment_id(&window, &request.request_sha256).unwrap();
            listed.maybe_sent.insert(site);
            save_transaction_effect_store(&state, &listed).unwrap();
            for gone in [&oldest, &second] {
                if end.ends_with("unknown") || end == "completed" {
                    for (source, said) in [
                        (BROWSER_TRANSACTION_SOURCE, "This payment may already have been sent. Check your wallet. To pay again, open this page in a new Browser window."),
                        (NATIVE_TRANSACTION_SOURCE, "This payment may already have been sent. Check Activity before you send again."),
                    ] {
                        let Err((status, text)) = ask(gone, source).await else {
                            panic!("{case}: offered again as new");
                        };
                        assert_eq!(status, StatusCode::CONFLICT, "{case}");
                        assert_eq!(text, said, "{case}");
                    }
                } else {
                    let again = ask(gone, NATIVE_TRANSACTION_SOURCE).await;
                    assert!(again.is_ok(), "{case}: {again:?}");
                }
            }
        }
    }

    #[cfg(unix)]
    fn complete_through_metamask(effect: &mut RuntimeTransactionEffect, hash: &str) {
        effect.state = TransactionEffectState::Complete;
        effect.wallet_binding = Some(RuntimeTransactionWalletBinding::ExternalConnector {
            connector_id: "wallet-metamask".to_string(),
            originating_address: effect.address.clone(),
        });
        effect.wallet_transaction_hash = Some(hash.to_string());
        effect.receipt = Some(json!({"network": effect.network, "transaction_hash": hash}));
        effect.requested_audit_completed = true;
        effect.projection_completed = true;
        effect.completion_audit_completed = true;
    }

    /// When the list of an earlier version joins and both are too many, a payment that
    /// Wallet may have signed stays for Activity as long as anything else can go.
    #[cfg(unix)]
    #[test]
    fn joined_lists_keep_a_payment_that_wallet_may_have_signed() {
        let wallet = test_authority(
            "principal:test",
            "session:now",
            WALLET_CAPSULE_ID,
            "launch:one",
        );
        let (_, effect, _, hash) = approved_resume_fixture(&wallet);
        let own = |index: usize| {
            let mut own = effect.clone();
            own.effect_id = format!("transaction-effect:sha256:{index:064x}");
            own.approval_request_id = format!("wallet-request:{index}");
            own
        };
        let mut left = own(0);
        left.approval_expires_at = now_ts() - 1;
        let mut sent = own(1);
        sent.updated_at += 1;
        complete_through_metamask(&mut sent, &hash);
        let (left_id, sent_id) = (left.effect_id.clone(), sent.effect_id.clone());
        let mut store = RuntimeTransactionEffectStore::empty("principal:test");
        store.effects = vec![left, sent];
        store.effects.extend((2..MAX_TRANSACTION_EFFECTS).map(own));
        let mut earlier = RuntimeTransactionEffectStore::empty("principal:test");
        earlier.effects.push(own(MAX_TRANSACTION_EFFECTS));
        let joined = merge_transaction_effect_stores("principal:test", store, earlier).unwrap();
        assert_eq!(joined.effects.len(), MAX_TRANSACTION_EFFECTS);
        let has = |id: &str| joined.effects.iter().any(|one| one.effect_id == id);
        assert!(has(&left_id) && !has(&sent_id));
    }

    /// A payment that may have been sent leaves the list only after Home noted
    /// it, and the list has no field that an earlier Home does not know.
    #[cfg(unix)]
    #[test]
    fn a_payment_that_may_be_sent_is_noted_before_it_leaves_the_list() {
        let root = tempfile::tempdir().unwrap();
        let state = test_gateway_state(root.path(), None);
        let site = test_authority(
            "principal:test",
            "session:now",
            BROWSER_CAPSULE_ID,
            "launch:one",
        );
        let (_, mut effect, _, hash) = approved_resume_fixture(&site);
        complete_through_metamask(&mut effect, &hash);
        let mut store = RuntimeTransactionEffectStore::empty("principal:test");
        for index in 0..MAX_TRANSACTION_EFFECTS {
            effect.effect_id = format!("transaction-effect:sha256:{index:064x}");
            effect.approval_request_id = format!("wallet-request:{index}");
            complete_through_metamask(&mut effect, &format!("0x{index:064x}"));
            store.effects.push(effect.clone());
        }
        save_transaction_effect_store(&state, &store).unwrap();
        store
            .prepare_capacity(now_ts(), None, &mut Vec::new())
            .unwrap();
        assert_eq!(store.effects.len(), MAX_TRANSACTION_EFFECTS - 1);

        let on_disk = || load_transaction_effect_store(&state, "principal:test").unwrap();
        let (_, _, notes) =
            runtime_record_location(&state, "principal:test", MAYBE_SENT_RELATIVE_PATH).unwrap();
        std::fs::create_dir_all(notes.join("in the way")).unwrap();
        save_transaction_effect_store(&state, &store).unwrap_err();
        assert_eq!(on_disk().effects.len(), MAX_TRANSACTION_EFFECTS);

        std::fs::remove_dir_all(&notes).unwrap();
        save_transaction_effect_store(&state, &store).unwrap();
        assert_eq!(on_disk().effects.len(), MAX_TRANSACTION_EFFECTS - 1);
        let noted = load_maybe_sent(&state, "principal:test").unwrap();
        assert_eq!(noted, store.maybe_sent);
        assert_eq!(noted.len(), 1);
        let (_, _, list) = transaction_effect_location(&state, "principal:test").unwrap();
        let list: Value = serde_json::from_slice(&std::fs::read(list).unwrap()).unwrap();
        let fields: BTreeSet<_> = list.as_object().unwrap().keys().cloned().collect();
        let known = ["schema", "principal_id", "effects"].map(String::from);
        assert_eq!(fields, BTreeSet::from(known));

        // The notes are read up to the size they are written, and no more.
        let long = "a".repeat(MAX_TRANSACTION_EFFECT_STORE_BYTES);
        std::fs::write(&notes, serde_json::to_vec(&[long]).unwrap()).unwrap();
        let (_, refused) = load_maybe_sent(&state, "principal:test").unwrap_err();
        assert_eq!(
            refused,
            "Runtime transaction effect store exceeds its bounded size"
        );
    }

    /// A purchase or publication that was sent and then left the full list is
    /// refused under its own id, while Wallet no longer knows it either.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_sent_purchase_or_publication_that_left_the_list_is_not_asked_again() {
        use super::super::gateway_provider_proxy::complete_runtime_custody_purchase_stage;
        use crate::protected_content_runtime::RuntimeCustodyApprovalClosed;

        let root = tempfile::tempdir().unwrap();
        let app = test_authority("principal:test", "session:now", "library", "launch:one");
        let (request, mut effect, _, hash) = exact_resume_fixture(&app);
        let wallet = Arc::new(MockApprovedWalletProvider::new(vec![]));
        let chain = Arc::new(MockPrepareChainProvider::new(
            request.clone(),
            effect.intent.clone(),
        ));
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider("wallet", wallet.clone())
            .await
            .unwrap();
        registry
            .register_sub_provider("chain", chain.clone())
            .await
            .unwrap();
        let state = test_gateway_state(root.path(), Some(registry));
        complete_through_metamask(&mut effect, &hash);
        let mut store = RuntimeTransactionEffectStore::empty("principal:test");
        store.effects.push(effect.clone());
        for index in 1..MAX_TRANSACTION_EFFECTS {
            effect.effect_id = format!("transaction-effect:sha256:{index:064x}");
            effect.approval_request_id = format!("wallet-request:{index}");
            effect.updated_at += 1;
            complete_through_metamask(&mut effect, &format!("0x{index:064x}"));
            store.effects.push(effect.clone());
        }
        store
            .prepare_capacity(now_ts(), None, &mut Vec::new())
            .unwrap();
        save_transaction_effect_store(&state, &store).unwrap();
        let kept = store.effects.iter();
        assert_eq!(kept.filter(|e| e.effect_id == request.effect_id).count(), 0);
        let asked = |id: &str| {
            let approval = wallet_request_id(id, "approval");
            runtime_transaction_approval_raised(&state, "principal:test", &approval)
        };
        assert!(asked(&request.effect_id));
        assert!(!asked("transaction-effect:never-asked"));

        let said = "This transaction may already have been sent, so Home does not send it again. Check your wallet.";
        let refused = ensure_exact_runtime_transaction_approval(&state, &app, request.clone())
            .await
            .unwrap_err();
        assert_eq!(refused, (StatusCode::CONFLICT, said.to_string()));
        let refused = complete_runtime_custody_purchase_stage(&state, &app, &request).await;
        let Err(refused) = refused else {
            panic!("the purchase went on");
        };
        assert_eq!(refused.to_string(), said);
        let closed = refused.downcast_ref::<RuntimeCustodyApprovalClosed>();
        assert_eq!(closed.unwrap().reason_label(), "maybe_sent");
        assert_eq!(wallet.request_approval_calls.load(Ordering::SeqCst), 0);
        assert_eq!(chain.calls.load(Ordering::SeqCst), 0);
    }

    /// A creator set a publication aside and publishes the file again. That is
    /// another item, so only the note of the first one tells Wallet about it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_new_publication_says_what_is_known_of_one_that_was_set_aside() {
        use crate::protected_content_runtime::SetAsidePublication;
        const SENT: &str = " It asked for the same before, and that one was sent.";
        const NOBODY_KNOWS: &str =
            " It asked for the same before, and nobody knows whether that one was sent.";

        let root = tempfile::tempdir().unwrap();
        let state = test_gateway_state(root.path(), None);
        let app = test_authority("principal:test", "session:now", "creator", "launch:one");
        let (request, mut effect, _, hash) = exact_resume_fixture(&app);
        let mut store = RuntimeTransactionEffectStore::empty("principal:test");
        store.maybe_sent.insert("left the list".to_string());
        save_transaction_effect_store(&state, &store).unwrap();
        complete_through_metamask(&mut effect, &hash);
        for (id, refused) in [("sent", false), ("refused", true)] {
            effect.effect_id = id.to_string();
            effect.finalized_creator_revert = refused;
            store.effects.push(effect.clone());
        }
        for (set_aside, says) in [
            (vec![], ""),
            (vec![("sent", true)], SENT),
            (vec![("sent", false)], SENT),
            // The chain refused it for good.
            (vec![("refused", false)], ""),
            (vec![("left the list", false)], NOBODY_KNOWS),
            (vec![("left the list", false), ("sent", false)], SENT),
            // Another wallet had it, and neither list knows of it.
            (vec![("gone", true)], NOBODY_KNOWS),
            (vec![("gone", false)], ""),
        ] {
            let set_aside: Vec<_> = set_aside
                .iter()
                .map(|(id, nobody_knows)| SetAsidePublication {
                    effect_id: id.to_string(),
                    nobody_knows: *nobody_knows,
                })
                .collect();
            let stop = if says.is_empty() { "" } else { "." };
            assert_eq!(
                reason_told_of_earlier(&state, &app, &store, &request, &set_aside)
                    .await
                    .unwrap(),
                format!("Creator mint approval{stop}{says}"),
                "{set_aside:?}"
            );
        }
    }

    /// Home asked Wallet for a publication or a purchase and stopped before it
    /// copied the answer. The next one says what Wallet knows of it, and that
    /// nobody knows when Wallet let go of it too.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_request_that_home_has_no_copy_of_may_have_been_sent() {
        use crate::protected_content_runtime::SetAsidePublication;
        use elastos_wallet_contract::{CONNECTOR_DECLINED_REASON, OWNER_SAYS_NOT_SENT_REASON};
        const NOBODY_KNOWS: &str =
            ". It asked for the same before, and nobody knows whether that one was sent.";

        for purchase in [false, true] {
            for (asked, held, says) in [
                // Home stopped before it asked Wallet at all.
                (false, None, ""),
                (true, None, NOBODY_KNOWS),
                (true, Some(CONNECTOR_DECLINED_REASON), ""),
                (true, Some(OWNER_SAYS_NOT_SENT_REASON), NOBODY_KNOWS),
            ] {
                let root = tempfile::tempdir().unwrap();
                let app = test_authority("principal:test", "session:now", "library", "launch:one");
                let (mut request, mut effect, mut record, _) = exact_resume_fixture(&app);
                effect.requested_audit_completed = asked;
                assert!(effect.approval_snapshot.is_none());
                record["connector_id"] = json!("wallet-walletconnect");
                record["status"] = json!("rejected");
                record["approved_at"] = json!(now_ts());
                record["wallet_outcome"] = json!("declined");
                record["rejection_reason"] = json!(held);
                record["signed_result"] = Value::Null;
                let records = held.map(|_| record).into_iter().collect();
                let registry = Arc::new(ProviderRegistry::new());
                registry
                    .register_sub_provider(
                        "wallet",
                        Arc::new(MockApprovedWalletProvider::new(records)),
                    )
                    .await
                    .unwrap();
                let state = test_gateway_state(root.path(), Some(registry));
                let mut set_aside = Vec::new();
                if purchase {
                    let item = json!({
                        "product_operation": "protected_content_purchase_buy",
                        "token_id": "0x1",
                    });
                    effect.request_binding["metadata"] = item.clone();
                    request.metadata = item;
                } else {
                    set_aside.push(SetAsidePublication {
                        effect_id: effect.effect_id.clone(),
                        nobody_knows: asked,
                    });
                }
                let mut store = RuntimeTransactionEffectStore::empty("principal:test");
                store.effects.push(effect);
                assert_eq!(
                    reason_told_of_earlier(&state, &app, &store, &request, &set_aside)
                        .await
                        .unwrap(),
                    format!("Creator mint approval{says}"),
                    "purchase {purchase}, asked {asked}, held {held:?}"
                );
            }
        }
    }

    /// Wallet asks again for the payment that its passkey approved. When that
    /// one may have been sent and left the list, Wallet says so.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_wallet_payment_that_left_the_list_says_that_it_may_be_sent() {
        let root = tempfile::tempdir().unwrap();
        let state = test_gateway_state(root.path(), None);
        let wallet = test_authority(
            "principal:test",
            "session:now",
            WALLET_CAPSULE_ID,
            "launch:one",
        );
        let sha256 = "a".repeat(64);
        let id = runtime_transaction_effect_id(
            NATIVE_TRANSACTION_SOURCE,
            &wallet,
            &json!({"step_up_id": "step-up:one", "request_sha256": sha256}),
        )
        .unwrap();
        let mut store = RuntimeTransactionEffectStore::empty("principal:test");
        for (status, said) in [
            (
                StatusCode::NOT_FOUND,
                "recovered transaction step-up has no durable Runtime effect",
            ),
            (
                StatusCode::CONFLICT,
                "This payment may already have been sent. Check Activity before you send again.",
            ),
        ] {
            let refused = resume_runtime_native_transaction_approval(
                &state,
                &wallet,
                &id,
                "step-up:one",
                &sha256,
            )
            .await
            .unwrap_err();
            assert_eq!(refused, (status, said.to_string()));
            store.maybe_sent.insert(id.clone());
            save_transaction_effect_store(&state, &store).unwrap();
        }
    }

    /// The test Wallet with every call held while `hold` is set.
    #[cfg(unix)]
    struct HeldWallet {
        inner: MockApprovedWalletProvider,
        hold: std::sync::atomic::AtomicBool,
        entered: AtomicUsize,
        release: tokio::sync::Notify,
    }

    #[cfg(unix)]
    #[async_trait]
    impl Provider for HeldWallet {
        async fn handle(
            &self,
            request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            self.inner.handle(request).await
        }

        fn schemes(&self) -> Vec<&'static str> {
            self.inner.schemes()
        }

        fn name(&self) -> &'static str {
            "held-wallet-provider"
        }

        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            if self.hold.load(Ordering::SeqCst) {
                let released = self.release.notified();
                tokio::pin!(released);
                released.as_mut().enable();
                self.entered.fetch_add(1, Ordering::SeqCst);
                released.await;
            }
            self.inner.send_raw(request).await
        }
    }

    /// A Wallet approval call that stays pending holds no public IPFS lock:
    /// the withdrawal reaches durable Disabled with the store down meanwhile,
    /// and the effect the approval binds is still found afterwards.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn public_withdrawal_not_blocked_by_pending_wallet_call() {
        use crate::public_ipfs_store::{complete_withdrawal, tests::FakeBridge, StopOutcome};
        use crate::public_metadata_consent::{
            acquire_public_state_lock, create_withdrawal_marker, read_consent,
            read_withdrawal_marker, write_consent, ConsentState, STATE_LOCK_BUDGET,
            WITHDRAWAL_LOCK_BUDGET,
        };

        let root = crate::protected_content_config::tests::safe_ancestor_tempdir();
        crate::protected_content_config::tests::owner_only_dir(&root.path().join("data"));
        let authority = test_authority(
            "principal:test",
            "session:create",
            "library",
            "launch:create",
        );
        let (request, effect, _approval, _hash) = exact_resume_fixture(&authority);
        let wallet = Arc::new(HeldWallet {
            inner: MockApprovedWalletProvider::new(vec![]),
            hold: std::sync::atomic::AtomicBool::new(true),
            entered: AtomicUsize::new(0),
            release: tokio::sync::Notify::new(),
        });
        let chain = Arc::new(MockPrepareChainProvider::new(
            request.clone(),
            effect.intent.clone(),
        ));
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider("wallet", wallet.clone())
            .await
            .unwrap();
        registry
            .register_sub_provider("chain", chain.clone())
            .await
            .unwrap();
        // The running public store.
        let store = Arc::new(FakeBridge::new());
        registry
            .register_runtime_provider_target(
                crate::public_ipfs_store::PUBLIC_IPFS_TARGET,
                store.clone(),
            )
            .await
            .unwrap();
        let state = test_gateway_state(root.path(), Some(registry.clone()));
        let data_dir = state.data_dir.clone();
        {
            let guard = acquire_public_state_lock(&data_dir, STATE_LOCK_BUDGET)
                .await
                .unwrap();
            write_consent(&data_dir, ConsentState::Enabled, "principal:test", &guard).unwrap();
        }

        // The approval call, pending in the Wallet.
        let pending = {
            let (state, request) = (state.clone(), request.clone());
            tokio::spawn(async move {
                let authority = test_authority(
                    "principal:test",
                    "session:create",
                    "library",
                    "launch:create",
                );
                ensure_exact_runtime_transaction_approval(&state, &authority, request).await
            })
        };
        while wallet.entered.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        create_withdrawal_marker(&data_dir, "principal:test").unwrap();
        tokio::time::sleep(WITHDRAWAL_LOCK_BUDGET * 3).await;
        assert!(!pending.is_finished(), "the Wallet call is still pending");
        assert_eq!(
            complete_withdrawal(&registry, &data_dir).await,
            StopOutcome::Stopped
        );
        assert_eq!(
            read_consent(&data_dir).unwrap().unwrap().state,
            ConsentState::Disabled
        );
        assert!(
            !registry
                .has_ready_runtime_provider_target(crate::public_ipfs_store::PUBLIC_IPFS_TARGET)
                .await
        );
        assert_eq!(store.shutdown_calls.load(Ordering::SeqCst), 1);
        assert!(read_withdrawal_marker(&data_dir).unwrap().is_none());
        assert!(!pending.is_finished());

        wallet.hold.store(false, Ordering::SeqCst);
        wallet.release.notify_waiters();
        let approval = pending.await.unwrap().unwrap();
        assert_eq!(approval.effect_id, request.effect_id);
        assert_eq!(
            runtime_transaction_effect_progress(&state, &authority, &request.effect_id)
                .await
                .unwrap(),
            RuntimeTransactionEffectProgress::AwaitingApproval
        );
    }

    struct MockReconcileChainProvider {
        expected_hash: String,
        broadcast_results: Mutex<Vec<Result<Value, ProviderError>>>,
        receipt_answer: Mutex<Value>,
        tx_answer: Mutex<Value>,
        nonce_spent: Mutex<bool>,
        broadcast_calls: AtomicUsize,
    }

    #[async_trait]
    impl Provider for MockReconcileChainProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("raw only".to_string()))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["chain"]
        }

        fn name(&self) -> &'static str {
            "mock-reconcile-chain"
        }

        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            let op = request
                .get("op")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let result = match op {
                "broadcast_transaction" => {
                    self.broadcast_calls.fetch_add(1, Ordering::SeqCst);
                    let mut queue = self.broadcast_results.lock().await;
                    if queue.is_empty() {
                        Ok(json!({
                            "schema": "elastos.chain.broadcast_receipt/v1",
                            "network": "esc-mainnet",
                            "transaction_hash": self.expected_hash,
                            "receipt": { "transactionHash": self.expected_hash }
                        }))
                    } else {
                        queue.remove(0)
                    }
                }
                "receipt" => Ok(json!({
                    "network": request["network"],
                    "hash": self.expected_hash,
                    "receipt": self.receipt_answer.lock().await.clone(),
                })),
                "transaction" => Ok(json!({
                    "network": request["network"],
                    "hash": self.expected_hash,
                    "transaction": self.tx_answer.lock().await.clone(),
                })),
                "check_protected_content_nonce_spent" => Ok(json!({
                    "schema": NONCE_SPENT_RESPONSE_SCHEMA,
                    "network": "esc-mainnet",
                    "from": request["from"],
                    "nonce": request["nonce"],
                    "hash": self.expected_hash,
                    "spent": *self.nonce_spent.lock().await,
                })),
                other => {
                    return Err(ProviderError::Provider(format!(
                        "unexpected op in reconcile test: {other}"
                    )))
                }
            };
            result.map(|data| json!({ "status": "ok", "data": data }))
        }
    }

    #[test]
    fn original_external_rpc_transaction_matches_legacy_and_typed_chain_evidence() {
        let authority = test_authority(
            "principal:test",
            "session:test",
            CREATOR_CAPSULE_ID,
            "launch:test",
        );
        let (_, mut effect, _, hash) = exact_resume_fixture(&authority);
        effect.intent["value"] = json!("0xab");
        let mut legacy = json!({
            "hash": hash, "from": effect.address, "to": effect.intent["to"], "input": effect.intent["data"],
            "value": format!("0x{:064x}", 171), "nonce": "0x1", "gas": "0x5208",
            "gasPrice": "0x3b9aca00", "v": "0x422d", "chainId": null,
        });
        // Base chain ID 8453 is encoded by EIP-155 v = 2 * 8453 + 35 or + 36.
        effect
            .validate_external_transaction_intent(&legacy, &hash)
            .unwrap();
        legacy.as_object_mut().unwrap().remove("chainId");
        legacy["v"] = json!("0x422e");
        effect
            .validate_external_transaction_intent(&legacy, &hash)
            .unwrap();

        let mut typed = legacy.clone();
        typed.as_object_mut().unwrap().remove("gasPrice");
        typed["type"] = json!("0x2");
        typed["chainId"] = json!("0x2105");
        typed["v"] = json!("0x1");
        typed["maxFeePerGas"] = json!("0x77359400");
        typed["maxPriorityFeePerGas"] = json!("0x3b9aca00");
        typed["value"] = json!("0xAB");
        effect
            .validate_external_transaction_intent(&typed, &hash)
            .unwrap();

        for (base, field, value) in [
            (&legacy, "v", Value::Null),
            (&legacy, "v", json!("0x1b")),
            (&legacy, "chainId", json!("0x14")),
            (&legacy, "value", json!("0x00ac")),
            (&legacy, "value", json!(format!("0x{}ab", "0".repeat(63)))),
            (&typed, "chainId", Value::Null),
        ] {
            let mut changed = base.clone();
            changed[field] = value;
            assert!(
                effect
                    .validate_external_transaction_intent(&changed, &hash)
                    .is_err(),
                "{changed}"
            );
        }
        effect.intent["value"] = json!("0x00ab");
        assert!(effect
            .validate_external_transaction_intent(&legacy, &hash)
            .is_err());
    }

    #[tokio::test]
    async fn original_external_mined_receipt_keeps_sender_across_wallet_projection_and_resume() {
        let root = tempfile::tempdir().unwrap();
        let principal = "principal:test";
        let authority =
            test_authority(principal, "session:test", CREATOR_CAPSULE_ID, "launch:test");
        let (_, mut effect, _, hash) = exact_resume_fixture(&authority);
        effect.request_binding["metadata"]["product_operation"] =
            json!("protected_content_creator_mint");
        effect.wallet_binding = Some(RuntimeTransactionWalletBinding::ExternalConnector {
            connector_id: "external-wallet".into(),
            originating_address: effect.address.clone(),
        });
        effect.wallet_transaction_hash = Some(hash.clone());
        effect.requested_audit_completed = true;
        effect.completion_audit_completed = true;

        let transaction = json!({
            "hash": hash, "from": effect.address, "to": effect.intent["to"],
            "value": "0x0000", "input": effect.intent["data"],
            "type": "0x0", "chainId": null, "v": "0x422d",
        });
        let receipt = json!({ "transactionHash": hash, "blockNumber": "0x21", "status": "0x1" });
        let chain = Arc::new(MockReconcileChainProvider {
            expected_hash: hash.clone(),
            broadcast_results: Mutex::new(vec![]),
            receipt_answer: Mutex::new(receipt.clone()),
            tx_answer: Mutex::new(transaction.clone()),
            nonce_spent: Mutex::new(false),
            broadcast_calls: AtomicUsize::new(0),
        });
        let wallet = Arc::new(MockApprovedWalletProvider::new(vec![]));
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider("chain", chain.clone())
            .await
            .unwrap();
        registry
            .register_sub_provider("wallet", wallet.clone())
            .await
            .unwrap();
        let state = test_gateway_state(root.path(), Some(registry));

        // Complete legacy records need the same backfill without another Wallet projection.
        for (initial_state, observation) in [
            (
                TransactionEffectState::ReceiptConfirmed,
                json!({ "network": effect.network, "hash": hash, "transaction": transaction }),
            ),
            (
                TransactionEffectState::CompletionPending,
                json!({ "network": effect.network, "hash": hash, "receipt": receipt }),
            ),
            (
                TransactionEffectState::Complete,
                json!({ "network": effect.network, "hash": hash, "receipt": receipt }),
            ),
        ] {
            let mut store = RuntimeTransactionEffectStore::empty(principal);
            let mut attempt = effect.clone();
            attempt.state = initial_state;
            attempt.projection_completed = initial_state == TransactionEffectState::Complete;
            attempt.receipt = Some(observation);
            store.effects.push(attempt);
            let mut resumed: RuntimeTransactionEffectStore =
                serde_json::from_slice(&serde_json::to_vec(&store).unwrap()).unwrap();
            resumed.validate(principal).unwrap();

            let calls_before = wallet.attach_calls.load(Ordering::SeqCst);
            refresh_external_chain_observation(&state, &mut resumed.effects[0])
                .await
                .unwrap();
            finish_transaction_completion(&state, &authority, &mut resumed, 0).await;
            assert_eq!(resumed.effects[0].state, TransactionEffectState::Complete);
            assert_eq!(
                product_chain_outcome(&resumed.effects[0])
                    .unwrap()
                    .chain_observation["transaction"],
                transaction
            );
            if initial_state == TransactionEffectState::Complete {
                assert_eq!(wallet.attach_calls.load(Ordering::SeqCst), calls_before);
                continue;
            }
            let calls = wallet.requests.lock().await;
            let request: WalletProviderRequestV2 =
                serde_json::from_value(calls.last().unwrap()["request"].clone()).unwrap();
            let WalletProviderOperationV2::AttachValidatedChainOutcome { outcome } =
                &request.operation
            else {
                panic!("expected Wallet chain outcome")
            };
            assert_eq!(outcome.transaction_hash, hash);
            assert_eq!(outcome.chain_observation["transaction"], transaction);
            assert_eq!(outcome.chain_observation["receipt"], receipt);
            drop(calls);

            let mut reloaded: RuntimeTransactionEffectStore =
                serde_json::from_slice(&serde_json::to_vec(&resumed).unwrap()).unwrap();
            reloaded.validate(principal).unwrap();
            let calls_before = wallet.attach_calls.load(Ordering::SeqCst);
            refresh_external_chain_observation(&state, &mut reloaded.effects[0])
                .await
                .unwrap();
            finish_transaction_completion(&state, &authority, &mut reloaded, 0).await;
            assert_eq!(reloaded.effects[0].state, TransactionEffectState::Complete);
            assert_eq!(wallet.attach_calls.load(Ordering::SeqCst), calls_before);
        }
        effect.receipt =
            Some(json!({ "network": effect.network, "hash": hash, "receipt": receipt }));
        let stored = effect.receipt.clone();
        assert!(product_chain_outcome(&effect).is_err());
        for (field, other) in [
            ("from", json!("0x3333333333333333333333333333333333333333")),
            ("hash", json!(format!("0x{}", "3".repeat(64)))),
            ("to", json!("0x3333333333333333333333333333333333333333")),
            ("value", json!("0x10")),
            ("input", json!("0x123456")),
            ("chainId", json!("0x14")),
            ("input", Value::Null),
        ] {
            let mut mismatch = transaction.clone();
            mismatch[field] = other;
            assert!(effect
                .validate_external_transaction_intent(&mismatch, &hash)
                .is_err());
            *chain.tx_answer.lock().await = mismatch;
            let err = refresh_external_chain_observation(&state, &mut effect)
                .await
                .unwrap_err();
            assert_eq!(err.0, StatusCode::SERVICE_UNAVAILABLE);
            assert!(err.1.starts_with(
                "Chain could not independently determine the prior broadcast outcome"
            ));
            assert_eq!(effect.receipt, stored);
        }
        assert_eq!(chain.broadcast_calls.load(Ordering::SeqCst), 0);
        let list = transaction_effect_location(&state, "principal:test");
        assert!(
            list.is_err() || !list.unwrap().2.exists(),
            "nothing is saved"
        );
    }

    #[tokio::test]
    async fn original_external_wallet_replays_the_exact_accepted_outcome_after_a_lost_reply() {
        let root = tempfile::tempdir().unwrap();
        let principal = "principal:test";
        let authority =
            test_authority(principal, "session:test", CREATOR_CAPSULE_ID, "launch:test");
        let (_, mut effect, mut approval, hash) = exact_resume_fixture(&authority);
        effect.request_binding["metadata"]["product_operation"] =
            json!("protected_content_creator_mint");
        effect.wallet_binding = Some(RuntimeTransactionWalletBinding::ExternalConnector {
            connector_id: "external-wallet".into(),
            originating_address: effect.address.clone(),
        });
        effect.wallet_transaction_hash = Some(hash.clone());
        effect.receipt = Some(json!({ "network": effect.network, "hash": hash,
            "transaction": { "hash": hash, "from": effect.address, "to": effect.intent["to"], "value": effect.intent["value"], "input": effect.intent["data"], "type": "0x2", "chainId": "0x2105", "v": "0x1" }
        }));
        let mut accepted = validated_chain_outcome(&effect).unwrap();
        // Older Wallet projections can lack the chain fields that Runtime now obtains from Chain.
        let old_tx = accepted.chain_observation["transaction"]
            .as_object_mut()
            .unwrap();
        for field in ["type", "chainId", "v"] {
            old_tx.remove(field);
        }
        approval["validated_chain_outcome"] = json!(accepted);

        // Wallet persisted this outcome. Runtime has since recorded a mined receipt and a later update time.
        effect.updated_at += 10;
        effect.receipt.as_mut().unwrap()["receipt"] =
            json!({ "transactionHash": hash, "blockNumber": "0x21", "status": "0x1" });
        effect.requested_audit_completed = true;
        effect.completion_audit_completed = true;
        effect.state = TransactionEffectState::CompletionPending;
        assert_ne!(product_chain_outcome(&effect).unwrap(), accepted);

        let wallet = Arc::new(MockApprovedWalletProvider::new(vec![approval]));
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider("wallet", wallet.clone())
            .await
            .unwrap();
        let state = test_gateway_state(root.path(), Some(registry));
        let mut store = RuntimeTransactionEffectStore::empty(principal);
        store.effects.push(effect);
        finish_transaction_completion(&state, &authority, &mut store, 0).await;
        assert_eq!(store.effects[0].state, TransactionEffectState::Complete);
        let product = product_chain_outcome(&store.effects[0]).unwrap();
        assert_eq!(
            product.chain_observation["receipt"]["transactionHash"],
            hash
        );
        assert_eq!(wallet.attach_calls.load(Ordering::SeqCst), 1);
        let list = transaction_effect_location(&state, "principal:test");
        assert!(
            list.is_err() || !list.unwrap().2.exists(),
            "nothing is saved"
        );
    }

    #[tokio::test]
    async fn v1_store_upgrades_transparently_without_mutating_legacy_file() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_gateway_state(dir.path(), None);
        let authority = test_authority(
            "principal:test",
            "session:v1",
            CREATOR_CAPSULE_ID,
            "launch:v1",
        );
        let legacy_effect = json!({
            "schema": TRANSACTION_EFFECT_SCHEMA,
            "effect_id": format!("transaction-effect:sha256:{}", "a".repeat(64)),
            "source": NATIVE_TRANSACTION_SOURCE,
            "authority": transaction_authority(&authority),
            "request_sha256": "b".repeat(64),
            "request_binding": { "metadata": { "product_operation": "protected_content_creator_mint" } },
            "approval_request_id": "wallet-request:legacy",
            "wallet_request_sha256": format!("request:sha256:{}", "c".repeat(64)),
            "approval_expires_at": now_ts().saturating_add(600),
            "approval_reason": "Creator mint",
            "account_id": "wallet:eip155:20:0x1111111111111111111111111111111111111111",
            "address": "0x1111111111111111111111111111111111111111",
            "chain_namespace": "eip155:20",
            "network": "esc-mainnet",
            "intent": { "to": "0x2222222222222222222222222222222222222222", "value": "0x0", "data": "0x" },
            "state": "approval_pending",
            "requested_audit_completed": true,
            "projection_completed": false,
            "completion_audit_completed": false,
            "created_at": 1_700_000_000u64,
            "updated_at": 1_700_000_010u64
        });
        let v1_json = serde_json::to_vec_pretty(&json!({
            "schema": LEGACY_TRANSACTION_EFFECT_STORE_SCHEMA,
            "principal_id": "principal:test",
            "effects": [legacy_effect]
        }))
        .unwrap();
        let localhost_root = crate::auth::principal_localhost_root("principal:test");
        let v1_path = rooted_localhost_fs_path(
            &state.data_dir,
            &format!("{localhost_root}/{LEGACY_TRANSACTION_EFFECT_STORE_RELATIVE_PATH}"),
        )
        .unwrap();
        std::fs::create_dir_all(v1_path.parent().unwrap()).unwrap();
        std::fs::write(&v1_path, &v1_json).unwrap();

        let loaded = load_transaction_effect_store(&state, "principal:test").unwrap();
        assert_eq!(loaded.schema, TRANSACTION_EFFECT_STORE_SCHEMA);
        assert_eq!(loaded.effects.len(), 1);
        assert!(!loaded.effects[0].finalized_creator_revert);
        assert!(!loaded.effects[0].stale_nonce_retired);
        assert!(loaded.effects[0].external_fee_recovery.is_none());

        save_transaction_effect_store(&state, &loaded).unwrap();
        assert_eq!(std::fs::read(&v1_path).unwrap(), v1_json);
        let v2_path = rooted_localhost_fs_path(
            &state.data_dir,
            &format!("{localhost_root}/{TRANSACTION_EFFECT_STORE_RELATIVE_PATH}"),
        )
        .unwrap();
        assert!(v2_path.is_file());
    }

    #[tokio::test]
    async fn v2_load_merges_newer_v1_rollback_effects_and_advances() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_gateway_state(dir.path(), None);
        let shared_id = format!("transaction-effect:sha256:{}", "a".repeat(64));
        let retired_id = format!("transaction-effect:sha256:{}", "c".repeat(64));
        let rollback_only_id = format!("transaction-effect:sha256:{}", "b".repeat(64));
        let make_effect = |id: &str, fill: &str, state_str: &str, updated_at: u64| {
            json!({
                "schema": TRANSACTION_EFFECT_SCHEMA,
                "effect_id": id,
                "source": NATIVE_TRANSACTION_SOURCE,
                "authority": {
                    "principal_id": "principal:test",
                    "session_id": "session:s",
                    "grant_id": "grant:g",
                    "actor": CREATOR_CAPSULE_ID,
                    "launch_id": "launch:l",
                },
                "request_sha256": fill.repeat(64),
                "request_binding": { "method": "eth_sendTransaction" },
                "approval_request_id": format!("wallet-request:sha256:{}", fill.repeat(64)),
                "wallet_request_sha256": format!("request:sha256:{}", fill.repeat(64)),
                "approval_expires_at": now_ts().saturating_add(600),
                "approval_reason": "Creator mint",
                "account_id": "wallet:eip155:20:0x1111111111111111111111111111111111111111",
                "address": "0x1111111111111111111111111111111111111111",
                "chain_namespace": "eip155:20",
                "network": "esc-mainnet",
                "intent": { "to": "0x2222222222222222222222222222222222222222", "value": "0x0", "data": "0x" },
                "state": state_str,
                "requested_audit_completed": true,
                "projection_completed": false,
                "completion_audit_completed": false,
                "created_at": 1_700_000_000u64,
                "updated_at": updated_at
            })
        };
        let tx_hash = format!("0x{}", "d".repeat(64));
        let mut retired_v2 = make_effect(&retired_id, "3", "indeterminate", 1_700_000_010);
        retired_v2["wallet_binding"] = json!({
            "kind": "external_connector",
            "connector_id": "wallet-metamask",
            "originating_address": "0x1111111111111111111111111111111111111111"
        });
        retired_v2["wallet_transaction_hash"] = json!(tx_hash);
        retired_v2["stale_nonce_retired"] = json!(true);
        let mut retired_v1_complete = make_effect(&retired_id, "3", "complete", 1_700_000_099);
        retired_v1_complete["wallet_binding"] = json!({
            "kind": "external_connector",
            "connector_id": "wallet-metamask",
            "originating_address": "0x1111111111111111111111111111111111111111"
        });
        retired_v1_complete["wallet_transaction_hash"] = json!(tx_hash);
        retired_v1_complete["receipt"] = json!({
            "schema": "elastos.chain.broadcast_receipt/v1",
            "network": "esc-mainnet",
            "transaction_hash": tx_hash
        });
        retired_v1_complete["projection_completed"] = json!(true);
        retired_v1_complete["completion_audit_completed"] = json!(true);

        let localhost_root = crate::auth::principal_localhost_root("principal:test");
        let v1_path = rooted_localhost_fs_path(
            &state.data_dir,
            &format!("{localhost_root}/{LEGACY_TRANSACTION_EFFECT_STORE_RELATIVE_PATH}"),
        )
        .unwrap();
        let v2_path = rooted_localhost_fs_path(
            &state.data_dir,
            &format!("{localhost_root}/{TRANSACTION_EFFECT_STORE_RELATIVE_PATH}"),
        )
        .unwrap();
        std::fs::create_dir_all(v1_path.parent().unwrap()).unwrap();
        std::fs::write(
            &v2_path,
            serde_json::to_vec_pretty(&json!({
                "schema": TRANSACTION_EFFECT_STORE_SCHEMA,
                "principal_id": "principal:test",
                "effects": [
                    make_effect(&shared_id, "1", "prepared", 1_700_000_010),
                    retired_v2
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            &v1_path,
            serde_json::to_vec_pretty(&json!({
                "schema": LEGACY_TRANSACTION_EFFECT_STORE_SCHEMA,
                "principal_id": "principal:test",
                "effects": [
                    make_effect(&shared_id, "1", "approval_pending", 1_700_000_025),
                    retired_v1_complete,
                    make_effect(&rollback_only_id, "2", "approval_pending", 1_700_000_030)
                ]
            }))
            .unwrap(),
        )
        .unwrap();

        let loaded = load_transaction_effect_store(&state, "principal:test").unwrap();
        assert_eq!(loaded.effects.len(), 3);
        assert_eq!(loaded.effects[0].effect_id, shared_id);
        assert_eq!(
            loaded.effects[0].state,
            TransactionEffectState::ApprovalPending
        );
        assert_eq!(loaded.effects[1].effect_id, retired_id);
        assert!(loaded.effects[1].stale_nonce_retired);
        assert_eq!(
            loaded.effects[1].state,
            TransactionEffectState::Indeterminate
        );
        assert_eq!(loaded.effects[2].effect_id, rollback_only_id);
    }

    #[test]
    fn legacy_protected_content_acknowledgement_detects_unmined_broadcast_shapes() {
        let key = SigningKey::from_bytes((&[0x5b; 32]).into()).unwrap();
        let address = address_for_key(&key);
        let account_id = format!("wallet:eip155:20:{address}");
        let intent = json!({
            "schema": "elastos.chain.unsigned_transaction_intent/v1",
            "transaction_type": "eip155_legacy",
            "network": { "id": "esc-mainnet", "chain_id": 20 },
            "from": address,
            "to": "0x2222222222222222222222222222222222222222",
            "value": "0x0",
            "data": "0x1234",
            "chain_id": 20,
            "nonce": "0x1",
            "gas_price": "0x3b9aca00",
            "gas_limit": "0x5208",
            "requires_wallet_approval": true,
            "wallet_intent": "transaction_intent",
        });
        let (signed_tx, tx_hash, signed_sha256) = sign_intent(&intent, &key);
        let authority = test_authority(
            "principal:test",
            "session:s",
            CREATOR_CAPSULE_ID,
            "launch:l",
        );
        let mut effect = RuntimeTransactionEffect {
            schema: TRANSACTION_EFFECT_SCHEMA.to_string(),
            effect_id: format!("transaction-effect:sha256:{}", "e".repeat(64)),
            source: NATIVE_TRANSACTION_SOURCE.to_string(),
            authority: transaction_authority(&authority),
            request_sha256: "e".repeat(64),
            request_binding: json!({
                "metadata": { "product_operation": "protected_content_creator_mint" }
            }),
            approval_request_id: "wallet-request:ack-1".to_string(),
            wallet_request_sha256: format!("request:sha256:{}", "e".repeat(64)),
            approval_expires_at: now_ts().saturating_add(600),
            approval_reason: "Creator mint".to_string(),
            account_id,
            address: address.clone(),
            chain_namespace: "eip155:20".to_string(),
            network: "esc-mainnet".to_string(),
            intent,
            state: TransactionEffectState::ReceiptConfirmed,
            approval_snapshot: None,
            signed_transaction: None,
            wallet_binding: Some(RuntimeTransactionWalletBinding::ManagedSigned {
                signed_transaction_sha256: signed_sha256,
            }),
            wallet_transaction_hash: Some(tx_hash.clone()),
            signed_result: Some(json!({
                "schema": "elastos.wallet.signed-transaction-result/v1",
                "signed_transaction": signed_tx,
                "transaction_hash": tx_hash,
            })),
            receipt: Some(json!({
                "schema": "elastos.chain.broadcast_receipt/v1",
                "network": "esc-mainnet",
                "transaction_hash": tx_hash,
            })),
            external_fee_recovery: None,
            requested_audit_completed: true,
            projection_completed: false,
            completion_audit_completed: false,
            completion_error: None,
            finalized_creator_revert: false,
            stale_nonce_retired: false,
            created_at: now_ts(),
            updated_at: now_ts(),
        };
        assert!(effect.legacy_protected_content_acknowledgement());

        effect.receipt = Some(json!({
            "schema": "elastos.chain.broadcast_receipt/v1",
            "network": "esc-mainnet",
            "transaction_hash": tx_hash,
            "receipt": { "transactionHash": tx_hash },
        }));
        assert!(effect.legacy_protected_content_acknowledgement());

        effect.receipt = Some(json!({
            "schema": "elastos.chain.receipt/v1",
            "network": "esc-mainnet",
            "transaction_hash": tx_hash,
            "receipt": {
                "transactionHash": tx_hash,
                "blockNumber": "0x2a",
                "status": "0x1",
            },
        }));
        assert!(!effect.legacy_protected_content_acknowledgement());
    }

    #[tokio::test]
    async fn managed_protected_content_tx_resends_exact_signed_bytes_and_retires_stale_nonce() {
        let dir = tempfile::tempdir().unwrap();
        let key = SigningKey::from_bytes((&[0x5a; 32]).into()).unwrap();
        let address = address_for_key(&key);
        let account_id = format!("wallet:eip155:20:{address}");
        let authority = test_authority(
            "principal:test",
            "session:s",
            CREATOR_CAPSULE_ID,
            "launch:l",
        );
        let mut request = RuntimeTransactionRequest {
            source: NATIVE_TRANSACTION_SOURCE,
            effect_id: String::new(),
            request_sha256: "d".repeat(64),
            account_id: account_id.clone(),
            address: address.clone(),
            chain_namespace: "eip155:20".to_string(),
            network: "esc-mainnet".to_string(),
            to: "0x2222222222222222222222222222222222222222".to_string(),
            value: "0x0".to_string(),
            data: "0xabcdef".to_string(),
            approval_reason: "Creator mint".to_string(),
            metadata: json!({
                "flow": "protected-content-mint",
                "product_operation": "protected_content_creator_mint",
            }),
        };
        let request_binding = transaction_request_binding(&request);
        request.effect_id = exact_runtime_transaction_effect_id(
            NATIVE_TRANSACTION_SOURCE,
            "principal:test",
            &request.request_sha256,
            &request_binding,
        )
        .unwrap();
        let mut intent = json!({
            "schema": "elastos.chain.unsigned_transaction_intent/v1",
            "transaction_type": "eip155_legacy",
            "network": { "id": "esc-mainnet", "chain_id": 20 },
            "chain_id": 20,
            "from": address,
            "to": request.to,
            "nonce": "0x4",
            "gas_price": "0x3b9aca00",
            "gas_limit": "0x5208",
            "value": request.value,
            "data": request.data,
            "requires_wallet_approval": true,
            "wallet_intent": "transaction_intent",
        });
        bind_transaction_intent_runtime_context(&mut intent, &request, &authority, true).unwrap();
        let (signed_tx, tx_hash, signed_sha256) = sign_intent(&intent, &key);
        let approval_id = wallet_request_id(&request.effect_id, "approval");

        let mut effect = RuntimeTransactionEffect {
            schema: TRANSACTION_EFFECT_SCHEMA.to_string(),
            effect_id: request.effect_id.clone(),
            source: NATIVE_TRANSACTION_SOURCE.to_string(),
            authority: transaction_authority(&authority),
            request_sha256: request.request_sha256.clone(),
            request_binding,
            approval_request_id: approval_id.clone(),
            wallet_request_sha256: String::new(),
            approval_expires_at: now_ts().saturating_add(600),
            approval_reason: request.approval_reason.clone(),
            account_id,
            address: address.clone(),
            chain_namespace: "eip155:20".to_string(),
            network: "esc-mainnet".to_string(),
            intent: intent.clone(),
            state: TransactionEffectState::Prepared,
            approval_snapshot: None,
            signed_transaction: None,
            wallet_binding: None,
            wallet_transaction_hash: None,
            signed_result: None,
            receipt: None,
            external_fee_recovery: None,
            requested_audit_completed: false,
            projection_completed: false,
            completion_audit_completed: false,
            completion_error: None,
            finalized_creator_revert: false,
            stale_nonce_retired: false,
            created_at: now_ts(),
            updated_at: now_ts(),
        };
        effect.wallet_request_sha256 = wallet_operation_request_sha256(
            &authority,
            &approval_id,
            transaction_approval_operation(&effect),
        )
        .unwrap();
        let mut approval = json!({
            "schema": "elastos.wallet.approval_request/v1",
            "request_id": approval_id,
            "wallet_request_sha256": effect.wallet_request_sha256,
            "authority_binding": "wallet-binding:test",
            "principal_id": "principal:test",
            "session_id": "session:s",
            "launch_id": "launch:l",
            "requested_by_actor": CREATOR_CAPSULE_ID,
            "account_id": effect.account_id,
            "chain_namespace": "eip155:20",
            "address": address,
            "intent": "transaction_intent",
            "resource": "elastos://chain/esc-mainnet/broadcast_transaction",
            "reason": request.approval_reason,
            "payload": intent,
            "payload_hash": format!("sha256:{}", "e".repeat(64)),
            "expires_at": effect.approval_expires_at,
            "status": "completed",
            "signed_result": {
                "schema": "elastos.wallet.signed-transaction-result/v1",
                "request_id": approval_id,
                "method": "eth_sendTransaction",
                "chain_namespace": "eip155:20",
                "signer": address,
                "payload_hash": format!("sha256:{}", "e".repeat(64)),
                "signed_transaction": signed_tx,
                "transaction_hash": tx_hash,
            }
        });
        approval["signed_result"]["request_id"] = json!(approval_id);

        let chain = Arc::new(MockReconcileChainProvider {
            expected_hash: tx_hash.clone(),
            broadcast_results: Mutex::new(vec![
                Err(ProviderError::Provider(
                    "rpc refused gas too low".to_string(),
                )),
                Ok(json!({
                    "schema": "elastos.chain.broadcast_receipt/v1",
                    "network": "esc-mainnet",
                    "transaction_hash": tx_hash,
                    "receipt": { "transactionHash": tx_hash }
                })),
            ]),
            receipt_answer: Mutex::new(Value::Null),
            tx_answer: Mutex::new(Value::Null),
            nonce_spent: Mutex::new(false),
            broadcast_calls: AtomicUsize::new(0),
        });
        let wallet = Arc::new(MockApprovedWalletProvider::new(vec![approval]));
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider("wallet", wallet)
            .await
            .unwrap();
        registry
            .register_sub_provider("chain", Arc::clone(&chain) as Arc<dyn Provider>)
            .await
            .unwrap();
        let state = test_gateway_state(dir.path(), Some(registry));
        save_transaction_effect_store(
            &state,
            &RuntimeTransactionEffectStore {
                schema: TRANSACTION_EFFECT_STORE_SCHEMA.to_string(),
                principal_id: "principal:test".to_string(),
                effects: vec![effect],
                maybe_sent: Default::default(),
                sent_sites: Default::default(),
            },
        )
        .unwrap();

        // First call: initial broadcast fails -> retains signed_transaction in BroadcastInFlight.
        let first_err = complete_runtime_transaction_effect(
            &state,
            &authority,
            RuntimeTransactionLookup::ApprovalId(&approval_id),
            None,
            None,
        )
        .await
        .unwrap_err();
        assert!(first_err.1.contains("rpc refused"), "{}", first_err.1);
        let after_refusal = load_transaction_effect_store(&state, "principal:test").unwrap();
        assert_eq!(
            after_refusal.effects[0].state,
            TransactionEffectState::BroadcastInFlight
        );
        assert!(after_refusal.effects[0].signed_transaction.is_some());
        assert_eq!(
            after_refusal.effects[0].wallet_binding,
            Some(RuntimeTransactionWalletBinding::ManagedSigned {
                signed_transaction_sha256: signed_sha256,
            })
        );

        // Second call: absent from mempool and nonce unspent -> resends the exact signed bytes.
        let retry_err = complete_runtime_transaction_effect(
            &state,
            &authority,
            RuntimeTransactionLookup::ApprovalId(&approval_id),
            None,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(retry_err.0, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(chain.broadcast_calls.load(Ordering::SeqCst), 2);

        // Third call: finalized nonce spent elsewhere and tx still absent -> cleanly retires.
        *chain.nonce_spent.lock().await = true;
        let stale_err = complete_runtime_transaction_effect(
            &state,
            &authority,
            RuntimeTransactionLookup::ApprovalId(&approval_id),
            None,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(stale_err.0, StatusCode::CONFLICT);
        let retired = load_transaction_effect_store(&state, "principal:test").unwrap();
        assert!(retired.effects[0].stale_nonce_retired);
        assert!(retired.effects[0].signed_transaction.is_none());
        assert_eq!(
            runtime_transaction_effect_progress(&state, &authority, &request.effect_id)
                .await
                .unwrap(),
            RuntimeTransactionEffectProgress::StaleNonceRetired
        );
    }

    #[tokio::test]
    async fn v1_v2_merge_evicts_oldest_reclaimable_and_refuses_to_drop_unresolved() {
        let make_effect = |fill: &str, state_str: &str, updated_at: u64| {
            let mut value = json!({
                "schema": TRANSACTION_EFFECT_SCHEMA,
                "effect_id": format!("transaction-effect:sha256:{fill}"),
                "source": NATIVE_TRANSACTION_SOURCE,
                "authority": {
                    "principal_id": "principal:test",
                    "session_id": "session:s",
                    "grant_id": "grant:g",
                    "actor": CREATOR_CAPSULE_ID,
                    "launch_id": "launch:l",
                },
                "request_sha256": fill,
                "request_binding": { "method": "eth_sendTransaction" },
                "approval_request_id": format!("wallet-request:sha256:{fill}"),
                "wallet_request_sha256": format!("request:sha256:{fill}"),
                "approval_expires_at": now_ts().saturating_add(600),
                "approval_reason": "Creator mint",
                "account_id": "wallet:eip155:20:0x1111111111111111111111111111111111111111",
                "address": "0x1111111111111111111111111111111111111111",
                "chain_namespace": "eip155:20",
                "network": "esc-mainnet",
                "intent": { "to": "0x2222222222222222222222222222222222222222", "value": "0x0", "data": "0x" },
                "state": state_str,
                "requested_audit_completed": true,
                "projection_completed": state_str == "complete",
                "completion_audit_completed": state_str == "complete",
                "created_at": 1_700_000_000u64,
                "updated_at": updated_at
            });
            if state_str == "complete" {
                let hash = format!("0x{}", "a".repeat(64));
                value["wallet_binding"] = json!({
                    "kind": "external_connector",
                    "connector_id": "wallet-metamask",
                    "originating_address": "0x1111111111111111111111111111111111111111"
                });
                value["wallet_transaction_hash"] = json!(hash);
                value["receipt"] = json!({
                    "schema": "elastos.chain.broadcast_receipt/v1",
                    "network": "esc-mainnet",
                    "transaction_hash": hash
                });
            }
            serde_json::from_value::<RuntimeTransactionEffect>(value).unwrap()
        };

        let mut v2_effects = Vec::new();
        for i in 0..127 {
            let fill = format!("{i:064x}");
            v2_effects.push(make_effect(&fill, "prepared", 1_700_001_000));
        }
        let newer_v1_pending = make_effect(&format!("{:064x}", 127), "prepared", 1_700_002_000);
        let newest_completed = make_effect(&format!("{:064x}", 128), "complete", 1_700_009_000);

        let merged = merge_transaction_effect_stores(
            "principal:test",
            RuntimeTransactionEffectStore {
                schema: TRANSACTION_EFFECT_STORE_SCHEMA.to_string(),
                principal_id: "principal:test".to_string(),
                effects: v2_effects.clone(),
                maybe_sent: Default::default(),
                sent_sites: Default::default(),
            },
            RuntimeTransactionEffectStore {
                schema: TRANSACTION_EFFECT_STORE_SCHEMA.to_string(),
                principal_id: "principal:test".to_string(),
                effects: vec![newer_v1_pending.clone(), newest_completed],
                maybe_sent: Default::default(),
                sent_sites: Default::default(),
            },
        )
        .unwrap();
        assert_eq!(merged.effects.len(), MAX_TRANSACTION_EFFECTS);
        assert!(merged
            .effects
            .iter()
            .any(|e| e.effect_id == newer_v1_pending.effect_id));

        // 129 unresolved effects must fail closed rather than silently dropping one.
        let extra_a = make_effect(&format!("{:064x}", 200), "prepared", 1_700_000_001);
        let extra_b = make_effect(&format!("{:064x}", 201), "prepared", 1_700_000_002);
        let overflow = merge_transaction_effect_stores(
            "principal:test",
            RuntimeTransactionEffectStore {
                schema: TRANSACTION_EFFECT_STORE_SCHEMA.to_string(),
                principal_id: "principal:test".to_string(),
                effects: v2_effects,
                maybe_sent: Default::default(),
                sent_sites: Default::default(),
            },
            RuntimeTransactionEffectStore {
                schema: TRANSACTION_EFFECT_STORE_SCHEMA.to_string(),
                principal_id: "principal:test".to_string(),
                effects: vec![extra_a, extra_b],
                maybe_sent: Default::default(),
                sent_sites: Default::default(),
            },
        );
        assert!(overflow.is_err());
    }

    fn external_hash_fixture(hash: &str, replacement: Option<&str>) -> RuntimeTransactionEffect {
        let authority = test_authority(
            "principal:test",
            "session:s",
            CREATOR_CAPSULE_ID,
            "launch:l",
        );
        let (_, mut effect, _, _) = approved_resume_fixture(&authority);
        effect.request_binding["metadata"]["product_operation"] =
            json!("protected_content_purchase_buy");
        effect.state = TransactionEffectState::Indeterminate;
        effect.wallet_binding = Some(RuntimeTransactionWalletBinding::ExternalConnector {
            connector_id: "wallet-metamask".into(),
            originating_address: effect.address.clone(),
        });
        effect.wallet_transaction_hash = Some(hash.into());
        if let Some(replacement) = replacement {
            effect.external_fee_recovery = Some(ExternalFeeRecovery {
                original: None,
                replacement: Some(json!({
                    "schema": EXTERNAL_FEE_REPLACEMENT_SCHEMA,
                    "network": effect.network,
                    "original_hash": hash,
                    "replacement": {
                        "schema": EXTERNAL_TRANSACTION_OBSERVATION_SCHEMA,
                        "network": effect.network,
                        "chain_id": 8453,
                        "hash": replacement,
                        "from": effect.address,
                        "to": effect.intent["to"],
                        "value": effect.intent["value"],
                        "input": effect.intent["data"],
                        "nonce": "0x1"
                    },
                    "receipt": {
                        "transactionHash": replacement,
                        "status": "0x1",
                        "blockNumber": "0x10",
                        "blockHash": format!("0x{}", "ff".repeat(32))
                    }
                })),
            });
        }
        effect
    }

    #[test]
    fn transaction_hash_uniqueness_covers_wallet_and_replacement_in_both_orders() {
        let hash = format!("0x{}", "ab".repeat(32));
        let upper = format!("0x{}", "AB".repeat(32));
        for (first_replacement, second_replacement) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let first = external_hash_fixture(
                if first_replacement {
                    "0x1111111111111111111111111111111111111111111111111111111111111111"
                } else {
                    &hash
                },
                first_replacement.then_some(hash.as_str()),
            );
            let mut second = external_hash_fixture(
                if second_replacement {
                    "0x2222222222222222222222222222222222222222222222222222222222222222"
                } else {
                    &upper
                },
                second_replacement.then_some(upper.as_str()),
            );
            second.effect_id = format!("transaction-effect:sha256:{}", "b".repeat(64));
            second.approval_request_id = "wallet-request:other".into();
            first.validate("principal:test").unwrap();
            second.validate("principal:test").unwrap();
            let store = RuntimeTransactionEffectStore {
                schema: TRANSACTION_EFFECT_STORE_SCHEMA.into(),
                principal_id: "principal:test".into(),
                effects: vec![first, second],
                maybe_sent: Default::default(),
                sent_sites: Default::default(),
            };
            let err = store.validate("principal:test").unwrap_err();
            if first_replacement && second_replacement {
                assert!(err.to_string().contains("duplicate replacement hashes"));
            }
        }
    }

    #[test]
    fn transaction_hash_uniqueness_rejects_same_effect_wallet_and_replacement() {
        let effect = external_hash_fixture(
            &format!("0x{}", "ab".repeat(32)),
            Some(&format!("0x{}", "AB".repeat(32))),
        );
        assert!(effect.validate("principal:test").is_err());
    }

    #[tokio::test]
    async fn transaction_hash_uniqueness_refuses_external_and_managed_approval_binding() {
        for external in [true, false] {
            for replacement in [true, false] {
                let dir = tempfile::tempdir().unwrap();
                let authority = test_authority(
                    "principal:test",
                    "session:s",
                    CREATOR_CAPSULE_ID,
                    "launch:l",
                );
                let (_, mut effect, mut approval, hash) = exact_resume_fixture(&authority);
                effect.requested_audit_completed = true;
                if external {
                    approval["connector_id"] = json!("wallet-metamask");
                    approval["signed_result"]["schema"] =
                        json!("elastos.wallet.external-transaction-result/v1");
                    approval["signed_result"]
                        .as_object_mut()
                        .unwrap()
                        .remove("signed_transaction");
                }
                approval["signed_result"]["transaction_hash"] =
                    json!(format!("0x{}", hash[2..].to_ascii_uppercase()));
                let mut holder = external_hash_fixture(
                    if replacement {
                        "0x1111111111111111111111111111111111111111111111111111111111111111"
                    } else {
                        &hash
                    },
                    replacement.then_some(hash.as_str()),
                );
                holder.effect_id = format!("transaction-effect:sha256:{}", "b".repeat(64));
                holder.approval_request_id = "wallet-request:holder".into();
                let registry = Arc::new(ProviderRegistry::new());
                registry
                    .register_sub_provider(
                        "wallet",
                        Arc::new(MockApprovedWalletProvider::new(vec![approval])),
                    )
                    .await
                    .unwrap();
                let state = test_gateway_state(dir.path(), Some(registry));
                let store = RuntimeTransactionEffectStore {
                    schema: TRANSACTION_EFFECT_STORE_SCHEMA.into(),
                    principal_id: "principal:test".into(),
                    effects: vec![effect.clone(), holder],
                    maybe_sent: Default::default(),
                    sent_sites: Default::default(),
                };
                save_transaction_effect_store(&state, &store).unwrap();
                let (_, _, path) = transaction_effect_location(&state, "principal:test").unwrap();
                let before = std::fs::read(&path).unwrap();
                let err = complete_runtime_transaction_effect(
                    &state,
                    &authority,
                    RuntimeTransactionLookup::ApprovalId(&effect.approval_request_id),
                    None,
                    None,
                )
                .await
                .unwrap_err();
                assert_eq!(
                    err.0,
                    StatusCode::CONFLICT,
                    "external={external} replacement={replacement}: {err:?}"
                );
                assert_eq!(
                    err.1,
                    "This transaction hash belongs to another Wallet attempt."
                );
                assert_eq!(std::fs::read(&path).unwrap(), before);
                let stored = load_transaction_effect_store(&state, "principal:test").unwrap();
                assert!(stored.effects[0].wallet_transaction_hash.is_none());
                assert!(stored.effects[0].wallet_binding.is_none());
                assert!(stored.effects[0].signed_transaction.is_none());
                assert!(stored.effects[0].signed_result.is_none());
            }
        }
    }

    /// The owner dismissed the request, and the other wallet sent the payment
    /// afterwards. Home's own purchase goes on with its hash. Anything else that
    /// asked keeps the rejection.
    #[tokio::test]
    async fn a_payment_sent_after_its_dismissal_goes_on_only_for_homes_own_purchase() {
        for own in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let authority = test_authority(
                "principal:test",
                "session:s",
                CREATOR_CAPSULE_ID,
                "launch:l",
            );
            let (_, mut effect, mut approval, hash) = exact_resume_fixture(&authority);
            effect.requested_audit_completed = true;
            if own {
                effect.request_binding["metadata"]["product_operation"] =
                    json!("protected_content_purchase_buy");
            }
            approval["status"] = json!("rejected");
            approval["rejection_reason"] =
                json!(elastos_wallet_contract::WALLETCONNECT_DISMISSAL_REASON);
            approval["approved_at"] = json!(effect.created_at);
            approval["connector_id"] = json!("wallet-walletconnect");
            approval["signed_result"]["schema"] =
                json!("elastos.wallet.external-transaction-result/v1");
            approval["signed_result"]
                .as_object_mut()
                .unwrap()
                .remove("signed_transaction");
            let registry = Arc::new(ProviderRegistry::new());
            registry
                .register_sub_provider(
                    "wallet",
                    Arc::new(MockApprovedWalletProvider::new(vec![approval])),
                )
                .await
                .unwrap();
            let state = test_gateway_state(dir.path(), Some(registry));
            let mut store = RuntimeTransactionEffectStore::empty("principal:test");
            store.effects.push(effect.clone());
            save_transaction_effect_store(&state, &store).unwrap();
            // No chain answers here, so neither of them ends well.
            let (_, message) = complete_runtime_transaction_effect(
                &state,
                &authority,
                RuntimeTransactionLookup::ApprovalId(&effect.approval_request_id),
                None,
                None,
            )
            .await
            .unwrap_err();
            assert_eq!(message == TRANSACTION_APPROVAL_REJECTED, !own, "{message}");
            let stored = load_transaction_effect_store(&state, "principal:test").unwrap();
            assert_eq!(
                stored.effects[0].wallet_transaction_hash,
                own.then_some(hash),
                "own={own}"
            );
        }
    }

    #[tokio::test]
    async fn external_fee_replacement_accepts_mixed_case_original_and_receipt_hashes() {
        let lower_orig = format!("0x{}", "ab".repeat(32));
        let upper_orig = format!("0x{}", "AB".repeat(32));
        let lower_repl = format!("0x{}", "cd".repeat(32));
        let upper_repl = format!("0x{}", "CD".repeat(32));
        let to_addr = "0x2222222222222222222222222222222222222222";
        let from_addr = "0x1111111111111111111111111111111111111111";
        let effect_val = json!({
            "schema": TRANSACTION_EFFECT_SCHEMA,
            "effect_id": format!("transaction-effect:sha256:{}", "e".repeat(64)),
            "source": NATIVE_TRANSACTION_SOURCE,
            "authority": {
                "principal_id": "principal:test",
                "session_id": "session:s",
                "grant_id": "grant:g",
                "actor": CREATOR_CAPSULE_ID,
                "launch_id": "launch:l",
            },
            "request_sha256": "e".repeat(64),
            "request_binding": {
                "method": "eth_sendTransaction",
                "metadata": { "product_operation": "protected_content_purchase_buy" }
            },
            "approval_request_id": format!("wallet-request:sha256:{}", "e".repeat(64)),
            "wallet_request_sha256": format!("request:sha256:{}", "e".repeat(64)),
            "approval_expires_at": now_ts().saturating_add(600),
            "approval_reason": "Creator mint",
            "account_id": format!("wallet:eip155:20:{from_addr}"),
            "address": from_addr,
            "chain_namespace": "eip155:20",
            "network": "esc-mainnet",
            "intent": { "to": to_addr, "value": "0x0", "data": "0x" },
            "state": "broadcast_in_flight",
            "wallet_binding": {
                "kind": "external_connector",
                "connector_id": "wallet-metamask",
                "originating_address": from_addr
            },
            "wallet_transaction_hash": lower_orig,
            "external_fee_recovery": {
                "replacement": {
                    "schema": EXTERNAL_FEE_REPLACEMENT_SCHEMA,
                    "network": "esc-mainnet",
                    "original_hash": upper_orig,
                    "replacement": {
                        "schema": EXTERNAL_TRANSACTION_OBSERVATION_SCHEMA,
                        "network": "esc-mainnet",
                        "chain_id": 20,
                        "hash": lower_repl,
                        "from": from_addr,
                        "to": to_addr,
                        "value": "0x0",
                        "input": "0x",
                        "nonce": "0x1"
                    },
                    "receipt": {
                        "transactionHash": upper_repl,
                        "status": "0x1",
                        "blockNumber": "0x10",
                        "blockHash": format!("0x{}", "ff".repeat(32))
                    }
                }
            },
            "requested_audit_completed": true,
            "projection_completed": false,
            "completion_audit_completed": false,
            "created_at": 1_700_000_000u64,
            "updated_at": 1_700_000_001u64
        });
        let effect: RuntimeTransactionEffect = serde_json::from_value(effect_val).unwrap();
        effect.validate("principal:test").unwrap();
    }
}

/// The payments that 2.1.0-rc.4 wrote down are the payments of this version.
#[cfg(all(test, unix))]
mod homes_of_2_1 {
    use super::*;
    use crate::api::gateway::gateway_tests::test_state;
    use crate::home_of_2_1_fixture::{HomeOf21, NOTHING};

    const BUYER: &str = "person:local:2084a2511a1954b534b8970ce5d9e655";

    fn payments(state: &GatewayState, principal_id: &str) -> RuntimeTransactionEffectStore {
        crate::auth::load_auth_state(&state.data_dir).unwrap();
        load_transaction_effect_store(state, principal_id).unwrap()
    }

    #[test]
    fn an_unfinished_payment_is_here_and_stays() {
        let home = HomeOf21::open("paying");
        let state = test_state(&home.dir);
        let before = home.files();
        let store = payments(&state, BUYER);
        let [payment] = store.effects.as_slice() else {
            panic!("{} payments", store.effects.len());
        };
        // It waits for an answer in the person's own wallet.
        assert_eq!(payment.state, TransactionEffectState::ApprovalPending);
        assert!(!payment.finished() && payment.approval_snapshot.is_some());
        assert_eq!(
            payment.protected_content_operation(),
            Some("protected_content_purchase_buy")
        );
        let mint = elastos_protected_content_contracts::Digest32::new(
            hex::decode(
                home.names("protected-content/runtime-listings")[0].trim_end_matches(".json"),
            )
            .unwrap()
            .try_into()
            .unwrap(),
        );
        let purchase =
            crate::protected_content_runtime::load_runtime_custody_purchase(&home.dir, BUYER, mint)
                .unwrap()
                .expect("what the payment is for");
        assert_eq!(purchase.acquisition_stage.effect_id, payment.effect_id);
        assert!(matches!(
            purchase.progress,
            crate::protected_content_runtime::RuntimeCustodyPurchaseProgress::Pending { .. }
        ));
        assert_eq!(home.changed(&before), NOTHING, "reading changes nothing");

        // The next change is written into the same file, and the payment stays.
        save_transaction_effect_store(&state, &store).unwrap();
        let after = payments(&state, BUYER);
        assert_eq!(after.effects.len(), 1);
        assert_eq!(after.effects[0].effect_id, payment.effect_id);
        assert_eq!(after.effects[0].state, payment.state);
        assert_eq!(home.files().len(), before.len());
    }

    #[test]
    fn finished_payments_are_here_and_finished() {
        let home = HomeOf21::open("bought");
        let store = payments(&test_state(&home.dir), BUYER);
        assert_eq!(store.effects.len(), 1);
        assert!(store.effects[0].finished(), "{:?}", store.effects[0]);
        let creator = HomeOf21::open("creator");
        let state = test_state(&creator.dir);
        let store = payments(&state, "person:local:44e5544867077cf840f6eca638f14ac3");
        assert_eq!(store.effects.len(), 1);
        assert!(store.effects[0].is_creator_mint() && store.effects[0].finished());
        // Nobody else's payments: who has no account here gets none to see.
        assert!(load_transaction_effect_store(&state, BUYER).is_err());
    }
}
