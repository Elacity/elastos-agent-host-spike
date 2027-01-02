//! Browser wallet bridge payload and account selection helpers.

use super::*;
use std::collections::HashSet;

pub(super) const BROWSER_SUPPORTED_EVM_CHAIN_NAMESPACES: &[&str] = &["eip155:20", "eip155:8453"];
pub(super) const BROWSER_ACCOUNT_ACCESS_TTL_SECS: u64 = 12 * 60 * 60;
/// How far a clock may have been set back since the site asked. The Engine of
/// Browser has the same number.
const BROWSER_ACCOUNT_ACCESS_SET_BACK_SECS: u64 = 60 * 60;

/// Whether the grant that a site asked for has not ended, and is no longer than
/// one may be. The length counts from the moment of asking in the wallet's own
/// record, so a request stays readable when the clock is set back a little. A
/// clock that was days ahead and is right again ends the grant: it would last
/// for those days too.
pub(in crate::api::gateway) fn account_access_grant_holds(
    request: &serde_json::Value,
    grant_expires_at: u64,
    now: u64,
) -> bool {
    grant_expires_at > now
        && request["created_at"].as_u64().is_some_and(|asked| {
            asked <= now.saturating_add(BROWSER_ACCOUNT_ACCESS_SET_BACK_SECS)
                && grant_expires_at <= asked.saturating_add(BROWSER_ACCOUNT_ACCESS_TTL_SECS)
        })
}

pub(in crate::api::gateway) fn is_browser_wallet_intent(intent: Option<&str>) -> bool {
    matches!(
        intent,
        Some("browser_account_access")
            | Some("browser_personal_sign")
            | Some("browser_typed_data_sign")
            | Some("transaction_intent")
    )
}

pub(in crate::api::gateway) fn browser_chain_namespace_network(
    chain_namespace: &str,
) -> Option<&'static str> {
    match chain_namespace {
        "eip155:20" => Some("esc-mainnet"),
        "eip155:8453" => Some("base-mainnet"),
        _ => None,
    }
}

/// What Home says a site wants to send. Only an amount without an instruction is
/// a payment: an instruction can give a contract the right to take tokens, with
/// no amount in it.
pub(super) fn browser_transaction_reason(value: &str, data: &str, network: &str) -> String {
    let what = match (data, value.trim_start_matches("0x").trim_matches('0')) {
        ("0x" | "", "") => "a transaction without an amount",
        ("0x" | "", _) => "a payment",
        _ => "an instruction to a contract",
    };
    let chain = match network {
        "esc-mainnet" => "Elastos Smart Chain",
        "base-mainnet" => "Base",
        _ => "the selected network",
    };
    format!(
        say!("server.browser_asks_you_to_send_what_on_chain"),
        what = what,
        chain = chain
    )
}

/// What a site wants, in one sentence for the list of requests. Inbox shows the
/// site itself below it, and no other list may name it. The request keeps the
/// words that it was made with.
pub(in crate::api::gateway) fn site_request_sentence(
    request: &SystemWalletApprovalSummary,
) -> Option<String> {
    if request.capsule_id != BROWSER_CAPSULE_ID {
        return None;
    }
    let wants = match request.intent.as_str() {
        "browser_account_access" => " asks to see your wallet address.",
        _ => request.reason.strip_prefix("Browser")?,
    };
    Some(format!("A site in Browser{wants}"))
}

/// What a wallet request is for. The desktop has its own words for each, so
/// its notice shows no word that a site or an app chose. A summary that is not
/// for Wallet names the kind in the place of the review.
pub(in crate::api::gateway) fn wallet_request_asks(request: &SystemWalletApprovalSummary) -> &str {
    let review = request.review.as_ref();
    if let Some(asks) = review.and_then(|review| review["asks"].as_str()) {
        return asks;
    }
    let field = |name: &str| review.and_then(|review| review["transaction"][name].as_str());
    let step = review.and_then(|review| review["purchase"]["step"].as_str());
    match request.intent.as_str() {
        "browser_account_access" => "address",
        "browser_personal_sign" => "message",
        "browser_typed_data_sign" => "data",
        // Home wrote a purchase itself. Else only an amount without an instruction is a payment.
        "transaction_intent" => match (field("data"), field("value")) {
            _ if step == Some("buy") => "payment",
            _ if step == Some("sell") => "sale",
            _ if step.is_some() => "allowance",
            (Some("0x"), Some(value)) if !value.trim_matches(['0', 'x']).is_empty() => "payment",
            (Some(data), _) if data != "0x" => "instruction",
            _ => "transaction",
        },
        _ => "other",
    }
}

