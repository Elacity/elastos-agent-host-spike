use super::super::support::*;
use super::super::*;

fn managed_evm_account(provider: &mut WalletProvider, principal_id: &str) -> (String, String) {
    match invoke_wallet(
        provider,
        principal_id,
        "wallet",
        WalletProviderOperationV2::CreateManagedAccount {
            chain_namespace: "eip155:20".into(),
            label: None,
            create_new: false,
        },
    ) {
        Response::Ok { data: Some(data) } => (
            data["account"]["account_id"].as_str().unwrap().to_string(),
            data["account"]["address"].as_str().unwrap().to_string(),
        ),
        other => panic!("expected managed account, got {other:?}"),
    }
}

fn personal_sign_operation(
    account_id: &str,
    address: &str,
    message: &str,
) -> WalletProviderOperationV2 {
    WalletProviderOperationV2::RequestApproval {
        account_id: account_id.to_string(),
        chain_namespace: "eip155:20".into(),
        intent: "browser_personal_sign".into(),
        resource: "elastos://wallet/eip155:20/sign/browser_personal_sign".into(),
        reason: "Browser page requests personal_sign".into(),
        payload: browser_personal_sign_payload(account_id, address, message),
        expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
    }
}

fn typed_data_payload(account_id: &str, address: &str, chain_id: Value) -> Value {
    let typed_data = json!({
        "types": {
            "EIP712Domain": [
                { "name": "name", "type": "string" },
                { "name": "chainId", "type": "uint256" }
            ],
            "Message": [{ "name": "contents", "type": "string" }]
        },
        "primaryType": "Message",
        "domain": { "name": "ElastOS Browser", "chainId": chain_id },
        "message": { "contents": "Chain-bound approval" }
    });
    let canonical = serde_json::to_string(&typed_data).unwrap();
    json!({
        "schema": "elastos.browser.wallet-signature-request/v1",
        "method": "eth_signTypedData_v4",
        "params": [address, canonical.clone()],
        "typed_data": typed_data,
        "typed_data_canonical": canonical,
        "address": address,
        "account_id": account_id,
        "chain_namespace": "eip155:20",
        "page_url": "https://dapp.example/sign",
        "origin": "https://dapp.example",
        "requires_wallet_approval": true
    })
}

#[test]
fn locked_managed_approval_request_leaves_no_pending_approval() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal = "person:local:alice";
    let (id, address) = managed_evm_account(&mut provider, principal);
    let operation = personal_sign_operation(&id, &address, "Approval while locked");
    assert!(provider.lock().is_ok());
    assert!(
        matches!(invoke_wallet(&mut provider, principal, "documents", operation.clone()),
        Response::Error {code, ..} if code == "wallet_locked")
    );
    assert!(provider.store.approval_requests.is_empty());
    unlock_fixture(&mut provider);
    assert!(invoke_wallet(&mut provider, principal, "documents", operation).is_ok());
}

#[test]
fn managed_account_signs_only_after_runtime_approval() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:alice";
    let (account_id, address) = match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet",
        WalletProviderOperationV2::CreateManagedAccount {
            chain_namespace: "eip155:20".into(),
            label: None,
            create_new: false,
        },
    ) {
        Response::Ok { data: Some(data) } => (
            data["account"]["account_id"].as_str().unwrap().to_string(),
            data["account"]["address"].as_str().unwrap().to_string(),
        ),
        other => panic!("expected managed account, got {other:?}"),
    };
    let (request_id, payload_hash) = match invoke_wallet(
        &mut provider,
        principal_id,
        "documents",
        WalletProviderOperationV2::RequestApproval {
            account_id: account_id.clone(),
            chain_namespace: "eip155:20".into(),
            intent: "browser_personal_sign".into(),
            resource: "elastos://wallet/eip155:20/sign/browser_personal_sign".into(),
            reason: "Browser page requests personal_sign".into(),
            payload: browser_personal_sign_payload(&account_id, &address, "Managed approval"),
            expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
        },
    ) {
        Response::Ok { data: Some(data) } => {
            let approval = &data["approval_request"];
            assert_eq!(approval["proof_type"], MANAGED_EVM_PROOF_TYPE);
            (
                approval["request_id"].as_str().unwrap().to_string(),
                approval["payload_hash"].as_str().unwrap().to_string(),
            )
        }
        other => panic!("expected approval request, got {other:?}"),
    };

    match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet-metamask",
        WalletProviderOperationV2::ApproveConnectorHandoff {
            request_id: request_id.clone(),
            reason: "Wrong approval class".to_string(),
        },
    ) {
        Response::Error { code, message } => {
            assert_eq!(code, "invalid_request");
            assert!(message.contains("connector handoff authority"));
        }
        other => panic!("expected managed/connector boundary rejection, got {other:?}"),
    }
    match invoke_wallet(
        &mut provider,
        principal_id,
        "documents",
        WalletProviderOperationV2::ApproveAndSignManaged {
            request_id: request_id.clone(),
            reason: "approved".to_string(),
        },
    ) {
        Response::Ok { data: Some(data) } => {
            let signature = data["signature"].as_str().unwrap();
            assert!(signature.starts_with("0x"));
            assert_eq!(signature.len(), 132);
            assert_eq!(data["approval_request"]["status"], "completed");
            assert_eq!(data["signature_receipt"]["payload_hash"], payload_hash);
            assert_eq!(
                data["signed_payload"]["schema"],
                "elastos.browser.personal-sign-result/v1"
            );
            assert_eq!(data["signed_payload"]["request_id"], request_id);
        }
        other => panic!("expected managed signature, got {other:?}"),
    }
    match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet",
        WalletProviderOperationV2::ListApprovals {
            include_resolved: false,
        },
    ) {
        Response::Ok { data: Some(data) } => {
            assert!(data["approval_requests"].as_array().unwrap().is_empty());
        }
        other => panic!("expected empty pending list, got {other:?}"),
    }
}

