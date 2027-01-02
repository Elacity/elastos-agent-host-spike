use super::super::support::*;
use super::super::*;

#[test]
fn signature_request_records_pending_approval_without_signing() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:alice";
    let account_id = "wallet:eip155:20:0xabc";

    assert!(matches!(
        invoke_wallet(
            &mut provider,
            principal_id,
            "wallet-metamask",
            WalletProviderOperationV2::LinkVerifiedAccount {
                proof_binding_id: "proof:eip155:20:0xabc".into(),
                chain_namespace: "eip155:20".into(),
                address: "0xabc".into(),
                proof_type: "siwe".into(),
                label: None,

                provider_id: None,
                wallet_peer_name: None,
            },
        ),
        Response::Ok { .. }
    ));

    let response = invoke_wallet(
        &mut provider,
        principal_id,
        "documents",
        WalletProviderOperationV2::RequestApproval {
            account_id: account_id.into(),
            chain_namespace: "eip155:20".into(),
            intent: "publish_envelope".into(),
            resource: "elastos://content/publish".into(),
            reason: "Publish document revision".into(),
            payload: json!({"cid": "bafy-test", "revision": 1}),
            expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
        },
    );

    let request_id = match response {
        Response::Ok { data: Some(data) } => {
            assert_eq!(data["requires_approval"], true);
            assert!(data["signature"].is_null());
            let approval = &data["approval_request"];
            assert_eq!(approval["status"], "pending");
            assert_eq!(approval["intent"], "publish_envelope");
            assert_eq!(approval["account_id"], account_id);
            assert!(approval["payload_hash"].as_str().unwrap().starts_with("0x"));
            approval["request_id"].as_str().unwrap().to_string()
        }
        other => panic!("expected approval request, got {other:?}"),
    };

    let mut provider = init_provider(dir.path());
    match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet",
        WalletProviderOperationV2::ListApprovals {
            include_resolved: false,
        },
    ) {
        Response::Ok { data: Some(data) } => {
            let requests = data["approval_requests"].as_array().unwrap();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0]["request_id"], request_id);
        }
        other => panic!("expected approval list, got {other:?}"),
    }
}

