//! Chain requests leave this Home only for addresses its owner allowed.
//!
//! The chain helper opens its own connections. Runtime knows every address it
//! accepted for that helper, so it asks the owner's web access list before it
//! hands over a request, and replaces the helper when the owner withdraws an
//! address while a request is open.
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use elastos_runtime::provider::dispatch::DispatchFence;
use elastos_runtime::provider::{
    bridge::ProviderBridge, CapsuleProvider, ChainHelper, Provider, ProviderError, ResourceRequest,
    ResourceResponse,
};
use serde_json::{json, Value};
use tracing::Instrument;
use url::Url;

use crate::carrier_www::{check_allowed, refusal_text, withdrawn};

/// Requests the helper answers from its own settings, with no connection.
/// `init` is not one of them on purpose: it can name new addresses, and those
/// must reach this check first. Home sends its own before this check is made.
const LOCAL_OPS: [&str; 4] = [
    "networks",
    "node_lifecycle",
    "describe_protected_content_creator_mint_source",
    "describe_protected_content_market_source",
];

/// Requests that ask only the network's own address. Every other request may
/// also compare its answer with the evidence addresses.
const NETWORK_OPS: [&str; 17] = [
    "status",
    "block_number",
    "sync_health",
    "balance",
    "contract_call",
    "estimate_gas",
    "transaction_count",
    "gas_price",
    "fee_history",
    "code",
    "logs",
    "transaction",
    "receipt",
    "proof",
    "erc1271_is_valid_signature",
    "prepare_transaction",
    "broadcast_transaction",
];

pub struct OwnerAllowedChain {
    chain: Arc<CapsuleProvider>,
    bridge: Arc<ProviderBridge>,
    home: PathBuf,
    /// The network whose answers some requests compare, and the extra
    /// addresses they ask for that.
    compared_network: Option<String>,
    evidence: Vec<String>,
}

/// Home's own question, never an app's: which hosts would these requests need?
pub(crate) const ADDRESSES_OP: &str = "web_access_addresses";

/// An installed Home runs apps in a second process with a folder of its own.
/// The owner has one list, in the Home that signed for that process. When that
/// Home cannot be proven, the second process has no list and is refused.
pub(crate) fn owner_home(data_dir: &Path) -> PathBuf {
    let parent = crate::installed_release::verified_managed_home_capsule_parent(data_dir);
    parent.ok().flatten().unwrap_or_else(|| data_dir.into())
}

impl OwnerAllowedChain {
    /// `protected_network` is the network record Runtime sent the helper.
    pub fn new(
        bridge: Arc<ProviderBridge>,
        home: &Path,
        protected_network: Option<&Value>,
    ) -> Self {
        let network = protected_network.unwrap_or(&Value::Null);
        let mut evidence = Vec::new();
        collect_evidence(network, &mut evidence);
        evidence.sort_unstable();
        evidence.dedup();
        Self {
            chain: Arc::new(CapsuleProvider::with_scheme(bridge.clone(), "chain")),
            bridge,
            home: owner_home(home),
            compared_network: network["id"].as_str().map(str::to_owned),
            evidence,
        }
    }

    /// With a network, the hosts of its plain requests. Without one, the hosts
    /// of requests that compare answers.
    fn needed_hosts(&self, network: Option<&str>) -> Vec<String> {
        let urls = match network {
            Some(network) => self.addresses("balance", Some(network)),
            None if self.compared_network.is_some() => self.addresses("", None),
            None => None,
        };
        let hosts = urls.unwrap_or_default();
        let hosts = hosts.iter().filter_map(|url| url.host_str());
        let hosts: std::collections::BTreeSet<_> = hosts.map(str::to_owned).collect();
        hosts.into_iter().collect()
    }

    /// Every address this request can reach. An unreadable one refuses it.
    fn addresses(&self, op: &str, network: Option<&str>) -> Option<Vec<Url>> {
        let compares = !NETWORK_OPS.contains(&op);
        // A comparing request that names no network is about the compared one.
        let network = network.or(self.compared_network.as_deref().filter(|_| compares));
        let mut urls = self.bridge.chain_addresses(network);
        if compares || network.is_none() {
            urls.extend_from_slice(&self.evidence);
        }
        let urls: Option<Vec<Url>> = urls.iter().map(|url| Url::parse(url).ok()).collect();
        urls.filter(|urls| !urls.is_empty())
    }

    /// Runs `send` in a task of its own. A closed page drops only its wait, so
    /// the owner's list stays in force exactly as long as the request is open.
    async fn allowed<T: Send + 'static>(
        &self,
        op: &str,
        network: Option<&str>,
        send: impl Future<Output = Result<T, ProviderError>> + Send + 'static,
    ) -> Result<Result<T, ProviderError>, Option<Url>> {
        if LOCAL_OPS.contains(&op) {
            return Ok(send.await);
        }
        let urls = self.addresses(op, network).ok_or(None)?;
        // Refused before the helper sees it, so it is not disturbed.
        if let Some(url) = urls.iter().find(|u| check_allowed(&self.home, u).is_err()) {
            return Err(Some(url.clone()));
        }
        let (bridge, home) = (self.bridge.clone(), self.home.clone());
        let helper = ChainHelper::default();
        let request = async move {
            tokio::select! {
                biased;
                url = withdrawn(&home, &urls) => {
                    bridge.end_chain_requests(&helper).await;
                    Err(Some(url))
                }
                answer = helper.note(send) => Ok(answer),
            }
        };
        tokio::spawn(request.in_current_span())
            .await
            .unwrap_or_else(|error| Ok(Err(ProviderError::Provider(error.to_string()))))
    }
}

