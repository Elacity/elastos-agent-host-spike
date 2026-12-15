use super::chain_provider_protocol::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn sink<T>(value: T) {
    std::hint::black_box(value);
}

fn decode(frame: Value) -> Request {
    decode_request_frame(&frame.to_string())
        .unwrap_or_else(|err| panic!("{frame} rejected {err:?}"))
}

fn read_protocol_types() {
    let schemas = [
        NODE_LIFECYCLE_STATE_SCHEMA,
        PROTECTED_CONTENT_POLICY_SCHEMA,
        PROTECTED_CONTENT_CREATOR_MINT_SCHEMA,
        PROTECTED_CONTENT_CREATOR_MINT_SOURCE_SCHEMA,
        PROTECTED_CONTENT_MARKET_SOURCE_SCHEMA,
        PROTECTED_CONTENT_MINT_RECEIPT_SCHEMA,
        PROTECTED_CONTENT_VERIFIED_LISTING_SCHEMA,
        PROTECTED_CONTENT_ITEM_SCHEMA,
        PROTECTED_CONTENT_KID_BINDING_SCHEMA,
        PROTECTED_CONTENT_ITEM_OFFERS_SCHEMA,
        PROTECTED_CONTENT_ITEM_FINALITY_SCHEMA,
        PROTECTED_CONTENT_PURCHASE_SCHEMA,
        PROTECTED_CONTENT_PURCHASE_ACCESS_SCHEMA,
        PROTECTED_CONTENT_ITEM_ACCESS_SCHEMA,
    ];
    assert!(schemas
        .iter()
        .all(|schema| schema.contains("elastos.chain")));
    assert_eq!(
        default_protected_content_mint_confirmations(),
        PROTECTED_CONTENT_MINT_CONFIRMATIONS_FLOOR
    );
    sink(PROTECTED_CONTENT_OFFERS_MAX);
    sink((
        ChainKind::EvmJsonRpc,
        ChainKind::MainchainRest,
        ChainKind::BitcoinCoreRpc,
        ChainKind::BitcoinRest,
        ChainProofKind::Status,
        ChainProofKind::SyncHealth,
        NodeLifecycleAction::Status,
        NodeLifecycleAction::Start,
        NodeLifecycleAction::Stop,
        NodeLifecycleAction::Restart,
        ProtectedContentAccessBlock::Finalized,
        ProtectedContentAccessBlock::Latest,
    ));
    sink(ProtectedContentPolicyAction::View.to_contract_action());
    sink(ProtectedContentPolicyAction::Stream.to_contract_action());
    sink(ProtectedContentPolicyAction::Download.to_contract_action());
    sink(ProtectedContentPolicyAction::Execute.to_contract_action());
    sink(RightsMethodAbi::HasAccessByContentIdAddressBytes16.to_contract_abi());
    let abi = ProtectedContentCreatorMintAbi::ElacityMintV1;
    sink((abi.selector(), abi.function(), abi.asset_created_topic0()));
    let network = ChainNetwork {
        id: "esc".to_string(),
        display_name: "ESC".to_string(),
        kind: ChainKind::EvmJsonRpc,
        chain_id: Some(20),
        native_symbol: "ELA".to_string(),
        provider: "chain".to_string(),
        mainnet: true,
        explorer_url: Some("https://explorer.example".to_string()),
        rpc_url: "https://rpc.example".to_string(),
        rights_methods: vec![RightsMethod {
            id: "access".to_string(),
            contract: "0x1".to_string(),
            abi: RightsMethodAbi::HasAccessByContentIdAddressBytes16,
            selector: "0x1".to_string(),
            protected_content_policies: vec![ProtectedContentPolicySource {
                action: ProtectedContentPolicyAction::View,
                evidence_rpc_urls: vec!["https://rpc.example".to_string()],
            }],
        }],
        protected_content_creator_mint: Some(ProtectedContentCreatorMintMethod {
            ledger: "0x2".to_string(),
            pay_token: "0x0".to_string(),
            pay_tokens: vec![ProtectedContentPayToken {
                symbol: "ELA".to_string(),
                address: "0x0".to_string(),
                decimals: 18,
            }],
            asset_created_emitter: "0x3".to_string(),
            abi: ProtectedContentCreatorMintAbi::ElacityMintV1,
            mint_confirmations: default_protected_content_mint_confirmations(),
        }),
        protected_content_market: Some(ProtectedContentMarketMethod {
            authority_gateway_contract: "0x4".to_string(),
            evidence_rpc_urls: vec!["https://rpc.example".to_string()],
        }),
        plain_http_rpc_hosts: vec!["rpc.local".to_string()],
    };
    let view = network.public_view();
    assert_eq!(view["id"], "esc");
    assert_eq!(view["rights_methods"][0]["id"], "access");
    let ChainNetwork {
        id,
        display_name,
        kind,
        chain_id,
        native_symbol,
        provider,
        mainnet,
        explorer_url,
        rpc_url,
        rights_methods,
        protected_content_creator_mint,
        protected_content_market,
        plain_http_rpc_hosts,
    } = network;
    sink((
        id,
        display_name,
        kind,
        chain_id,
        native_symbol,
        provider,
        mainnet,
        explorer_url,
        rpc_url,
        plain_http_rpc_hosts,
    ));
    for method in rights_methods {
        let RightsMethod {
            id,
            contract,
            abi,
            selector,
            protected_content_policies,
        } = method;
        sink((id, contract, abi, selector));
        for policy in protected_content_policies {
            let ProtectedContentPolicySource {
                action,
                evidence_rpc_urls,
            } = policy;
            sink((action, evidence_rpc_urls));
        }
    }
    let mint = protected_content_creator_mint.expect("mint method");
    let ProtectedContentCreatorMintMethod {
        ledger,
        pay_token,
        pay_tokens,
        asset_created_emitter,
        abi,
        mint_confirmations,
    } = mint;
    sink((
        ledger,
        pay_token,
        asset_created_emitter,
        abi,
        mint_confirmations,
    ));
    for token in pay_tokens {
        let ProtectedContentPayToken {
            symbol,
            address,
            decimals,
        } = token;
        sink((symbol, address, decimals));
    }
    let market = protected_content_market.expect("market method");
    let ProtectedContentMarketMethod {
        authority_gateway_contract,
        evidence_rpc_urls,
    } = market;
    sink((authority_gateway_contract, evidence_rpc_urls));
    let mut networks = BTreeMap::new();
    for (name, state) in [
        ("not", NodeLifecycleStateKind::NotConfigured),
        ("ext", NodeLifecycleStateKind::ExternalLoopback),
        ("managed", NodeLifecycleStateKind::ManagedLocal),
        ("remote", NodeLifecycleStateKind::RemoteBackend),
    ] {
        networks.insert(
            name.to_string(),
            PersistedNodeLifecycleState {
                state,
                managed: true,
                first_seen_at: 1,
                updated_at: 2,
            },
        );
    }
    let NodeLifecycleStateFile { schema, networks } = NodeLifecycleStateFile {
        schema: NODE_LIFECYCLE_STATE_SCHEMA.to_string(),
        networks,
    };
    sink(schema);
    for (_name, state) in networks {
        let PersistedNodeLifecycleState {
            state,
            managed,
            first_seen_at,
            updated_at,
        } = state;
        sink((state, managed, first_seen_at, updated_at));
    }
    match Response::ok(json!({"ok": true})) {
        Response::Ok { data } => sink(data),
        Response::Error { code, message } => sink((code, message)),
    }
    match Response::empty_ok() {
        Response::Ok { data } => sink(data),
        Response::Error { code, message } => sink((code, message)),
    }
}