#[test]
fn approval_request_can_be_rejected_and_hidden_from_pending_list() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:alice";
    let account_id = "wallet:eip155:20:0xabc";

    assert!(matches!(
        invoke_wallet(
            &mut provider,
            principal_id,
            "wallet-metamask",
            WalletProviderOperationV2::LinkVerifiedAccount {
                proof_binding_id: "proof:eip155:20:0xabc".into(),
                chain_namespace: "eip155:20".into(),
                address: "0xabc".into(),
                proof_type: "siwe".into(),
                label: None,

                provider_id: None,
                wallet_peer_name: None,
            },
        ),
        Response::Ok { .. }
    ));
    let request_id = match invoke_wallet(
        &mut provider,
        principal_id,
        "system",
        WalletProviderOperationV2::RequestApproval {
            account_id: account_id.into(),
            chain_namespace: "eip155:20".into(),
            intent: "credential".into(),
            resource: "elastos://wallet/eip155:20/sign/credential".into(),
            reason: "Issue credential".into(),
            payload: json!({"credential": "test"}),
            expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
        },
    ) {
        Response::Ok { data: Some(data) } => data["approval_request"]["request_id"]
            .as_str()
            .unwrap()
            .to_string(),
        other => panic!("expected approval request, got {other:?}"),
    };

    match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet",
        WalletProviderOperationV2::RejectApproval {
            request_id,
            reason: "Not now".into(),
        },
    ) {
        Response::Ok { data: Some(data) } => {
            assert_eq!(data["approval_request"]["status"], "rejected");
            assert_eq!(data["approval_request"]["rejection_reason"], "Not now");
        }
        other => panic!("expected rejection, got {other:?}"),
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
fn approval_request_can_be_approved_and_completed_without_exposing_raw_signature() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:alice";
    let signing_key = SigningKey::from_bytes((&[8u8; 32]).into()).unwrap();
    let address = test_address(&signing_key);
    let account_id = format!("wallet:eip155:20:{address}");

    assert!(matches!(
        invoke_wallet(
            &mut provider,
            principal_id,
            "wallet-metamask",
            WalletProviderOperationV2::LinkVerifiedAccount {
                proof_binding_id: format!("proof:eip155:20:{address}"),
                chain_namespace: "eip155:20".into(),
                address: address.clone(),
                proof_type: "siwe".into(),
                label: None,

                provider_id: None,
                wallet_peer_name: None,
            },
        ),
        Response::Ok { .. }
    ));
    let (request_id, payload_hash) = match invoke_wallet(
        &mut provider,
        principal_id,
        "documents",
        WalletProviderOperationV2::RequestApproval {
            account_id,
            chain_namespace: "eip155:20".into(),
            intent: "publish_envelope".into(),
            resource: "elastos://content/publish".into(),
            reason: "Publish document revision".into(),
            payload: json!({"cid": "bafy-test"}),
            expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
        },
    ) {
        Response::Ok { data: Some(data) } => (
            data["approval_request"]["request_id"]
                .as_str()
                .unwrap()
                .to_string(),
            data["approval_request"]["payload_hash"]
                .as_str()
                .unwrap()
                .to_string(),
        ),
        other => panic!("expected approval request, got {other:?}"),
    };

    let handoff_message = match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet-metamask",
        WalletProviderOperationV2::ApproveConnectorHandoff {
            request_id: request_id.clone(),
            reason: "Looks correct".into(),
        },
    ) {
        Response::Ok { data: Some(data) } => {
            assert_eq!(data["approval_request"]["status"], "approved");
            assert_eq!(data["approval_request"]["approval_reason"], "Looks correct");
            assert_eq!(data["handoff"]["status"], "awaiting_wallet_signature");
            assert!(data["signature"].is_null());
            data["handoff"]["message"].as_str().unwrap().to_string()
        }
        other => panic!("expected approval handoff, got {other:?}"),
    };

    let signature = sign_message(&signing_key, &handoff_message);
    match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet-metamask",
        WalletProviderOperationV2::CompleteConnectorHandoff {
            request_id,
            payload_hash,
            signature: Some(signature),
            signature_type: Some("personal_sign".into()),
            public_key: None,
            signer: address.clone(),
            transaction_hash: None,
        },
    ) {
        Response::Ok { data: Some(data) } => {
            assert_eq!(data["approval_request"]["status"], "completed");
            assert_eq!(
                data["signature_receipt"]["schema"],
                "elastos.wallet.signature_receipt/v1"
            );
            assert_eq!(data["signature_receipt"]["signer"], address);
            assert!(data["signature_receipt"]["signature_hash"]
                .as_str()
                .unwrap()
                .starts_with("0x"));
            assert!(data.get("signature").is_none());
        }
        other => panic!("expected completion receipt, got {other:?}"),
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
fn approval_external_bitcoin_request_completes_with_bip322_connector_signature() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:alice";
    let signing_key = bip322_test_signing_key();
    let address = bip322_test_address(&signing_key);
    let account_id = format!("wallet:{BITCOIN_MAINNET_CHAIN_NAMESPACE}:{address}");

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

    assert!(matches!(
        invoke_wallet(
            &mut provider,
            principal_id,
            "wallet",
            WalletProviderOperationV2::LinkVerifiedAccount {
                proof_binding_id: format!(
                    "proof:wallet:{BITCOIN_MAINNET_CHAIN_NAMESPACE}:{address}"
                ),
                chain_namespace: BITCOIN_MAINNET_CHAIN_NAMESPACE.into(),
                address: address.clone(),
                proof_type: "bip322_simple".into(),
                label: Some("Bitcoin".into()),

                provider_id: None,
                wallet_peer_name: None,
            },
        ),
        Response::Ok { .. }
    ));
    let (request_id, payload_hash) = match invoke_wallet(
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
        Response::Ok { data: Some(data) } => {
            let approval = &data["approval_request"];
            assert_eq!(approval["connector_id"], "wallet");
            assert_eq!(approval["proof_type"], "bip322_simple");
            (
                approval["request_id"].as_str().unwrap().to_string(),
                approval["payload_hash"].as_str().unwrap().to_string(),
            )
        }
        other => panic!("expected BTC approval request, got {other:?}"),
    };

    let handoff_message = match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet",
        WalletProviderOperationV2::ApproveConnectorHandoff {
            request_id: request_id.clone(),
            reason: "Approved Bitcoin proof".into(),
        },
    ) {
        Response::Ok { data: Some(data) } => {
            assert_eq!(data["handoff"]["status"], "awaiting_wallet_signature");
            assert_eq!(data["handoff"]["signer"], address);
            assert_eq!(data["handoff"]["payload_hash"], payload_hash);
            data["handoff"]["message"].as_str().unwrap().to_string()
        }
        other => panic!("expected Bitcoin handoff, got {other:?}"),
    };
    assert_eq!(handoff_message, message);

    let signature = sign_bip322_simple_p2wpkh(&signing_key, &address, &handoff_message);
    match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet",
        WalletProviderOperationV2::CompleteConnectorHandoff {
            request_id,
            payload_hash,
            signature: Some(signature),
            signature_type: Some(BITCOIN_PROOF_BIP322_SIMPLE.into()),
            public_key: None,
            signer: address.clone(),
            transaction_hash: None,
        },
    ) {
        Response::Ok { data: Some(data) } => {
            assert_eq!(data["approval_request"]["status"], "completed");
            assert_eq!(data["signature_receipt"]["signer"], address);
            assert!(data["signature_receipt"]["signature_hash"]
                .as_str()
                .unwrap()
                .starts_with("0x"));
            assert!(data.get("signature").is_none());
        }
        other => panic!("expected Bitcoin completion receipt, got {other:?}"),
    }
}