#[test]
fn managed_account_signs_browser_typed_data_after_runtime_approval() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:alice";
    let (account_id, address) = match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet",
        WalletProviderOperationV2::CreateManagedAccount {
            chain_namespace: "eip155:20".into(),
            label: Some("Spending".into()),
            create_new: false,
        },
    ) {
        Response::Ok { data: Some(data) } => (
            data["account"]["account_id"].as_str().unwrap().to_string(),
            data["account"]["address"].as_str().unwrap().to_string(),
        ),
        other => panic!("expected managed account, got {other:?}"),
    };
    let typed_data = json!({
        "types": {
            "EIP712Domain": [
                { "name": "name", "type": "string" },
                { "name": "chainId", "type": "uint256" }
            ],
            "Message": [
                { "name": "contents", "type": "string" }
            ]
        },
        "primaryType": "Message",
        "domain": { "name": "ElastOS Browser", "chainId": 20 },
        "message": { "contents": "Connect wallet" }
    });
    let typed_data_canonical = serde_json::to_string(&typed_data).unwrap();
    let request_id = match invoke_wallet(
        &mut provider,
        principal_id,
        "browser",
        WalletProviderOperationV2::RequestApproval {
            account_id: account_id.clone(),
            chain_namespace: "eip155:20".into(),
            intent: "browser_typed_data_sign".into(),
            resource: "elastos://wallet/eip155:20/sign/browser_typed_data_sign".into(),
            reason: "Browser page requests eth_signTypedData_v4".into(),
            payload: json!({
                "schema": "elastos.browser.wallet-signature-request/v1",
                "method": "eth_signTypedData_v4",
                "params": [address.clone(), typed_data_canonical.clone()],
                "typed_data": typed_data,
                "typed_data_canonical": typed_data_canonical,
                "address": address.clone(),
                "account_id": account_id,
                "chain_namespace": "eip155:20",
                "page_url": "https://ela.city/home",
                "origin": "https://ela.city",
                "requires_wallet_approval": true
            }),
            expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
        },
    ) {
        Response::Ok { data: Some(data) } => {
            assert_eq!(
                data["approval_request"]["intent"],
                "browser_typed_data_sign"
            );
            data["approval_request"]["request_id"]
                .as_str()
                .unwrap()
                .to_string()
        }
        other => panic!("expected typed-data approval request, got {other:?}"),
    };
    match invoke_wallet(
        &mut provider,
        principal_id,
        "browser",
        WalletProviderOperationV2::ApproveAndSignManaged {
            request_id,
            reason: "approved".to_string(),
        },
    ) {
        Response::Ok { data: Some(data) } => {
            let signature = data["signature"].as_str().unwrap();
            assert_eq!(
                data["approval_request"]["signed_result"]["schema"],
                "elastos.browser.typed-data-sign-result/v1"
            );
            let hash = eip712_payload_hash(&data["approval_request"]["payload"]).unwrap();
            let recovered = recover_evm_address_from_hash(&hash, signature).unwrap();
            assert_eq!(
                normalize_evm_address(&recovered),
                normalize_evm_address(&address)
            );
        }
        other => panic!("expected managed typed-data signature, got {other:?}"),
    }
}

