use super::bridge::BridgeError;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const ELA_API: &str = "https://blockchain.elastos.io/api/v1";
const CHAIN_ROUTE_DEFAULTS: [(&str, &str, &str); 4] = [
    ("ela-mainnet", "mainchain_rest", ELA_API),
    ("esc-mainnet", "evm_json_rpc", "https://api.elastos.io/esc"),
    ("base-mainnet", "evm_json_rpc", "https://mainnet.base.org"),
    ("btc-mainnet", "bitcoin_rest", "https://mempool.space/api"),
];

fn normalized(url: &str) -> &str {
    url.trim().trim_end_matches('/')
}

// Only Runtime inputs survive an issuer refresh. A replacement shadows both
// the pinned URL and any operator override, even when its own URL is empty.
#[derive(Clone, Default)]
pub(super) struct ChainRouteState {
    full: bool,
    replaced: BTreeMap<String, (String, String)>,
    overrides: BTreeMap<&'static str, String>,
}

impl ChainRouteState {
    fn allowed_routes(&self, config: &Value, settings: &Value) -> Option<Self> {
        let extra = config.get("extra").unwrap_or(config);
        let full = extra.get("networks").or_else(|| config.get("networks"));
        let protected = extra.get("protected_content_network");
        let mut next = self.clone();
        let networks = match (full, protected) {
            (Some(list), None) => {
                next.full = true;
                next.replaced.clear();
                list.as_array().filter(|rows| !rows.is_empty())?.as_slice()
            }
            (None, Some(row)) => std::slice::from_ref(row),
            (None, None) => &[],
            _ => return None,
        };
        for row in networks {
            let id = row["id"].as_str().filter(|id| !id.trim().is_empty())?;
            let kind = row["kind"].as_str()?;
            let url = normalized(row["rpc_url"].as_str()?);
            match kind {
                "evm_json_rpc" | "mainchain_rest" | "bitcoin_rest" if !url.is_empty() => {}
                "bitcoin_core_rpc" => {}
                _ => return None,
            }
            next.replaced.insert(id.into(), (kind.into(), url.into()));
        }
        for (id, key) in [
            ("base-mainnet", "BASE_RPC_URL"),
            ("btc-mainnet", "BITCOIN_REST_URL"),
        ] {
            if let Some(url) = settings[key].as_str() {
                next.overrides.insert(id, normalized(url).into());
            }
        }
        Some(next)
    }

    fn permits(&self, id: &str, kind: &str, url: &str) -> bool {
        if let Some((expected, rpc)) = self.replaced.get(id) {
            return kind == expected && url == rpc;
        }
        !self.full
            && CHAIN_ROUTE_DEFAULTS.iter().any(|&(network, k, pinned)| {
                id == network
                    && kind == k
                    && (url == pinned || self.overrides.get(id).is_some_and(|u| u == url))
            })
    }

    fn check(&self, routes: &Value) -> Option<()> {
        let mut seen = BTreeSet::new();
        for row in routes.as_array().filter(|rows| rows.len() <= 256)? {
            let id = row["network_id"].as_str()?;
            let url = normalized(row["url"].as_str().filter(|s| s.len() <= 4096)?);
            if url.is_empty()
                || !seen.insert(id)
                || row["index"] != 0
                || row["source"] != json!({"kind":"network"})
                || !self.permits(id, row["kind"].as_str()?, url)
            {
                return None;
            }
        }
        Some(())
    }

    pub(super) fn accept_init_reply(
        &mut self,
        config: &Value,
        settings: &Value,
        line: &str,
    ) -> Result<(), BridgeError> {
        let reply: Value = serde_json::from_str(line).map_err(BridgeError::Serde)?;
        if reply["status"] == "ok" {
            let refused = || BridgeError::Refused("www_chain_routes_refused".into());
            let next = self.allowed_routes(config, settings).ok_or_else(refused)?;
            if let Some(routes) = reply["data"].get("routes") {
                next.check(routes).ok_or_else(refused)?;
            }
            *self = next;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_capsule() {
        let config = include_str!("../../../../../capsules/chain-provider/src/config.rs");
        for (_, _, url) in CHAIN_ROUTE_DEFAULTS {
            assert!(config.contains(&format!("rpc_url: \"{url}\"")));
        }
    }

    #[test]
    fn base_override_is_additive() {
        let settings = json!({"BASE_RPC_URL": "https://base.example.test"});
        let initial = ChainRouteState::default();
        let state = initial.allowed_routes(&Value::Null, &settings).unwrap();
        for url in ["https://base.example.test", "https://mainnet.base.org"] {
            assert!(state.permits("base-mainnet", "evm_json_rpc", url));
        }
    }

    #[test]
    fn only_accepted_inits_change_routes() {
        let mut state = ChainRouteState::default();
        let config =
            json!({"networks":[{"id":"test","kind":"evm_json_rpc","rpc_url":"https://test/"}]});
        let empty = Value::Null;
        let error = r#"{"status":"error"}"#;
        state.accept_init_reply(&config, &empty, error).unwrap();
        let bad = r#"{"status":"ok","data":{"routes":null}}"#;
        assert!(state.accept_init_reply(&config, &empty, bad).is_err());
        assert!(!state.permits("test", "evm_json_rpc", "https://test"));
        let ok = r#"{"status":"ok"}"#;
        state.accept_init_reply(&config, &empty, ok).unwrap();
        state.accept_init_reply(&empty, &empty, ok).unwrap();
        assert!(state.permits("test", "evm_json_rpc", "https://test"));
    }
}