#[test]
fn approval_completion_rejects_signature_from_wrong_evm_key() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:alice";
    let signing_key = SigningKey::from_bytes((&[9u8; 32]).into()).unwrap();
    let wrong_key = SigningKey::from_bytes((&[10u8; 32]).into()).unwrap();
    let address = test_address(&signing_key);
    let account_id = format!("wallet:eip155:20:{address}");

    assert!(matches!(
        invoke_wallet(
            &mut provider,
            principal_id,
            "wallet-metamask",
            WalletProviderOperationV2::LinkVerifiedAccount {
                proof_binding_id: format!("proof:eip155:20:{address}"),
                chain_namespace: "eip155:20".into(),
                address: address.clone(),
                proof_type: "siwe".into(),
                label: None,

                provider_id: None,
                wallet_peer_name: None,
            },
        ),
        Response::Ok { .. }
    ));
    let (request_id, payload_hash) = match invoke_wallet(
        &mut provider,
        principal_id,
        "documents",
        WalletProviderOperationV2::RequestApproval {
            account_id,
            chain_namespace: "eip155:20".into(),
            intent: "publish_envelope".into(),
            resource: "elastos://content/publish".into(),
            reason: "Publish document revision".into(),
            payload: json!({"cid": "bafy-test"}),
            expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
        },
    ) {
        Response::Ok { data: Some(data) } => (
            data["approval_request"]["request_id"]
                .as_str()
                .unwrap()
                .to_string(),
            data["approval_request"]["payload_hash"]
                .as_str()
                .unwrap()
                .to_string(),
        ),
        other => panic!("expected approval request, got {other:?}"),
    };
    let handoff_message = match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet-metamask",
        WalletProviderOperationV2::ApproveConnectorHandoff {
            request_id: request_id.clone(),
            reason: "approved".to_string(),
        },
    ) {
        Response::Ok { data: Some(data) } => {
            data["handoff"]["message"].as_str().unwrap().to_string()
        }
        other => panic!("expected approval handoff, got {other:?}"),
    };
    let wrong_signature = sign_message(&wrong_key, &handoff_message);

    match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet-metamask",
        WalletProviderOperationV2::CompleteConnectorHandoff {
            request_id,
            payload_hash,
            signature: Some(wrong_signature),
            signature_type: Some("personal_sign".into()),
            public_key: None,
            signer: address,
            transaction_hash: None,
        },
    ) {
        Response::Error { code, message } => {
            assert_eq!(code, "invalid_signature");
            assert!(message.contains("signer mismatch"));
        }
        other => panic!("expected signer mismatch rejection, got {other:?}"),
    }
}