/// Wallet-provider lets a site see only an address that Home itself signs for.
/// The other wallets are not offered here, also when one is the default.
fn browser_wallet_account_is_selectable_evm(account: &SystemWalletAccountSummary) -> bool {
    account.chain_namespace.starts_with("eip155:")
        && is_managed_wallet_proof_type(&account.proof_type)
        && account.signing_available
        && !browser_wallet_account_has_connector(account)
}

fn browser_default_evm_account(
    summary: &SystemWalletAccountsSummary,
) -> Option<&SystemWalletDefaultSummary> {
    let has_linked_evm_account = |default: &SystemWalletDefaultSummary| {
        summary.accounts.iter().any(|account| {
            account.account_id == default.account_id
                && browser_wallet_account_is_selectable_evm(account)
        })
    };
    ["browser_connect", "transaction_intent"]
        .iter()
        .find_map(|intent| {
            summary
                .default_accounts
                .iter()
                .filter(|account| account.intent == *intent && has_linked_evm_account(account))
                .max_by_key(|account| account.set_at)
        })
}

fn browser_default_account_id(summary: &SystemWalletAccountsSummary) -> Option<String> {
    browser_default_evm_account(summary)
        .map(|default| default.account_id.clone())
        .or_else(|| {
            summary
                .accounts
                .iter()
                .find(|account| browser_wallet_account_is_selectable_evm(account))
                .map(|account| account.account_id.clone())
        })
}

fn browser_default_chain_namespace(summary: &SystemWalletAccountsSummary) -> Option<String> {
    if let Some(default) = browser_default_evm_account(summary) {
        return if browser_chain_namespace_network(&default.chain_namespace).is_some() {
            Some(default.chain_namespace.clone())
        } else {
            Some("eip155:20".to_string())
        };
    }
    summary
        .accounts
        .iter()
        .find(|account| {
            browser_wallet_account_is_selectable_evm(account)
                && browser_chain_namespace_network(&account.chain_namespace).is_some()
        })
        .map(|account| account.chain_namespace.clone())
}

pub(super) fn browser_projected_evm_accounts(
    summary: &SystemWalletAccountsSummary,
) -> Vec<SystemWalletAccountSummary> {
    let default_account_id = browser_default_account_id(summary);
    let mut accounts = summary
        .accounts
        .iter()
        .filter(|account| browser_wallet_account_is_selectable_evm(account))
        .cloned()
        .collect::<Vec<_>>();
    accounts.sort_by_key(|account| {
        if Some(account.account_id.as_str()) == default_account_id.as_deref() {
            0
        } else {
            1
        }
    });
    let mut seen = HashSet::new();
    let mut projected = Vec::new();
    for account in accounts {
        // A contract account is offered only on the chain it was deployed to.
        for namespace in BROWSER_SUPPORTED_EVM_CHAIN_NAMESPACES
            .iter()
            .filter(|namespace| {
                elastos_wallet_contract::account_serves_chain_namespace(
                    &account.chain_namespace,
                    &account.proof_type,
                    namespace,
                )
            })
        {
            let key = format!("{}:{}", namespace, account.address.to_ascii_lowercase());
            if !seen.insert(key) {
                continue;
            }
            let mut projected_account = account.clone();
            projected_account.chain_namespace = (*namespace).to_string();
            projected.push(projected_account);
        }
    }
    projected
}