#[test]
fn managed_btc_account_signs_bip322_after_runtime_approval() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:alice";
    let (account_id, address) = match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet",
        WalletProviderOperationV2::CreateManagedAccount {
            chain_namespace: BITCOIN_MAINNET_CHAIN_NAMESPACE.into(),
            label: Some("Bitcoin".into()),
            create_new: false,
        },
    ) {
        Response::Ok { data: Some(data) } => (
            data["account"]["account_id"].as_str().unwrap().to_string(),
            data["account"]["address"].as_str().unwrap().to_string(),
        ),
        other => panic!("expected managed BTC account, got {other:?}"),
    };
    let message = match invoke_wallet(
        &mut provider,
        "person:local:test",
        "wallet",
        WalletProviderOperationV2::BitcoinChallenge {
            domain: "elastos.local".into(),
            uri: "http://elastos.local/apps/home/".into(),
            address: address.clone(),
            network: PublicNetwork::bitcoin(),
            resources: vec!["elastos://wallet/account/link".into()],
        },
    ) {
        Response::Ok { data: Some(data) } => data["message"].as_str().unwrap().to_string(),
        other => panic!("expected Bitcoin challenge, got {other:?}"),
    };
    let payload = bitcoin_bip322_payload(&address, &message);
    let (request_id, payload_hash) = match invoke_wallet(
        &mut provider,
        principal_id,
        "system",
        WalletProviderOperationV2::RequestApproval {
            account_id: account_id.clone(),
            chain_namespace: BITCOIN_MAINNET_CHAIN_NAMESPACE.into(),
            intent: "bitcoin_bip322_proof".into(),
            resource: "elastos://wallet/bitcoin/proof".into(),
            reason: "Prove Bitcoin account".into(),
            payload,
            expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
        },
    ) {
        Response::Ok { data: Some(data) } => {
            let approval = &data["approval_request"];
            assert_eq!(approval["proof_type"], MANAGED_BTC_P2WPKH_PROOF_TYPE);
            assert_eq!(approval["intent"], "bitcoin_bip322_proof");
            (
                approval["request_id"].as_str().unwrap().to_string(),
                approval["payload_hash"].as_str().unwrap().to_string(),
            )
        }
        other => panic!("expected BTC approval request, got {other:?}"),
    };

    match invoke_wallet(
        &mut provider,
        principal_id,
        "system",
        WalletProviderOperationV2::ApproveAndSignManaged {
            request_id: request_id.clone(),
            reason: "approved".to_string(),
        },
    ) {
        Response::Ok { data: Some(data) } => {
            let signature = data["signature"].as_str().unwrap();
            assert!(!signature.is_empty());
            assert!(data.get("signed_transaction").is_none());
            assert_eq!(data["approval_request"]["status"], "completed");
            assert_eq!(data["signature_receipt"]["payload_hash"], payload_hash);
            assert_eq!(
                data["signed_payload"]["schema"],
                "elastos.wallet.bip322_signature_payload/v1"
            );
            assert_eq!(data["signed_payload"]["signature_type"], "bip322_simple");
            assert_eq!(data["signed_payload"]["request_id"], request_id);
            verify_bip322_simple("bitcoin", &address, &message, signature)
                .expect("managed BIP-322 signature should verify");
        }
        other => panic!("expected managed BTC signature, got {other:?}"),
    }
}

#[test]
fn managed_btc_account_rejects_unbound_bip322_messages() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:alice";
    let (account_id, address) = match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet",
        WalletProviderOperationV2::CreateManagedAccount {
            chain_namespace: BITCOIN_MAINNET_CHAIN_NAMESPACE.into(),
            label: None,
            create_new: false,
        },
    ) {
        Response::Ok { data: Some(data) } => (
            data["account"]["account_id"].as_str().unwrap().to_string(),
            data["account"]["address"].as_str().unwrap().to_string(),
        ),
        other => panic!("expected managed BTC account, got {other:?}"),
    };

    match invoke_wallet(
        &mut provider,
        principal_id,
        "system",
        WalletProviderOperationV2::RequestApproval {
            account_id,
            chain_namespace: BITCOIN_MAINNET_CHAIN_NAMESPACE.into(),
            intent: "bitcoin_bip322_proof".into(),
            resource: "elastos://wallet/bitcoin/proof".into(),
            reason: "Prove Bitcoin account".into(),
            payload: bitcoin_bip322_payload(&address, "Hello World"),
            expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
        },
    ) {
        Response::Error { code, message } => {
            assert_eq!(code, "invalid_bitcoin_bip322_proof");
            assert!(message.contains("Runtime account proof"));
        }
        other => panic!("expected unbound BTC proof rejection, got {other:?}"),
    }

    let fake_runtime_message = format!(
        "elastos.local wants you to prove Bitcoin account ownership:\n{address}\n\nURI: http://elastos.local/apps/home/\nVersion: 1\nNetwork: bitcoin\nNonce: fake\nIssued At: 1\nExpiration Time: 2\nResources:\n- elastos://auth/bitcoin-challenge/fake"
    );
    match invoke_wallet(
        &mut provider,
        principal_id,
        "system",
        WalletProviderOperationV2::RequestApproval {
            account_id: "wallet:bip122:000000000019d6689c085ae165831e93:missing".into(),
            chain_namespace: BITCOIN_MAINNET_CHAIN_NAMESPACE.into(),
            intent: "bitcoin_bip322_proof".into(),
            resource: "elastos://wallet/bitcoin/proof".into(),
            reason: "Prove Bitcoin account".into(),
            payload: bitcoin_bip322_payload(&address, &fake_runtime_message),
            expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
        },
    ) {
        Response::Error { code, message } => {
            assert_eq!(code, "not_found");
            assert!(message.contains("active linked account"));
        }
        other => panic!("expected missing-account rejection, got {other:?}"),
    }
    let account_id = match provider.store.accounts.first() {
        Some(account) => account.account_id.clone(),
        None => panic!("expected managed BTC account"),
    };
    match invoke_wallet(
        &mut provider,
        principal_id,
        "system",
        WalletProviderOperationV2::RequestApproval {
            account_id,
            chain_namespace: BITCOIN_MAINNET_CHAIN_NAMESPACE.into(),
            intent: "bitcoin_bip322_proof".into(),
            resource: "elastos://wallet/bitcoin/proof".into(),
            reason: "Prove Bitcoin account".into(),
            payload: bitcoin_bip322_payload(&address, &fake_runtime_message),
            expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
        },
    ) {
        Response::Error { code, message } => {
            assert_eq!(code, "invalid_bitcoin_bip322_proof");
            assert!(message.contains("challenge not found"));
        }
        other => panic!("expected fake challenge rejection, got {other:?}"),
    }
}