#[test]
fn approval_external_request_cannot_complete_after_expiry() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:alice";
    let signing_key = SigningKey::from_bytes((&[11u8; 32]).into()).unwrap();
    let address = test_address(&signing_key);
    let account_id = format!("wallet:eip155:20:{address}");

    assert!(matches!(
        invoke_wallet(
            &mut provider,
            principal_id,
            "wallet-metamask",
            WalletProviderOperationV2::LinkVerifiedAccount {
                proof_binding_id: format!("proof:eip155:20:{address}"),
                chain_namespace: "eip155:20".into(),
                address: address.clone(),
                proof_type: "siwe".into(),
                label: None,

                provider_id: None,
                wallet_peer_name: None,
            },
        ),
        Response::Ok { .. }
    ));
    let (request_id, payload_hash) = match invoke_wallet(
        &mut provider,
        principal_id,
        "documents",
        WalletProviderOperationV2::RequestApproval {
            account_id,
            chain_namespace: "eip155:20".into(),
            intent: "publish_envelope".into(),
            resource: "elastos://content/publish".into(),
            reason: "Publish document revision".into(),
            payload: json!({"cid": "bafy-expired-external"}),
            expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
        },
    ) {
        Response::Ok { data: Some(data) } => (
            data["approval_request"]["request_id"]
                .as_str()
                .unwrap()
                .to_string(),
            data["approval_request"]["payload_hash"]
                .as_str()
                .unwrap()
                .to_string(),
        ),
        other => panic!("expected approval request, got {other:?}"),
    };
    let handoff_message = match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet-metamask",
        WalletProviderOperationV2::ApproveConnectorHandoff {
            request_id: request_id.clone(),
            reason: "approved".to_string(),
        },
    ) {
        Response::Ok { data: Some(data) } => {
            data["handoff"]["message"].as_str().unwrap().to_string()
        }
        other => panic!("expected approval handoff, got {other:?}"),
    };
    provider.store.approval_requests[0].expires_at = now_ts().saturating_sub(1);
    let signature = sign_message(&signing_key, &handoff_message);

    match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet-metamask",
        WalletProviderOperationV2::CompleteConnectorHandoff {
            request_id,
            payload_hash,
            signature: Some(signature),
            signature_type: Some("personal_sign".into()),
            public_key: None,
            signer: address,
            transaction_hash: None,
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
fn wallet_refusal_resolves_only_its_approved_handoff_and_is_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:alice";
    let signing_key = SigningKey::from_bytes((&[8u8; 32]).into()).unwrap();
    let address = test_address(&signing_key);
    let account_id = format!("wallet:eip155:20:{address}");

    assert!(matches!(
        invoke_wallet(
            &mut provider,
            principal_id,
            "wallet-metamask",
            WalletProviderOperationV2::LinkVerifiedAccount {
                proof_binding_id: format!("proof:eip155:20:{address}"),
                chain_namespace: "eip155:20".into(),
                address: address.clone(),
                proof_type: "siwe".into(),
                label: None,

                provider_id: None,
                wallet_peer_name: None,
            },
        ),
        Response::Ok { .. }
    ));
    let (request_id, payload_hash) = match invoke_wallet(
        &mut provider,
        principal_id,
        "documents",
        WalletProviderOperationV2::RequestApproval {
            account_id,
            chain_namespace: "eip155:20".into(),
            intent: "publish_envelope".into(),
            resource: "elastos://content/publish".into(),
            reason: "Publish document revision".into(),
            payload: json!({"cid": "bafy-test"}),
            expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
        },
    ) {
        Response::Ok { data: Some(data) } => (
            data["approval_request"]["request_id"]
                .as_str()
                .unwrap()
                .to_string(),
            data["approval_request"]["payload_hash"]
                .as_str()
                .unwrap()
                .to_string(),
        ),
        other => panic!("expected approval request, got {other:?}"),
    };

    let handoff_message = match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet-metamask",
        WalletProviderOperationV2::ApproveConnectorHandoff {
            request_id: request_id.clone(),
            reason: "Looks correct".into(),
        },
    ) {
        Response::Ok { data: Some(data) } => {
            assert_eq!(data["approval_request"]["status"], "approved");
            assert_eq!(data["approval_request"]["approval_reason"], "Looks correct");
            assert_eq!(data["handoff"]["status"], "awaiting_wallet_signature");
            assert!(data["signature"].is_null());
            data["handoff"]["message"].as_str().unwrap().to_string()
        }
        other => panic!("expected approval handoff, got {other:?}"),
    };

    for (actor, reason) in [
        ("wallet-unisat", "Declined by wallet"),
        ("wallet", "Declined by wallet"),
        ("wallet-metamask", "arbitrary rejection"),
    ] {
        assert!(matches!(
            invoke_wallet(
                &mut provider,
                principal_id,
                actor,
                WalletProviderOperationV2::RejectApproval {
                    request_id: request_id.clone(),
                    reason: reason.into()
                }
            ),
            Response::Error { .. }
        ));
    }
    match invoke_wallet(
        &mut provider,
        principal_id,
        "wallet-metamask",
        WalletProviderOperationV2::RejectApproval {
            request_id: request_id.clone(),
            reason: "Declined by wallet".into(),
        },
    ) {
        Response::Ok { data: Some(data) } => {
            assert_eq!(data["approval_request"]["status"], "rejected");
            assert_eq!(
                data["approval_request"]["rejection_reason"],
                "Declined by wallet"
            );
            assert!(data["approval_request"]["approved_at"].is_number());
            assert_eq!(data["approval_request"]["wallet_outcome"], "declined");
        }
        other => panic!("expected terminal wallet refusal, got {other:?}"),
    }
    let saved = load_store(provider.store_path.as_ref().unwrap()).unwrap();
    assert_eq!(
        saved
            .approval_requests
            .iter()
            .find(|r| r.request_id == request_id)
            .unwrap()
            .wallet_outcome,
        Some(WalletOutcome::Declined)
    );
    assert!(matches!(
        invoke_wallet(
            &mut provider,
            principal_id,
            "wallet-metamask",
            WalletProviderOperationV2::RejectApproval {
                request_id: request_id.clone(),
                reason: "Declined by wallet".into()
            }
        ),
        Response::Error { .. }
    ));
    let signature = sign_message(&signing_key, &handoff_message);
    assert!(matches!(
        invoke_wallet(
            &mut provider,
            principal_id,
            "wallet-metamask",
            WalletProviderOperationV2::CompleteConnectorHandoff {
                request_id,
                payload_hash,
                signature: Some(signature),
                signature_type: Some("personal_sign".into()),
                public_key: None,
                signer: address,
                transaction_hash: None
            }
        ),
        Response::Error { .. }
    ));
}