pub(super) fn browser_wallet_account_is_signable_evm(account: &SystemWalletAccountSummary) -> bool {
    account.chain_namespace.starts_with("eip155:") && account.signing_available
}

fn browser_wallet_account_has_connector(account: &SystemWalletAccountSummary) -> bool {
    account
        .connector_id
        .as_deref()
        .is_some_and(|connector_id| !connector_id.is_empty())
}

pub(super) fn browser_account_access_account(
    summary: &SystemWalletAccountsSummary,
    chain_namespace: &str,
) -> Option<SystemWalletAccountSummary> {
    browser_chain_namespace_network(chain_namespace)?;
    let default_account_id = browser_default_account_id(summary);
    let projected = browser_projected_evm_accounts(summary);
    if let Some(default_id) = default_account_id.as_deref() {
        if let Some(account) = projected.iter().find(|account| {
            account.chain_namespace == chain_namespace && account.account_id == default_id
        }) {
            return Some(account.clone());
        }
        if let Some(account) = summary.accounts.iter().find(|account| {
            account.account_id == default_id
                && browser_wallet_account_is_selectable_evm(account)
                && elastos_wallet_contract::account_serves_chain_namespace(
                    &account.chain_namespace,
                    &account.proof_type,
                    chain_namespace,
                )
        }) {
            let mut projected_account = account.clone();
            projected_account.chain_namespace = chain_namespace.to_string();
            return Some(projected_account);
        }
    }
    projected
        .into_iter()
        .find(|account| account.chain_namespace == chain_namespace)
}

pub(super) fn browser_account_access_request_uses_supported_signer(
    request: &serde_json::Value,
) -> bool {
    let proof_type = request
        .get("proof_type")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    let connector_id = request
        .get("connector_id")
        .and_then(|value| value.as_str())
        .filter(|value| !value.is_empty());
    if is_managed_wallet_proof_type(proof_type) {
        return connector_id.is_none();
    }
    connector_id.is_some()
}

pub(in crate::api::gateway) async fn browser_wallet_bridge_payload(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    authority: &RuntimeWalletAuthority,
    wallet_key: Option<&str>,
    approval_origin: Option<&str>,
) -> serde_json::Value {
    let summary = system_wallet_accounts_summary(state, authority).await;
    let browser_accounts = browser_projected_evm_accounts(&summary);
    let browser_summary = SystemWalletAccountsSummary {
        accounts: browser_accounts,
        default_accounts: summary.default_accounts.clone(),
        ..summary.clone()
    };
    let default_chain_namespace = browser_default_chain_namespace(&browser_summary);
    let default_account_id = browser_default_account_id(&browser_summary);
    let approval_origin = browser_wallet_bridge_origin(approval_origin);
    let approval_url = browser_wallet_bridge_url(
        approval_origin.as_deref(),
        "/api/apps/browser/wallet/request-signature",
    );
    let account_access_url = browser_wallet_bridge_url(
        approval_origin.as_deref(),
        "/api/apps/browser/wallet/request-accounts",
    );
    let transaction_url = browser_wallet_bridge_url(
        approval_origin.as_deref(),
        "/api/apps/browser/wallet/request-transaction",
    );
    let read_url =
        browser_wallet_bridge_url(approval_origin.as_deref(), "/api/apps/browser/wallet/read");
    let transaction_broadcast_url = browser_wallet_bridge_url(
        approval_origin.as_deref(),
        "/api/apps/browser/wallet/broadcast-transaction",
    );
    let approval_status_url = browser_wallet_bridge_url(
        approval_origin.as_deref(),
        "/api/apps/browser/wallet/approvals",
    );
    let bridge_url = browser_wallet_bridge_url(
        approval_origin.as_deref(),
        "/api/apps/browser/wallet/bridge",
    );
    serde_json::json!({
        "schema": "elastos.browser.wallet-bridge/v1",
        "principal_id": context.principal_id(),
        "session_id": context.session_id(),
        "launch_id": authority.verified_context().launch_id(),
        "default_chain_namespace": default_chain_namespace,
        "default_account_id": default_account_id,
        "accounts": browser_summary.accounts,
        "signing": "approval_required",
        "bridge_url": bridge_url,
        "approval_url": approval_url,
        "account_access_url": account_access_url,
        "transaction_url": transaction_url,
        "read_url": read_url,
        "transaction_broadcast_url": transaction_broadcast_url,
        "approval_status_url": approval_status_url,
        "home_token": wallet_key,
        "authority": "runtime_mediated",
    })
}