fn read_basic(request: Request) {
    match request {
        Request::Init { config } => sink(config),
        Request::Networks
        | Request::Shutdown
        | Request::DescribeProtectedContentCreatorMintSource => {}
        Request::Status { network }
        | Request::BlockNumber { network }
        | Request::SyncHealth { network }
        | Request::MaxPriorityFeePerGas { network }
        | Request::GasPrice { network }
        | Request::DescribeProtectedContentMarketSource { network } => sink(network),
        Request::Balance {
            network,
            address,
            block,
        }
        | Request::TransactionCount {
            network,
            address,
            block,
        }
        | Request::Code {
            network,
            address,
            block,
        } => sink((network, address, block)),
        Request::ContractCall {
            network,
            to,
            data,
            block,
        } => sink((network, to, data, block)),
        Request::EstimateGas {
            network,
            from,
            to,
            value,
            data,
        } => sink((network, from, to, value, data)),
        Request::BlockByNumber {
            network,
            block,
            full,
        } => sink((network, block, full)),
        Request::FeeHistory {
            network,
            block_count,
            newest_block,
            reward_percentiles,
        } => sink((network, block_count, newest_block, reward_percentiles)),
        Request::Logs { network, filter } => sink((network, filter)),
        Request::Transaction { network, hash } | Request::Receipt { network, hash } => {
            sink((network, hash))
        }
        other => panic!("unexpected basic request {other:?}"),
    }
}