#[test]
fn managed_btc_account_rejects_expired_challenge_at_signing_time() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:alice";
    let (account_id, address) = match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet",
        WalletProviderOperationV2::CreateManagedAccount {
            chain_namespace: BITCOIN_MAINNET_CHAIN_NAMESPACE.into(),
            label: None,
            create_new: false,
        },
    ) {
        Response::Ok { data: Some(data) } => (
            data["account"]["account_id"].as_str().unwrap().to_string(),
            data["account"]["address"].as_str().unwrap().to_string(),
        ),
        other => panic!("expected managed BTC account, got {other:?}"),
    };
    let message = match invoke_wallet(
        &mut provider,
        "person:local:test",
        "wallet",
        WalletProviderOperationV2::BitcoinChallenge {
            domain: "elastos.local".into(),
            uri: "http://elastos.local/apps/home/".into(),
            address: address.clone(),
            network: PublicNetwork::bitcoin(),
            resources: vec!["elastos://wallet/account/link".into()],
        },
    ) {
        Response::Ok { data: Some(data) } => data["message"].as_str().unwrap().to_string(),
        other => panic!("expected Bitcoin challenge, got {other:?}"),
    };
    let request_id = match invoke_wallet(
        &mut provider,
        principal_id,
        "system",
        WalletProviderOperationV2::RequestApproval {
            account_id,
            chain_namespace: BITCOIN_MAINNET_CHAIN_NAMESPACE.into(),
            intent: "bitcoin_bip322_proof".into(),
            resource: "elastos://wallet/bitcoin/proof".into(),
            reason: "Prove Bitcoin account".into(),
            payload: bitcoin_bip322_payload(&address, &message),
            expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
        },
    ) {
        Response::Ok { data: Some(data) } => data["approval_request"]["request_id"]
            .as_str()
            .unwrap()
            .to_string(),
        other => panic!("expected BTC approval request, got {other:?}"),
    };
    provider.store.bitcoin_challenges[0].challenge.expires_at = now_ts().saturating_sub(1);
    match invoke_wallet(
        &mut provider,
        principal_id,
        "system",
        WalletProviderOperationV2::ApproveAndSignManaged {
            request_id,
            reason: "approved".to_string(),
        },
    ) {
        Response::Error { code, message } => {
            assert_eq!(code, "invalid_bitcoin_bip322_proof");
            assert!(message.contains("expired") || message.contains("not found"));
        }
        other => panic!("expected expired challenge rejection, got {other:?}"),
    }
    assert_eq!(
        provider.store.approval_requests[0].status,
        ApprovalStatus::Pending
    );
}

#[test]
fn approval_managed_request_cannot_sign_after_expiry() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:alice";
    let (account_id, address) = match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet",
        WalletProviderOperationV2::CreateManagedAccount {
            chain_namespace: "eip155:20".into(),
            label: None,
            create_new: false,
        },
    ) {
        Response::Ok { data: Some(data) } => (
            data["account"]["account_id"].as_str().unwrap().to_string(),
            data["account"]["address"].as_str().unwrap().to_string(),
        ),
        other => panic!("expected managed account, got {other:?}"),
    };
    let request_id = match invoke_wallet(
        &mut provider,
        principal_id,
        "documents",
        WalletProviderOperationV2::RequestApproval {
            account_id: account_id.clone(),
            chain_namespace: "eip155:20".into(),
            intent: "browser_personal_sign".into(),
            resource: "elastos://wallet/eip155:20/sign/browser_personal_sign".into(),
            reason: "Browser page requests personal_sign".into(),
            payload: browser_personal_sign_payload(&account_id, &address, "Expired approval"),
            expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
        },
    ) {
        Response::Ok { data: Some(data) } => data["approval_request"]["request_id"]
            .as_str()
            .unwrap()
            .to_string(),
        other => panic!("expected approval request, got {other:?}"),
    };

    provider.store.approval_requests[0].expires_at = now_ts().saturating_sub(1);

    match invoke_wallet(
        &mut provider,
        principal_id,
        "documents",
        WalletProviderOperationV2::ApproveAndSignManaged {
            request_id,
            reason: "approved".to_string(),
        },
    ) {
        Response::Error { code, message } => {
            assert_eq!(code, "invalid_request");
            assert!(message.contains("expired"));
        }
        other => panic!("expected expired approval rejection, got {other:?}"),
    }
}

#[test]
fn managed_accounts_reject_unimplemented_intents_before_recording_authority() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:managed-intents";
    let (account_id, _) = managed_evm_account(&mut provider, principal_id);

    for intent in [
        "auth_challenge",
        "capability_grant",
        "credential",
        "publish_envelope",
        "browser_connect",
        "revocation",
    ] {
        match invoke_wallet(
            &mut provider,
            principal_id,
            "system",
            WalletProviderOperationV2::RequestApproval {
                account_id: account_id.clone(),
                chain_namespace: "eip155:20".into(),
                intent: intent.into(),
                resource: format!("elastos://wallet/eip155:20/sign/{intent}"),
                reason: "Unsupported managed signature".into(),
                payload: json!({ "intent": intent }),
                expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
            },
        ) {
            Response::Error { code, .. } => {
                assert_eq!(code, "unsupported_managed_signing_intent")
            }
            other => panic!("expected {intent} to fail closed, got {other:?}"),
        }
    }
    assert!(provider.store.approval_requests.is_empty());
}