fn browser_wallet_bridge_url(origin: Option<&str>, path: &str) -> String {
    origin
        .map(|origin| format!("{origin}{path}"))
        .unwrap_or_else(|| path.to_string())
}

fn browser_wallet_bridge_origin(origin: Option<&str>) -> Option<String> {
    let origin = origin?.trim().trim_end_matches('/');
    let parsed = url::Url::parse(origin).ok()?;
    let host = parsed.host_str()?;
    let port = parsed.port_or_known_default()?;
    if browser_wallet_bridge_host_is_loopback(host) {
        return Some(format!("http://localhost:{port}"));
    }
    Some(origin.to_string())
}

/// Home's port in the addresses that the machine is told, when they name this
/// computer.
pub(in crate::api::gateway) fn browser_wallet_home_port(origin: Option<&str>) -> Option<u16> {
    let origin = url::Url::parse(&browser_wallet_bridge_origin(origin)?).ok()?;
    browser_wallet_bridge_host_is_loopback(origin.host_str()?)
        .then(|| origin.port_or_known_default())
        .flatten()
}

fn browser_wallet_bridge_host_is_loopback(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1")
}

#[cfg(test)]
mod browser_wallet_bridge_tests {
    use super::*;

    fn account(chain_namespace: &str, account_id: &str) -> SystemWalletAccountSummary {
        SystemWalletAccountSummary {
            provider_id: None,
            wallet_display_name: None,
            wallet_mark: None,
            account_id: account_id.to_string(),
            chain_namespace: chain_namespace.to_string(),
            address: "0x1111111111111111111111111111111111111111".to_string(),
            proof_type: "managed_evm".to_string(),
            signing_available: true,
            signing_status: Some("managed_key_available".to_string()),
            label: None,
            connector_id: None,
            linked_at: 1,
        }
    }

    fn unavailable_account(chain_namespace: &str, account_id: &str) -> SystemWalletAccountSummary {
        SystemWalletAccountSummary {
            provider_id: None,
            wallet_display_name: None,
            wallet_mark: None,
            signing_available: false,
            signing_status: Some("managed_key_unavailable".to_string()),
            ..account(chain_namespace, account_id)
        }
    }

    fn connector_account(chain_namespace: &str, account_id: &str) -> SystemWalletAccountSummary {
        SystemWalletAccountSummary {
            provider_id: None,
            wallet_display_name: None,
            wallet_mark: None,
            account_id: account_id.to_string(),
            chain_namespace: chain_namespace.to_string(),
            address: "0x3333333333333333333333333333333333333333".to_string(),
            proof_type: "siwe".to_string(),
            signing_available: false,
            signing_status: Some("external_connector_available".to_string()),
            label: Some("Family".to_string()),
            connector_id: Some("wallet-metamask".to_string()),
            linked_at: 1,
        }
    }

    fn default_account(
        chain_namespace: &str,
        account_id: &str,
        intent: &str,
    ) -> SystemWalletDefaultSummary {
        SystemWalletDefaultSummary {
            chain_namespace: chain_namespace.to_string(),
            intent: intent.to_string(),
            account_id: account_id.to_string(),
            set_at: 1,
        }
    }

    #[test]
    fn browser_default_chain_uses_runtime_wallet_default_not_host_policy() {
        let summary = SystemWalletAccountsSummary {
            available: true,
            linked_count: 2,
            accounts: vec![
                account("eip155:8453", "wallet:eip155:8453:0x111"),
                account("eip155:20", "wallet:eip155:20:0x222"),
            ],
            default_accounts: vec![default_account(
                "eip155:8453",
                "wallet:eip155:8453:0x111",
                "transaction_intent",
            )],
            note: None,
        };

        assert_eq!(
            browser_default_chain_namespace(&summary).as_deref(),
            Some("eip155:8453")
        );
    }