fn read_protected(request: Request) {
    match request {
        Request::ProtectedContentRightsEvidence {
            signed_runtime_release_operation,
        } => sink(signed_runtime_release_operation),
        Request::ResolveProtectedContentPolicy {
            encrypted_content,
            content_access_id,
            action,
            expected_item,
        } => {
            sink((
                encrypted_content,
                content_access_id,
                action.to_contract_action(),
            ));
            if let Some(item) = expected_item {
                let ProtectedContentExpectedItem {
                    channel,
                    token_id,
                    creator,
                } = item;
                sink((channel, token_id, creator));
            }
        }
        Request::ResolveProtectedContentCreatorMint {
            creator,
            token_uri,
            content_access_id,
            copies,
            price,
            royalties,
            op_type_code,
            reseller_cut,
            ledger,
            pay_token,
        } => {
            sink((
                creator,
                token_uri,
                content_access_id,
                copies,
                price,
                op_type_code,
                reseller_cut,
                ledger,
                pay_token,
            ));
            for share in royalties {
                let ProtectedContentRoyaltyShare { address, units } = share;
                sink((address, units));
            }
        }
        Request::ResolveProtectedContentMintReceipt {
            network,
            hash,
            creator,
            ledger,
            token_uri,
            op_type_code,
        } => sink((network, hash, creator, ledger, token_uri, op_type_code)),
        Request::ResolveProtectedContentVerifiedListing {
            network,
            seller,
            ledger,
            token_id,
        } => sink((network, seller, ledger, token_id)),
        Request::ResolveProtectedContentItem {
            network,
            ledger,
            token_id,
        }
        | Request::ResolveProtectedContentItemOffers {
            network,
            ledger,
            token_id,
        } => sink((network, ledger, token_id)),
        Request::ResolveProtectedContentKidBinding {
            network,
            content_access_id,
        } => sink((network, content_access_id)),
        Request::ClassifyProtectedContentItemFinality {
            network,
            ledger,
            token_id,
            content_access_id,
        } => sink((network, ledger, token_id, content_access_id)),
        Request::ResolveProtectedContentPaymentProcessor { network, operative } => {
            sink((network, operative))
        }
        Request::ResolveProtectedContentChannelAccess {
            network,
            account,
            channels,
        } => sink((network, account, channels)),
        other => panic!("unexpected protected request {other:?}"),
    }
}

fn read_trade(request: Request) {
    match request {
        Request::ResolveProtectedContentPurchase {
            seller,
            chain_namespace,
            network,
            ledger,
            token_id,
        } => sink((seller, chain_namespace, network, ledger, token_id)),
        Request::ResolveProtectedContentPurchaseAccess {
            request_id,
            network,
            wallet,
            content_access_id,
            block,
        } => sink((request_id, network, wallet, content_access_id, block)),
        Request::ResolveProtectedContentItemAccess {
            request_id,
            network,
            wallet,
            ledger,
            token_id,
            block,
        } => sink((request_id, network, wallet, ledger, token_id, block)),
        Request::Proof {
            network,
            proof_kind,
            subject,
        } => sink((network, proof_kind, subject)),
        Request::Erc1271IsValidSignature {
            network,
            contract,
            message_hash,
            signature,
        } => sink((network, contract, message_hash, signature)),
        Request::PrepareTransaction {
            network,
            from,
            to,
            value,
            data,
        } => sink((network, from, to, value, data)),
        Request::BroadcastTransaction {
            network,
            signed_transaction,
        } => sink((network, signed_transaction)),
        Request::NodeLifecycle { network, action } => sink((network, action)),
        other => panic!("unexpected trade request {other:?}"),
    }
}