#[test]
fn persisted_unsupported_managed_intent_cannot_reach_signing() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:persisted-intent";
    let (account_id, address) = managed_evm_account(&mut provider, principal_id);
    let request_id = match invoke_wallet(
        &mut provider,
        principal_id,
        "browser",
        personal_sign_operation(&account_id, &address, "Persisted intent"),
    ) {
        Response::Ok { data: Some(data) } => data["approval_request"]["request_id"]
            .as_str()
            .unwrap()
            .to_string(),
        other => panic!("expected approval request, got {other:?}"),
    };
    provider.store.approval_requests[0].intent = "publish_envelope".to_string();

    match invoke_wallet(
        &mut provider,
        principal_id,
        "browser",
        WalletProviderOperationV2::ApproveAndSignManaged {
            request_id,
            reason: "Approved".into(),
        },
    ) {
        Response::Error { code, .. } => {
            assert_eq!(code, "unsupported_managed_signing_intent")
        }
        other => panic!("expected persisted intent rejection, got {other:?}"),
    }
    assert_eq!(
        provider.store.approval_requests[0].status,
        ApprovalStatus::Pending
    );
}

#[test]
fn active_approval_limit_is_principal_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let alice = "person:local:approval-limit-alice";
    let bob = "person:local:approval-limit-bob";
    let (alice_account_id, alice_address) = managed_evm_account(&mut provider, alice);
    let (bob_account_id, bob_address) = managed_evm_account(&mut provider, bob);
    assert!(matches!(
        invoke_wallet(
            &mut provider,
            alice,
            "browser",
            personal_sign_operation(&alice_account_id, &alice_address, "Request 0"),
        ),
        Response::Ok { .. }
    ));
    let template = provider.store.approval_requests[0].clone();
    // The clock was put back since the first one: the next stands behind it, and
    // lasts no longer than the clock says.
    provider.store.approval_requests[0].created_at += 5;
    let first = provider.store.approval_requests[0].created_at;
    let next = personal_sign_operation(&alice_account_id, &alice_address, "The next");
    let next = invoke_wallet(&mut provider, alice, "browser", next);
    assert!(matches!(next, Response::Ok { .. }));
    let mut both = provider.store.approval_requests.iter();
    let next = both
        .find(|one| one.request_id != template.request_id)
        .unwrap();
    assert_eq!(next.created_at, first + 1);
    assert!(next.expires_at <= now_ts() + APPROVAL_REQUEST_TTL_SECS);
    provider.store.approval_requests = vec![template.clone()];
    for index in 1..MAX_ACTIVE_APPROVAL_REQUESTS_PER_PRINCIPAL {
        let mut request = template.clone();
        request.request_id = format!("synthetic-active-request-{index}");
        request.created_at = request.created_at.saturating_add(index as u64);
        provider.store.approval_requests.push(request);
    }

    match invoke_wallet(
        &mut provider,
        alice,
        "browser",
        personal_sign_operation(&alice_account_id, &alice_address, "Over limit"),
    ) {
        Response::Error { code, .. } => assert_eq!(code, "approval_limit_reached"),
        other => panic!("expected active approval limit, got {other:?}"),
    }
    assert_eq!(
        provider
            .store
            .approval_requests
            .iter()
            .filter(|request| request.principal_id == alice)
            .count(),
        MAX_ACTIVE_APPROVAL_REQUESTS_PER_PRINCIPAL
    );
    assert!(matches!(
        invoke_wallet(
            &mut provider,
            bob,
            "browser",
            personal_sign_operation(&bob_account_id, &bob_address, "Bob remains independent"),
        ),
        Response::Ok { .. }
    ));
}

/// Two requests wait at the same time, and the clock is put back before their
/// answers. The answer that came last stands last, a yes and a no alike.
#[test]
fn an_answer_stands_behind_all_that_happened_before() {
    let person = "person:local:answers";
    for no_first in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut provider = init_provider(dir.path());
        let (account_id, address) = managed_evm_account(&mut provider, person);
        for text in ["one", "two"] {
            let asked = personal_sign_operation(&account_id, &address, text);
            let asked = invoke_wallet(&mut provider, person, "browser", asked);
            assert!(matches!(asked, Response::Ok { .. }), "{asked:?}");
        }
        for request in &mut provider.store.approval_requests {
            request.created_at += 10;
        }
        let asked = provider.store.approval_requests.clone();
        let (one, two) = (&asked[0].request_id, &asked[1].request_id);
        for no in [no_first, !no_first] {
            let answer = if no {
                WalletProviderOperationV2::RejectApproval {
                    request_id: two.clone(),
                    reason: "Rejected in Wallet".into(),
                }
            } else {
                WalletProviderOperationV2::ApproveAndSignManaged {
                    request_id: one.clone(),
                    reason: "approved".into(),
                }
            };
            let said = invoke_wallet(&mut provider, person, "browser", answer);
            assert!(matches!(said, Response::Ok { .. }), "{said:?}");
        }
        let ended = |id: &String| {
            let mut all = provider.store.approval_requests.iter();
            all.find(|one| &one.request_id == id).unwrap().clone()
        };
        let (yes, no) = (ended(one), ended(two));
        assert_eq!(yes.completed_at, yes.resolved_at);
        assert!(yes.resolved_at.min(no.resolved_at) > Some(asked[1].created_at));
        assert_eq!(yes.resolved_at > no.resolved_at, no_first);
        // The receipt says when it was signed, by the clock.
        assert!(yes.signature_receipt.unwrap().completed_at <= now_ts());
    }
}