    fn asked(intent: &str, reason: &str) -> SystemWalletApprovalSummary {
        SystemWalletApprovalSummary {
            wallet_outcome: None,
            requesting_app_name: Some("Browser".to_string()),
            requesting_origin: Some("https://shop.example:8443".to_string()),
            request_id: "request:1".to_string(),
            status: "pending".to_string(),
            intent: intent.to_string(),
            capsule_id: BROWSER_CAPSULE_ID.to_string(),
            resource: "elastos://wallet/sign".to_string(),
            reason: reason.to_string(),
            account_id: "account:1".to_string(),
            chain_namespace: "eip155:20".to_string(),
            address: "0x1111111111111111111111111111111111111111".to_string(),
            proof_type: "managed_evm".to_string(),
            connector_id: None,
            review: None,
            review_hash: None,
            created_at: 1,
            expires_at: 2,
            completed_at: None,
            rejected_at: None,
            approved_at: None,
            transaction_hash: None,
            signed_transaction_hash: None,
        }
    }

    #[test]
    fn a_request_of_a_site_is_one_sentence_without_the_site() {
        let message = "Browser asks you to sign a message.";
        let access = "Browser origin https://shop.example:8443 requests access on Runtime-supported EVM networks: eip155:20";
        for (intent, reason, says) in [
            (
                "browser_personal_sign",
                message,
                "A site in Browser asks you to sign a message.",
            ),
            (
                "browser_account_access",
                access,
                "A site in Browser asks to see your wallet address.",
            ),
        ] {
            let request = asked(intent, reason);
            assert_eq!(site_request_sentence(&request).as_deref(), Some(says));
        }
        // The words of an app stay with the app.
        let app = SystemWalletApprovalSummary {
            capsule_id: "marketplace".to_string(),
            ..asked("transaction_intent", "Buy protected content")
        };
        assert_eq!(site_request_sentence(&app), None);
    }

    #[test]
    fn only_an_amount_without_an_instruction_and_a_purchase_are_a_payment() {
        let sent = |value: &str, data: &str| serde_json::json!({"kind": "payment", "transaction": {"value": value, "data": data}});
        let bought = |step: &str| serde_json::json!({"kind": "payment", "transaction": {"value": "0x1", "data": "0xf758"}, "purchase": {"step": step}});
        for (intent, review, asks) in [
            ("browser_account_access", None, "address"),
            ("browser_personal_sign", None, "message"),
            ("browser_typed_data_sign", None, "data"),
            (
                "transaction_intent",
                Some(sent("0xde0b6b3a7640000", "0x")),
                "payment",
            ),
            ("transaction_intent", Some(sent("0x0", "0x")), "transaction"),
            (
                "transaction_intent",
                Some(sent("0x00", "0x")),
                "transaction",
            ),
            (
                "transaction_intent",
                Some(sent("0x0", "0x095ea7b3")),
                "instruction",
            ),
            (
                "transaction_intent",
                Some(sent("0x1", "0x095ea7b3")),
                "instruction",
            ),
            ("transaction_intent", Some(bought("buy")), "payment"),
            ("transaction_intent", Some(bought("allow")), "allowance"),
            ("transaction_intent", Some(bought("sell")), "sale"),
            // Another wallet shows it, and Home does not read it here.
            ("transaction_intent", None, "transaction"),
            ("credential", None, "other"),
        ] {
            let request = SystemWalletApprovalSummary {
                review: review.clone(),
                ..asked(intent, "")
            };
            assert_eq!(wallet_request_asks(&request), asks, "{intent} {review:?}");
        }
    }