#[test]
fn chain_provider_protocol_decodes_every_request() {
    read_protocol_types();
    let network = "esc";
    for frame in [
        json!({"op": "init", "config": {"networks": []}}),
        json!({"op": "networks"}),
        json!({"op": "shutdown"}),
        json!({"op": "describe_protected_content_creator_mint_source"}),
        json!({"op": "status", "network": network}),
        json!({"op": "block_number", "network": network}),
        json!({"op": "sync_health", "network": network}),
        json!({"op": "max_priority_fee_per_gas", "network": network}),
        json!({"op": "gas_price", "network": network}),
        json!({"op": "describe_protected_content_market_source", "network": network}),
        json!({"op": "balance", "network": network, "address": "0x1", "block": "latest"}),
        json!({"op": "transaction_count", "network": network, "address": "0x1", "block": "latest"}),
        json!({"op": "code", "network": network, "address": "0x1", "block": "latest"}),
        json!({"op": "contract_call", "network": network, "to": "0x1", "data": "0x", "block": "latest"}),
        json!({"op": "estimate_gas", "network": network, "from": "0x1", "to": "0x2", "value": "0x0", "data": "0x"}),
        json!({"op": "block_by_number", "network": network, "block": "safe", "full": false}),
        json!({"op": "fee_history", "network": network, "block_count": "0x1", "newest_block": "latest", "reward_percentiles": [50.0]}),
        json!({"op": "logs", "network": network, "filter": {}}),
        json!({"op": "transaction", "network": network, "hash": "0x1"}),
        json!({"op": "receipt", "network": network, "hash": "0x1"}),
    ] {
        read_basic(decode(frame));
    }
    for frame in [
        json!({"op": "protected_content_rights_evidence", "signed_runtime_release_operation": "signed"}),
        json!({
            "op": "resolve_protected_content_policy",
            "encrypted_content": "cipher",
            "content_access_id": "kid",
            "action": "view",
            "expected_item": {"channel": "0x2", "token_id": "1", "creator": "0x1"}
        }),
        json!({
            "op": "resolve_protected_content_creator_mint",
            "creator": "0x1",
            "token_uri": "ipfs://item",
            "content_access_id": "kid",
            "copies": "1",
            "price": "1",
            "royalties": [{"address": "0x1", "units": 1}],
            "op_type_code": 1,
            "reseller_cut": 1,
            "ledger": "0x2",
            "pay_token": "0x0"
        }),
        json!({
            "op": "resolve_protected_content_mint_receipt",
            "network": network,
            "hash": "0x1",
            "creator": "0x1",
            "ledger": "0x2",
            "token_uri": "ipfs://item",
            "op_type_code": 1
        }),
        json!({
            "op": "resolve_protected_content_verified_listing",
            "network": network,
            "seller": "0x1",
            "ledger": "0x2",
            "token_id": "1"
        }),
        json!({"op": "resolve_protected_content_item", "network": network, "ledger": "0x2", "token_id": "1"}),
        json!({"op": "resolve_protected_content_item_offers", "network": network, "ledger": "0x2", "token_id": "1"}),
        json!({"op": "resolve_protected_content_kid_binding", "network": network, "content_access_id": "kid"}),
        json!({
            "op": "classify_protected_content_item_finality",
            "network": network,
            "ledger": "0x2",
            "token_id": "1",
            "content_access_id": "kid"
        }),
        json!({"op": "resolve_protected_content_payment_processor", "network": network, "operative": "0x1"}),
        json!({
            "op": "resolve_protected_content_channel_access",
            "network": network,
            "account": "0x1",
            "channels": ["0x2"]
        }),
    ] {
        read_protected(decode(frame));
    }
    for frame in [
        json!({
            "op": "resolve_protected_content_purchase",
            "seller": "0x1",
            "chain_namespace": "eip155:20",
            "network": network,
            "ledger": "0x2",
            "token_id": "1"
        }),
        json!({
            "op": "resolve_protected_content_purchase_access",
            "request_id": "req",
            "network": network,
            "wallet": "0x1",
            "content_access_id": "kid",
            "block": "finalized"
        }),
        json!({
            "op": "resolve_protected_content_item_access",
            "request_id": "req",
            "network": network,
            "wallet": "0x1",
            "ledger": "0x2",
            "token_id": "1",
            "block": "latest"
        }),
        json!({"op": "proof", "network": network, "proof_kind": "status", "subject": "esc"}),
        json!({"op": "proof", "network": network, "proof_kind": "sync_health", "subject": "esc"}),
        json!({
            "op": "erc1271_is_valid_signature",
            "network": network,
            "contract": "0x1",
            "message_hash": "0x11",
            "signature": "0x22"
        }),
        json!({
            "op": "prepare_transaction",
            "network": network,
            "from": "0x1",
            "to": "0x2",
            "value": "0x0",
            "data": "0x"
        }),
        json!({"op": "broadcast_transaction", "network": network, "signed_transaction": "0x1"}),
        json!({"op": "node_lifecycle", "network": network, "action": "restart"}),
    ] {
        read_trade(decode(frame));
    }
}
