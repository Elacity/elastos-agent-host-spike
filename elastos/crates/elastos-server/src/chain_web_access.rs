//! Chain requests leave this Home only for addresses its owner allowed.
//!
//! The chain helper opens its own connections. Runtime knows every address it
//! accepted for that helper, so it asks the owner's web access list before it
//! hands over a request, and replaces the helper when the owner withdraws an
//! address while a request is open.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use elastos_runtime::provider::dispatch::DispatchFence;
use elastos_runtime::provider::{
    bridge::ProviderBridge, CapsuleProvider, Provider, ProviderError, ResourceRequest,
    ResourceResponse,
};
use serde_json::{json, Value};
use url::Url;

use crate::carrier_www::{check_allowed, refusal_text, withdrawn};

/// Requests the helper answers from its own settings, with no connection.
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
    chain: CapsuleProvider,
    bridge: Arc<ProviderBridge>,
    home: PathBuf,
    /// Extra addresses that some requests compare their answers with.
    evidence: Vec<String>,
}

impl OwnerAllowedChain {
    /// `protected_network` is the network record Runtime sent the helper.
    pub fn new(
        bridge: Arc<ProviderBridge>,
        home: &Path,
        protected_network: Option<&Value>,
    ) -> Self {
        let mut evidence = Vec::new();
        collect_evidence(protected_network.unwrap_or(&Value::Null), &mut evidence);
        evidence.sort_unstable();
        evidence.dedup();
        Self {
            chain: CapsuleProvider::with_scheme(bridge.clone(), "chain"),
            bridge,
            home: home.into(),
            evidence,
        }
    }

    /// Every address this request can reach. An unreadable one refuses it.
    fn addresses(&self, op: &str, network: Option<&str>) -> Option<Vec<Url>> {
        let mut urls = self.bridge.chain_addresses(network);
        if network.is_none() || !NETWORK_OPS.contains(&op) {
            urls.extend_from_slice(&self.evidence);
        }
        let urls: Option<Vec<Url>> = urls.iter().map(|url| Url::parse(url).ok()).collect();
        urls.filter(|urls| !urls.is_empty())
    }

    async fn allowed<T>(
        &self,
        op: &str,
        network: Option<&str>,
        send: impl std::future::Future<Output = Result<T, ProviderError>>,
    ) -> Result<Result<T, ProviderError>, Option<Url>> {
        if LOCAL_OPS.contains(&op) {
            return Ok(send.await);
        }
        let urls = self.addresses(op, network).ok_or(None)?;
        // Refused before the helper sees it, so it is not disturbed.
        if let Some(url) = urls.iter().find(|u| check_allowed(&self.home, u).is_err()) {
            return Err(Some(url.clone()));
        }
        let mut open = OpenRequest {
            bridge: self.bridge.clone(),
            home: self.home.clone(),
            urls,
        };
        let outcome = tokio::select! {
            biased;
            url = withdrawn(&open.home, &open.urls) => {
                end_requests(&open.bridge).await;
                Err(Some(url))
            }
            answer = send => Ok(answer),
        };
        open.urls.clear();
        outcome
    }
}

async fn end_requests(bridge: &ProviderBridge) {
    if let Err(error) = bridge.end_chain_requests().await {
        tracing::warn!(%error, "chain helper did not restart after web access ended");
    }
}

/// A closed page drops its wait, but the helper still finishes the request.
/// Keep the owner's list in force for it until it must have ended.
struct OpenRequest {
    bridge: Arc<ProviderBridge>,
    home: PathBuf,
    urls: Vec<Url>,
}

const ABANDONED_REQUEST_LIMIT: Duration = Duration::from_secs(600);

impl Drop for OpenRequest {
    fn drop(&mut self) {
        let urls = std::mem::take(&mut self.urls);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if urls.is_empty() {
            return;
        }
        let (bridge, home) = (self.bridge.clone(), std::mem::take(&mut self.home));
        runtime.spawn(async move {
            let ended = tokio::time::timeout(ABANDONED_REQUEST_LIMIT, withdrawn(&home, &urls));
            if ended.await.is_ok() {
                end_requests(&bridge).await;
            }
        });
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
        self.allowed("", None, self.chain.handle(request))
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
        let send = self.chain.send_raw_fenced(request, fence);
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