    #[test]
    fn browser_wallet_bridge_origin_rewrites_localhost_for_runtime_exit() {
        assert_eq!(
            browser_wallet_bridge_origin(Some("https://localhost:61180")).as_deref(),
            Some("http://localhost:61180")
        );
        assert_eq!(
            browser_wallet_bridge_origin(Some("http://127.0.0.1:8090")).as_deref(),
            Some("http://localhost:8090")
        );
        assert_eq!(
            browser_wallet_bridge_origin(Some("https://elastos.elacitylabs.com")).as_deref(),
            Some("https://elastos.elacitylabs.com")
        );
    }

    #[test]
    fn browser_default_chain_prefers_browser_connect_when_present() {
        let summary = SystemWalletAccountsSummary {
            available: true,
            linked_count: 2,
            accounts: vec![
                account("eip155:8453", "wallet:eip155:8453:0x111"),
                account("eip155:20", "wallet:eip155:20:0x222"),
            ],
            default_accounts: vec![
                default_account(
                    "eip155:8453",
                    "wallet:eip155:8453:0x111",
                    "transaction_intent",
                ),
                default_account("eip155:20", "wallet:eip155:20:0x222", "browser_connect"),
            ],
            note: None,
        };

        assert_eq!(
            browser_default_chain_namespace(&summary).as_deref(),
            Some("eip155:20")
        );
        assert_eq!(
            browser_default_account_id(&summary).as_deref(),
            Some("wallet:eip155:20:0x222")
        );
    }

    #[test]
    fn browser_default_account_tracks_wallet_transaction_default_identity() {
        let summary = SystemWalletAccountsSummary {
            available: true,
            linked_count: 2,
            accounts: vec![
                account("eip155:20", "wallet:eip155:20:0x111"),
                account("eip155:1", "wallet:eip155:1:0x222"),
            ],
            default_accounts: vec![default_account(
                "eip155:1",
                "wallet:eip155:1:0x222",
                "transaction_intent",
            )],
            note: None,
        };

        assert_eq!(
            browser_default_account_id(&summary).as_deref(),
            Some("wallet:eip155:1:0x222")
        );
        assert_eq!(
            browser_default_chain_namespace(&summary).as_deref(),
            Some("eip155:20")
        );
        let projected = browser_projected_evm_accounts(&summary);
        assert!(projected.iter().any(|account| {
            account.account_id == "wallet:eip155:1:0x222" && account.chain_namespace == "eip155:20"
        }));
    }

    #[test]
    fn browser_default_chain_skips_managed_accounts_that_cannot_sign() {
        let summary = SystemWalletAccountsSummary {
            available: true,
            linked_count: 2,
            accounts: vec![
                unavailable_account("eip155:20", "wallet:eip155:20:0x111"),
                account("eip155:8453", "wallet:eip155:8453:0x222"),
            ],
            default_accounts: vec![default_account(
                "eip155:20",
                "wallet:eip155:20:0x111",
                "browser_connect",
            )],
            note: None,
        };

        assert_eq!(
            browser_default_chain_namespace(&summary).as_deref(),
            Some("eip155:8453")
        );
    }

    #[test]
    fn browser_default_account_uses_latest_evm_transaction_default() {
        let summary = SystemWalletAccountsSummary {
            available: true,
            linked_count: 2,
            accounts: vec![
                account("eip155:1", "wallet:eip155:1:0x111"),
                account("eip155:20", "wallet:eip155:20:0x222"),
            ],
            default_accounts: vec![
                SystemWalletDefaultSummary {
                    set_at: 20,
                    ..default_account("eip155:20", "wallet:eip155:20:0x222", "transaction_intent")
                },
                SystemWalletDefaultSummary {
                    set_at: 10,
                    ..default_account("eip155:1", "wallet:eip155:1:0x111", "transaction_intent")
                },
            ],
            note: None,
        };

        assert_eq!(
            browser_default_account_id(&summary).as_deref(),
            Some("wallet:eip155:20:0x222")
        );
        assert_eq!(
            browser_default_chain_namespace(&summary).as_deref(),
            Some("eip155:20")
        );
    }