/// Signed payments whose result never came stay on record for a late result.
/// Once the chain had its 24 hours they take no place from new requests.
#[test]
fn payments_without_a_result_do_not_end_signing() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let alice = "person:local:payments-alice";
    let (account_id, address) = managed_evm_account(&mut provider, alice);
    let sign = |provider: &mut WalletProvider, text: &str| {
        let operation = personal_sign_operation(&account_id, &address, text);
        invoke_wallet(provider, alice, "browser", operation)
    };
    assert!(sign(&mut provider, "Template").is_ok());
    let mut payment = provider.store.approval_requests.pop().unwrap();
    payment.intent = "transaction_intent".into();
    payment.status = ApprovalStatus::Completed;
    payment.signed_result = Some(json!({ "signed_transaction": "0x0202" }));
    for index in 0..MAX_ACTIVE_APPROVAL_REQUESTS_PER_PRINCIPAL {
        payment.request_id = format!("payment:{index}");
        provider.store.approval_requests.push(payment.clone());
    }
    let refused = sign(&mut provider, "Sign in");
    assert!(
        matches!(refused, Response::Error { ref code, .. } if code == "approval_limit_reached"),
        "payments that the chain can still confirm count: {refused:?}"
    );
    for request in &mut provider.store.approval_requests {
        request.expires_at =
            now_ts() - 1 - elastos_wallet_contract::WALLETCONNECT_TRANSACTION_COMPLETION_GRACE_SECS;
    }
    let signed_in = sign(&mut provider, "Sign in");
    assert!(signed_in.is_ok(), "{signed_in:?}");
    provider.save().unwrap();
    let kept = init_provider(dir.path()).store.approval_requests;
    let payments = kept.iter().filter(|r| r.request_id.starts_with("payment:"));
    assert_eq!(payments.count(), MAX_ACTIVE_APPROVAL_REQUESTS_PER_PRINCIPAL);
}

/// However much sites ask for, the owner's own payment finds a place.
#[test]
fn requests_of_sites_leave_places_for_the_owners_own() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let owner = "person:local:site-requests-owner";
    let (account_id, address) = managed_evm_account(&mut provider, owner);
    let mut taken = 0;
    for index in 0..MAX_ACTIVE_APPROVAL_REQUESTS_PER_PRINCIPAL + 1 {
        let message = format!("Request {index}");
        let operation = personal_sign_operation(&account_id, &address, &message);
        match invoke_wallet(&mut provider, owner, "browser", operation) {
            Response::Ok { .. } => taken += 1,
            Response::Error { code, .. } => assert_eq!(code, "approval_limit_reached"),
        }
    }
    let payment = WalletProviderOperationV2::RequestApproval {
        account_id,
        chain_namespace: "eip155:20".into(),
        intent: "transaction_intent".into(),
        resource: "elastos://chain/esc-mainnet/broadcast_transaction".into(),
        reason: "The owner's own payment".into(),
        payload: transaction_intent_payload(&address),
        expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
    };
    let response = invoke_wallet(&mut provider, owner, "wallet", payment);
    assert!(
        matches!(response, Response::Ok { .. }),
        "after {taken} requests of sites: {response:?}"
    );
    assert_eq!(taken, MAX_ACTIVE_SITE_REQUESTS_PER_PRINCIPAL);
}

#[test]
fn pruning_caps_resolved_history_without_evicting_live_authority() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let alice = "person:local:pruning-alice";
    let bob = "person:local:pruning-bob";
    let (account_id, address) = managed_evm_account(&mut provider, alice);
    assert!(matches!(
        invoke_wallet(
            &mut provider,
            alice,
            "browser",
            personal_sign_operation(&account_id, &address, "Template"),
        ),
        Response::Ok { .. }
    ));
    let template = provider.store.approval_requests[0].clone();
    let now = now_ts();
    let mut store = WalletStore::default();
    for (principal_id, count) in [
        (alice, MAX_RESOLVED_APPROVAL_HISTORY_PER_PRINCIPAL + 7),
        (bob, MAX_RESOLVED_APPROVAL_HISTORY_PER_PRINCIPAL),
    ] {
        for index in 0..count {
            let mut request = template.clone();
            request.principal_id = principal_id.to_string();
            request.request_id = format!("{principal_id}-resolved-{index}");
            request.status = ApprovalStatus::Rejected;
            request.created_at = index as u64;
            request.expires_at = now.saturating_sub(1);
            request.resolved_at = Some(now);
            store.approval_requests.push(request);
        }
    }
    for (principal_id, request_id, status) in [
        (alice, "alice-pending", ApprovalStatus::Pending),
        (bob, "bob-approved", ApprovalStatus::Approved),
    ] {
        let mut request = template.clone();
        request.principal_id = principal_id.to_string();
        request.request_id = request_id.to_string();
        request.status = status;
        request.expires_at = now.saturating_add(60);
        store.approval_requests.push(request);
    }
    let mut transaction = template;
    transaction.request_id = "alice-signed-unrecorded-transaction".to_string();
    transaction.status = ApprovalStatus::Completed;
    transaction.intent = "transaction_intent".to_string();
    transaction.expires_at = now.saturating_sub(1);
    transaction.signed_result = Some(json!({ "signed_transaction": "0x02f8" }));
    store.approval_requests.push(transaction);

    let pruned = prune_store(store, now);
    for principal_id in [alice, bob] {
        assert_eq!(
            pruned
                .approval_requests
                .iter()
                .filter(|request| {
                    request.principal_id == principal_id
                        && request.request_id.contains("-resolved-")
                })
                .count(),
            MAX_RESOLVED_APPROVAL_HISTORY_PER_PRINCIPAL
        );
    }
    for request_id in [
        "alice-pending",
        "bob-approved",
        "alice-signed-unrecorded-transaction",
    ] {
        assert!(pruned
            .approval_requests
            .iter()
            .any(|request| request.request_id == request_id));
    }
}