fn collect_evidence(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                if key == "evidence_rpc_urls" {
                    let urls = value.as_array().into_iter().flatten();
                    found.extend(urls.map(|url| url.as_str().unwrap_or_default().to_owned()));
                } else {
                    collect_evidence(value, found);
                }
            }
        }
        Value::Array(rows) => rows.iter().for_each(|row| collect_evidence(row, found)),
        _ => {}
    }
}

fn refusal(url: Option<Url>) -> String {
    match url {
        Some(url) => refusal_text(&url),
        None => "This Home knows no address for this request.".into(),
    }
}

#[async_trait::async_trait]
impl Provider for OwnerAllowedChain {
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        let chain = self.chain.clone();
        self.allowed("", None, async move { chain.handle(request).await })
            .await
            .unwrap_or_else(|url| Err(ProviderError::PermissionDenied(refusal(url))))
    }

    fn schemes(&self) -> Vec<&'static str> {
        self.chain.schemes()
    }

    fn name(&self) -> &'static str {
        self.chain.name()
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        self.send_raw_fenced(request, None).await
    }

    async fn send_raw_fenced(
        &self,
        request: &Value,
        fence: Option<DispatchFence>,
    ) -> Result<Value, ProviderError> {
        let op = request["op"].as_str().unwrap_or_default();
        let network = request["network"].as_str();
        if op == ADDRESSES_OP {
            return Ok(json!({"status":"ok", "data":{"hosts":self.needed_hosts(network)}}));
        }
        // The task does not inherit the caller's own permission check.
        let fence = fence.or_else(DispatchFence::current);
        let (chain, sent) = (self.chain.clone(), request.clone());
        let send = async move { chain.send_raw_fenced(&sent, fence).await };
        self.allowed(op, network, send).await.unwrap_or_else(|url| {
            Ok(json!({
                "status": "error",
                "code": "carrier_www_unavailable",
                "message": refusal(url),
            }))
        })
    }

    async fn shutdown(&self) -> Result<(), ProviderError> {
        self.chain.shutdown().await
    }

    fn top_level_scheme(&self) -> bool {
        self.chain.top_level_scheme()
    }

    fn scheme_refusal(&self) -> Option<&'static str> {
        self.chain.scheme_refusal()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn silent_helper() -> Arc<ProviderBridge> {
        let reader = tokio::io::BufReader::new(tokio::io::empty());
        Arc::new(ProviderBridge::from_io(reader, tokio::io::sink()))
    }

    #[test]
    fn requests_that_compare_answers_need_every_address() {
        let network = json!({"id":"base-mainnet", "rpc_url":"https://main.example",
            "market":{"evidence_rpc_urls":["https://b.example", "https://a.example"]},
            "methods":[{"policies":[{"evidence_rpc_urls":["https://b.example"]}]}]});
        let chain = OwnerAllowedChain::new(silent_helper(), Path::new("/none"), Some(&network));
        let hosts = |op, network| {
            let urls = chain.addresses(op, network).unwrap_or_default();
            let hosts = urls.iter().map(|url| url.host_str().unwrap().to_owned());
            hosts.collect::<Vec<_>>()
        };
        let evidence = ["a.example", "b.example"];
        assert_eq!(hosts("resolve_item", Some("base-mainnet")), evidence);
        assert_eq!(hosts("rights_evidence", None), evidence);
        assert!(hosts("balance", Some("base-mainnet")).is_empty());
        assert_eq!(chain.needed_hosts(None), evidence);
        assert!(chain.needed_hosts(Some("base-mainnet")).is_empty());
    }

    #[test]
    fn an_unreadable_address_refuses_the_request() {
        let network = json!({"evidence_rpc_urls":["https://a.example", 7]});
        let chain = OwnerAllowedChain::new(silent_helper(), Path::new("/none"), Some(&network));
        assert!(chain.addresses("resolve_item", None).is_none());
    }

    #[tokio::test]
    async fn a_request_with_no_known_address_is_refused_before_the_helper() {
        let home = tempfile::tempdir().unwrap();
        crate::carrier_www::set_policy(home.path(), true, None).unwrap();
        let chain = OwnerAllowedChain::new(silent_helper(), home.path(), None);
        for request in [
            json!({"op":"balance", "network":"base-mainnet"}),
            json!({"op":"status"}),
            json!({}),
        ] {
            let reply = chain.send_raw(&request).await.unwrap();
            assert_eq!(reply["code"], "carrier_www_unavailable", "{request}");
        }
        // A request the helper answers from its settings still reaches it.
        assert!(chain.send_raw(&json!({"op":"networks"})).await.is_err());
    }
}