    #[test]
    fn browser_account_access_offers_the_managed_account_when_another_wallet_is_the_default() {
        let managed = account("eip155:20", "wallet:eip155:20:0x111");
        let connector = connector_account("eip155:20", "wallet:eip155:20:0x333");
        for intent in ["browser_connect", "transaction_intent"] {
            let summary = SystemWalletAccountsSummary {
                available: true,
                linked_count: 2,
                accounts: vec![connector.clone(), managed.clone()],
                default_accounts: vec![default_account(
                    "eip155:20",
                    "wallet:eip155:20:0x333",
                    intent,
                )],
                note: None,
            };

            for chain in ["eip155:20", "eip155:8453"] {
                let selected = browser_account_access_account(&summary, chain)
                    .expect("the account a site may use");
                assert_eq!(selected.account_id, managed.account_id);
                assert!(selected.signing_available && selected.connector_id.is_none());
            }
            assert_eq!(
                browser_default_account_id(&summary).as_deref(),
                Some("wallet:eip155:20:0x111")
            );
            assert!(browser_projected_evm_accounts(&summary)
                .iter()
                .all(|account| account.connector_id.is_none()));
        }
    }

    #[test]
    fn browser_account_access_keeps_managed_default_when_connector_is_not_selected() {
        let managed = account("eip155:20", "wallet:eip155:20:0x111");
        let connector = connector_account("eip155:20", "wallet:eip155:20:0x333");
        let summary = SystemWalletAccountsSummary {
            available: true,
            linked_count: 2,
            accounts: vec![managed.clone(), connector],
            default_accounts: vec![default_account(
                "eip155:20",
                "wallet:eip155:20:0x111",
                "browser_connect",
            )],
            note: None,
        };

        let selected = browser_account_access_account(&summary, "eip155:20")
            .expect("selected managed account");
        assert_eq!(selected.account_id, managed.account_id);
        assert!(selected.signing_available);
        assert!(selected.connector_id.is_none());
    }

    #[test]
    fn browser_account_access_offers_nothing_without_an_account_that_a_site_may_use() {
        let summary = SystemWalletAccountsSummary {
            available: true,
            linked_count: 2,
            accounts: vec![
                unavailable_account("eip155:20", "wallet:eip155:20:0x111"),
                connector_account("eip155:20", "wallet:eip155:20:0x333"),
            ],
            default_accounts: vec![default_account(
                "eip155:20",
                "wallet:eip155:20:0x111",
                "browser_connect",
            )],
            note: None,
        };

        assert!(browser_account_access_account(&summary, "eip155:20").is_none());
        assert_eq!(browser_default_account_id(&summary), None);
        assert_eq!(browser_default_chain_namespace(&summary), None);
        assert!(browser_projected_evm_accounts(&summary).is_empty());
    }

    /// A contract account exists only on the chain it was deployed to, and Home
    /// does not sign for it: a site gets the managed account, on both chains.
    #[test]
    fn browser_never_projects_a_contract_account_onto_another_chain() {
        let managed = account("eip155:20", "wallet:eip155:20:0x111");
        let contract = SystemWalletAccountSummary {
            proof_type: "siwe_erc1271".to_string(),
            ..connector_account("eip155:20", "wallet:eip155:20:0x333")
        };
        let summary = SystemWalletAccountsSummary {
            available: true,
            linked_count: 2,
            accounts: vec![managed.clone(), contract.clone()],
            default_accounts: vec![default_account(
                "eip155:20",
                "wallet:eip155:20:0x333",
                "browser_connect",
            )],
            note: None,
        };

        let projected = browser_projected_evm_accounts(&summary);
        assert_eq!(projected.len(), 2);
        assert!(!projected
            .iter()
            .any(|account| account.account_id == contract.account_id));
        assert_eq!(
            browser_account_access_account(&summary, "eip155:20")
                .expect("the managed account serves its own chain")
                .account_id,
            managed.account_id
        );
        let base = browser_account_access_account(&summary, "eip155:8453")
            .expect("an externally owned account serves Base");
        assert_eq!(base.account_id, managed.account_id);
        assert_eq!(base.chain_namespace, "eip155:8453");
    }
}