/// A signed payment that the chain never confirmed holds one of the open
/// places for 24 hours. Then it frees the place and stays in the history, also
/// behind many newer requests, and a late outcome is still recorded.
#[test]
fn an_old_unconfirmed_payment_frees_its_place_and_stays_in_the_history() {
    let day = elastos_wallet_contract::WALLETCONNECT_TRANSACTION_COMPLETION_GRACE_SECS;
    for (age, open) in [(day - 60, true), (day + 60, false)] {
        let dir = tempfile::tempdir().unwrap();
        let mut provider = init_provider(dir.path());
        let alice = "person:local:unconfirmed-alice";
        let (account_id, address) = managed_evm_account(&mut provider, alice);
        let ask = |provider: &mut WalletProvider, message: &str| {
            let operation = personal_sign_operation(&account_id, &address, message);
            invoke_wallet(provider, alice, "browser", operation)
        };
        assert!(matches!(ask(&mut provider, "First"), Response::Ok { .. }));
        let template = provider.store.approval_requests.pop().unwrap();
        let signed_at = now_ts() - age;
        for index in 0..MAX_ACTIVE_APPROVAL_REQUESTS_PER_PRINCIPAL {
            let mut payment = template.clone();
            payment.request_id = format!("payment-{index}");
            payment.intent = "transaction_intent".to_string();
            payment.status = ApprovalStatus::Completed;
            payment.created_at = signed_at;
            payment.expires_at = signed_at + 600;
            payment.completed_at = Some(signed_at);
            payment.signed_result = Some(json!({ "signed_transaction": "0x02f8" }));
            provider.store.approval_requests.push(payment);
        }
        let answer = ask(&mut provider, "Next");
        if open {
            assert!(
                matches!(&answer, Response::Error { code, .. } if code == "approval_limit_reached"),
                "{answer:?}"
            );
        } else {
            assert!(matches!(answer, Response::Ok { .. }), "{answer:?}");
        }
        for index in 0..=MAX_RESOLVED_APPROVAL_HISTORY_PER_PRINCIPAL {
            let mut newer = template.clone();
            newer.request_id = format!("newer-{index}");
            newer.status = ApprovalStatus::Rejected;
            provider.store.approval_requests.push(newer);
        }
        let kept = prune_store(std::mem::take(&mut provider.store), now_ts());
        let payments = kept.approval_requests.iter();
        assert_eq!(
            payments
                .filter(|request| request.request_id.starts_with("payment-"))
                .count(),
            MAX_ACTIVE_APPROVAL_REQUESTS_PER_PRINCIPAL
        );
    }
}