/// Removing an outside wallet ends its open requests: nothing that waited for a
/// yes, and nothing already handed to the wallet, can still complete. Another
/// account's request stays.
#[test]
fn removing_an_account_ends_its_waiting_and_approved_requests() {
    for connector in ["wallet-metamask", "wallet-walletconnect", "wallet-unisat"] {
        let dir = tempfile::tempdir().unwrap();
        let mut provider = init_provider(dir.path());
        let principal_id = "person:local:alice";
        let key = SigningKey::from_bytes((&[8u8; 32]).into()).unwrap();
        let other_key = SigningKey::from_bytes((&[9u8; 32]).into()).unwrap();
        let request = |provider: &mut WalletProvider, key: &SigningKey, message: &str| {
            let address = test_address(key);
            let account_id = format!("wallet:eip155:20:{address}");
            invoke_wallet(
                provider,
                principal_id,
                connector,
                WalletProviderOperationV2::LinkVerifiedAccount {
                    proof_binding_id: format!("proof:eip155:20:{address}"),
                    chain_namespace: "eip155:20".into(),
                    address: address.clone(),
                    proof_type: "siwe".into(),
                    label: None,
                    provider_id: None,
                    wallet_peer_name: None,
                },
            );
            match invoke_wallet(
                provider,
                principal_id,
                "browser",
                WalletProviderOperationV2::RequestApproval {
                    account_id: account_id.clone(),
                    chain_namespace: "eip155:20".into(),
                    intent: "browser_personal_sign".into(),
                    resource: "elastos://browser/wallet/personal_sign".into(),
                    reason: "Sign message for site".into(),
                    payload: browser_personal_sign_payload(&account_id, &address, message),
                    expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
                },
            ) {
                Response::Ok { data: Some(data) } => data["approval_request"].clone(),
                other => panic!("expected approval request, got {other:?}"),
            }
        };
        let waiting = request(&mut provider, &key, "waiting");
        let approved = request(&mut provider, &key, "approved");
        let kept = request(&mut provider, &other_key, "kept");
        let hand_off = |provider: &mut WalletProvider, request: &Value| {
            invoke_wallet(
                provider,
                principal_id,
                connector,
                WalletProviderOperationV2::ApproveConnectorHandoff {
                    request_id: request["request_id"].as_str().unwrap().into(),
                    reason: "Looks correct".into(),
                },
            )
        };
        assert!(matches!(
            hand_off(&mut provider, &approved),
            Response::Ok { .. }
        ));
        let removed = invoke_wallet(
            &mut provider,
            principal_id,
            "wallet",
            WalletProviderOperationV2::RevokeAccount {
                account_id: approved["account_id"].as_str().unwrap().into(),
            },
        );
        assert!(matches!(removed, Response::Ok { .. }), "{removed:?}");

        // The same answers hold after the provider starts again.
        for start in 0..2 {
            if start == 1 {
                provider = init_provider(dir.path());
            }
            assert!(
                matches!(hand_off(&mut provider, &waiting), Response::Error { .. }),
                "{connector}: a waiting request ended with its account"
            );
            let completed = invoke_wallet(
                &mut provider,
                principal_id,
                connector,
                WalletProviderOperationV2::CompleteConnectorHandoff {
                    request_id: approved["request_id"].as_str().unwrap().into(),
                    payload_hash: approved["payload_hash"].as_str().unwrap().into(),
                    signature: Some(sign_message(&key, "approved")),
                    signature_type: Some("personal_sign".into()),
                    public_key: None,
                    signer: approved["address"].as_str().unwrap().into(),
                    transaction_hash: None,
                },
            );
            assert!(
                matches!(completed, Response::Error { ref message, .. } if message.contains("must be approved")),
                "{connector}: an approved request ended with its account: {completed:?}"
            );
        }
        assert!(matches!(
            hand_off(&mut provider, &kept),
            Response::Ok { .. }
        ));
    }
}

/// A store from before accounts ended their requests can hold an open request
/// of a removed account. It ends when the provider starts, and stays ended.
#[test]
fn a_request_of_an_account_removed_earlier_ends_at_the_next_start() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:alice";
    let address = "0x3333333333333333333333333333333333333333";
    let account_id = format!("wallet:eip155:20:{address}");
    invoke_wallet(
        &mut provider,
        principal_id,
        "wallet-walletconnect",
        WalletProviderOperationV2::LinkVerifiedAccount {
            proof_binding_id: format!("proof:eip155:20:{address}"),
            chain_namespace: "eip155:20".into(),
            address: address.into(),
            proof_type: "siwe".into(),
            label: None,
            provider_id: None,
            wallet_peer_name: None,
        },
    );
    let requested = invoke_wallet(
        &mut provider,
        principal_id,
        "system",
        WalletProviderOperationV2::RequestApproval {
            account_id,
            chain_namespace: "eip155:20".into(),
            intent: "transaction_intent".into(),
            resource: "elastos://chain/esc-mainnet/broadcast_transaction".into(),
            reason: "Send EVM transaction".into(),
            payload: transaction_intent_payload(address),
            expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
        },
    );
    assert!(matches!(requested, Response::Ok { .. }), "{requested:?}");
    // The older provider marked the account only.
    let waiting = provider.store.approval_requests[0].clone();
    let mut approved = waiting.clone();
    approved.request_id = "request:approved".into();
    approved.status = ApprovalStatus::Approved;
    approved.approved_at = Some(now_ts());
    let mut finished = waiting.clone();
    finished.request_id = "request:finished".into();
    finished.status = ApprovalStatus::Rejected;
    finished.rejection_reason = Some("Rejected in Wallet".into());
    // The clock was put back since that no.
    let last = now_ts() + 10;
    finished.resolved_at = Some(last);
    provider
        .store
        .approval_requests
        .extend([approved, finished]);
    provider.store.accounts[0].revoked_at = Some(now_ts());
    provider.save().unwrap();
    drop(provider);

    for _ in 0..2 {
        let provider = init_provider(dir.path());
        let reason = |id: &str| {
            let request = provider
                .store
                .approval_requests
                .iter()
                .find(|request| request.request_id == id)
                .unwrap();
            assert_eq!(request.status, ApprovalStatus::Rejected, "{id}");
            let ended_now = id != "request:finished";
            assert_eq!(request.resolved_at > Some(last), ended_now, "{id}");
            request.rejection_reason.clone().unwrap()
        };
        assert_eq!(reason(&waiting.request_id), "Wallet account was removed");
        assert_eq!(
            reason("request:approved"),
            elastos_wallet_contract::WALLETCONNECT_DISMISSAL_REASON
        );
        assert_eq!(reason("request:finished"), "Rejected in Wallet");
    }
}