/// Contracts read only 27 or 28 in the last byte of a signature, so a site
/// gets that form for a message and for typed data.
#[test]
fn a_site_gets_signatures_that_contracts_accept() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:site-signature";
    let (account_id, address) = managed_evm_account(&mut provider, principal_id);
    let typed_data = typed_data_payload(&account_id, &address, json!(20));
    let typed_hash = eip712_payload_hash(&typed_data).unwrap();
    let mut requests = vec![(
        WalletProviderOperationV2::RequestApproval {
            account_id: account_id.clone(),
            chain_namespace: "eip155:20".into(),
            intent: "browser_typed_data_sign".into(),
            resource: "elastos://wallet/eip155:20/sign/browser_typed_data_sign".into(),
            reason: "Browser page requests typed data".into(),
            payload: typed_data,
            expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
        },
        typed_hash,
    )];
    for index in 0..16 {
        let message = format!("Message {index}");
        requests.push((
            personal_sign_operation(&account_id, &address, &message),
            ethereum_signed_message_hash(message.as_bytes()),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for (operation, hash) in requests {
        let request_id = match invoke_wallet(&mut provider, principal_id, "browser", operation) {
            Response::Ok { data: Some(data) } => data["approval_request"]["request_id"]
                .as_str()
                .unwrap()
                .to_string(),
            other => panic!("expected approval request, got {other:?}"),
        };
        let approve = WalletProviderOperationV2::ApproveAndSignManaged {
            request_id,
            reason: "Approved".into(),
        };
        let data = match invoke_wallet(&mut provider, principal_id, "wallet", approve) {
            Response::Ok { data: Some(data) } => data,
            other => panic!("expected signature, got {other:?}"),
        };
        let signature = data["approval_request"]["signed_result"]["signature"]
            .as_str()
            .unwrap();
        let last = hex::decode(&signature[2..]).unwrap()[64];
        assert!(matches!(last, 27 | 28), "last byte {last}");
        seen.insert(last);
        assert_eq!(
            normalize_evm_address(&recover_evm_address_from_hash(&hash, signature).unwrap()),
            normalize_evm_address(&address)
        );
    }
    assert_eq!(seen.len(), 2, "both forms were signed");
}

#[test]
fn eip712_domain_chain_is_rechecked_before_managed_signing() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:typed-chain";
    let (account_id, address) = managed_evm_account(&mut provider, principal_id);
    let operation = |payload| WalletProviderOperationV2::RequestApproval {
        account_id: account_id.clone(),
        chain_namespace: "eip155:20".into(),
        intent: "browser_typed_data_sign".into(),
        resource: "elastos://wallet/eip155:20/sign/browser_typed_data_sign".into(),
        reason: "Browser page requests typed data".into(),
        payload,
        expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
    };

    match invoke_wallet(
        &mut provider,
        principal_id,
        "browser",
        operation(typed_data_payload(&account_id, &address, json!(8453))),
    ) {
        Response::Error { code, message } => {
            assert_eq!(code, "invalid_browser_typed_data_sign");
            assert!(message.contains("domain.chainId"));
        }
        other => panic!("expected typed-data chain rejection, got {other:?}"),
    }
    let request_id = match invoke_wallet(
        &mut provider,
        principal_id,
        "browser",
        operation(typed_data_payload(&account_id, &address, json!("0x14"))),
    ) {
        Response::Ok { data: Some(data) } => data["approval_request"]["request_id"]
            .as_str()
            .unwrap()
            .to_string(),
        other => panic!("expected chain-bound typed approval, got {other:?}"),
    };
    let substituted_payload = typed_data_payload(&account_id, &address, json!(8453));
    provider.store.approval_requests[0].payload_hash = value_hash(&substituted_payload);
    provider.store.approval_requests[0].payload = substituted_payload;

    match invoke_wallet(
        &mut provider,
        principal_id,
        "browser",
        WalletProviderOperationV2::ApproveAndSignManaged {
            request_id,
            reason: "Approved".into(),
        },
    ) {
        Response::Error { code, message } => {
            assert_eq!(code, "invalid_browser_typed_data_sign");
            assert!(message.contains("domain.chainId"));
        }
        other => panic!("expected signing-time chain rejection, got {other:?}"),
    }
    assert_eq!(
        provider.store.approval_requests[0].status,
        ApprovalStatus::Pending
    );
}

/// A Browser signature names its chain in the payload the person reviews. It
/// must be the chain the approval was raised on, both when the request is
/// recorded and again when the account signs.
#[test]
fn browser_signature_payload_chain_must_match_the_requested_chain() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:signature-chain";
    let (account_id, address) = managed_evm_account(&mut provider, principal_id);
    let personal_sign = browser_personal_sign_payload(&account_id, &address, "Hello");
    let typed_data = typed_data_payload(&account_id, &address, json!(20));
    for (intent, payload, error_code) in [
        (
            "browser_personal_sign",
            personal_sign,
            "invalid_browser_personal_sign",
        ),
        (
            "browser_typed_data_sign",
            typed_data,
            "invalid_browser_typed_data_sign",
        ),
    ] {
        let operation = |chain_namespace: &str| WalletProviderOperationV2::RequestApproval {
            account_id: account_id.clone(),
            chain_namespace: chain_namespace.into(),
            intent: intent.into(),
            resource: format!("elastos://wallet/{chain_namespace}/sign/{intent}"),
            reason: "Browser page requests a signature".into(),
            payload: payload.clone(),
            expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
        };

        // The payload says Elastos Smart Chain; the approval says Base.
        match invoke_wallet(
            &mut provider,
            principal_id,
            "browser",
            operation("eip155:8453"),
        ) {
            Response::Error { code, message } => {
                assert_eq!(code, error_code);
                assert!(message.contains("requested chain"), "{message}");
            }
            other => panic!("expected {intent} chain rejection at creation, got {other:?}"),
        }

        let request_id = match invoke_wallet(
            &mut provider,
            principal_id,
            "browser",
            operation("eip155:20"),
        ) {
            Response::Ok { data: Some(data) } => data["approval_request"]["request_id"]
                .as_str()
                .unwrap()
                .to_string(),
            other => panic!("expected {intent} approval, got {other:?}"),
        };
        let stored = provider
            .store
            .approval_requests
            .iter_mut()
            .find(|request| request.request_id == request_id)
            .unwrap();
        stored.chain_namespace = "eip155:8453".to_string();

        match invoke_wallet(
            &mut provider,
            principal_id,
            "browser",
            WalletProviderOperationV2::ApproveAndSignManaged {
                request_id: request_id.clone(),
                reason: "Approved".into(),
            },
        ) {
            Response::Error { code, message } => {
                assert_eq!(code, error_code);
                assert!(message.contains("requested chain"), "{message}");
            }
            other => panic!("expected {intent} chain rejection at signing, got {other:?}"),
        }
        assert!(provider
            .store
            .approval_requests
            .iter()
            .any(|request| request.request_id == request_id
                && request.status != ApprovalStatus::Completed));
    }
}