/// A send that the phone may already have made keeps its place for a late
/// receipt when its account is removed, and stays dismissed.
#[test]
fn removing_an_account_dismisses_its_approved_walletconnect_send() {
    let dir = tempfile::tempdir().unwrap();
    let mut provider = init_provider(dir.path());
    let principal_id = "person:local:alice";
    let connector = "wallet-walletconnect";
    let address = "0x3333333333333333333333333333333333333333";
    let account_id = format!("wallet:eip155:20:{address}");
    invoke_wallet(
        &mut provider,
        principal_id,
        connector,
        WalletProviderOperationV2::LinkVerifiedAccount {
            proof_binding_id: format!("proof:eip155:20:{address}"),
            chain_namespace: "eip155:20".into(),
            address: address.into(),
            proof_type: "siwe".into(),
            label: None,
            provider_id: None,
            wallet_peer_name: None,
        },
    );
    let request = match invoke_wallet(
        &mut provider,
        principal_id,
        "system",
        WalletProviderOperationV2::RequestApproval {
            account_id: account_id.clone(),
            chain_namespace: "eip155:20".into(),
            intent: "transaction_intent".into(),
            resource: "elastos://chain/esc-mainnet/broadcast_transaction".into(),
            reason: "Send EVM transaction".into(),
            payload: transaction_intent_payload(address),
            expires_at: now_ts().saturating_add(APPROVAL_REQUEST_TTL_SECS),
        },
    ) {
        Response::Ok { data: Some(data) } => data["approval_request"].clone(),
        other => panic!("expected approval request, got {other:?}"),
    };
    let request_id = request["request_id"].as_str().unwrap().to_string();
    assert!(matches!(
        invoke_wallet(
            &mut provider,
            principal_id,
            connector,
            WalletProviderOperationV2::ApproveConnectorHandoff {
                request_id: request_id.clone(),
                reason: "Approved transaction".into(),
            },
        ),
        Response::Ok { .. }
    ));
    invoke_wallet(
        &mut provider,
        principal_id,
        "wallet",
        WalletProviderOperationV2::RevokeAccount { account_id },
    );
    let ended = provider.store.approval_requests[0].clone();
    assert_eq!(ended.status, ApprovalStatus::Rejected);
    assert_eq!(
        ended.rejection_reason.as_deref(),
        Some(elastos_wallet_contract::WALLETCONNECT_DISMISSAL_REASON)
    );
    match invoke_wallet(
        &mut provider,
        principal_id,
        connector,
        WalletProviderOperationV2::CompleteConnectorHandoff {
            request_id,
            payload_hash: request["payload_hash"].as_str().unwrap().into(),
            signature: None,
            signature_type: None,
            public_key: None,
            signer: address.into(),
            transaction_hash: Some(format!("0x{}", "a".repeat(64))),
        },
    ) {
        Response::Ok { data: Some(data) } => {
            assert_eq!(data["approval_request"]["status"], "rejected");
        }
        other => panic!("expected the late receipt, got {other:?}"),
    }
}
