use super::chain_resolver::PROTECTED;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const ELA_API: &str = "https://blockchain.elastos.io/api/v1";
pub(super) const CHAIN_ROUTE_DEFAULTS: [(&str, &str, &str); 4] = [
    ("ela-mainnet", "mainchain_rest", ELA_API),
    ("esc-mainnet", "evm_json_rpc", "https://api.elastos.io/esc"),
    ("base-mainnet", "evm_json_rpc", "https://mainnet.base.org"),
    ("btc-mainnet", "bitcoin_rest", "https://mempool.space/api"),
];

fn normalized(url: &str) -> &str {
    url.trim().trim_end_matches('/')
}

// Runtime replacements survive issuer refreshes and shadow both pins and operator URLs.
#[derive(Clone, Default)]
pub(super) struct ChainRouteState {
    pub(super) refused: bool,
    full: bool,
    replaced: BTreeMap<String, (String, String)>,
    overrides: BTreeMap<&'static str, String>,
}

impl ChainRouteState {
    pub(super) fn accept(&mut self, config: &Value, settings: &Value, reply: &Value) -> Option<()> {
        if reply["status"] != "ok" {
            return Some(());
        }
        let extra = config.get("extra").unwrap_or(config);
        let full = extra.get("networks").or_else(|| config.get("networks"));
        let mut next = self.clone();
        let networks = match (full, extra.get(PROTECTED)) {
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
        let base = ("base-mainnet", "BASE_RPC_URL");
        let btc = ("btc-mainnet", "BITCOIN_REST_URL");
        for (id, key) in [base, btc] {
            if let Some(url) = settings[key].as_str() {
                next.overrides.insert(id, normalized(url).into());
            }
        }
        next.check(&reply["data"]["routes"])?;
        *self = next;
        Some(())
    }

    fn permits(&self, id: &str, kind: &str, url: &str) -> bool {
        if let Some((expected, rpc)) = self.replaced.get(id) {
            return kind == expected && url == rpc;
        }
        let operator = self.overrides.get(id).is_some_and(|u| u == url);
        CHAIN_ROUTE_DEFAULTS
            .iter()
            .any(|&(n, k, pin)| !self.full && id == n && kind == k && (url == pin || operator))
    }

    fn check(&self, routes: &Value) -> Option<()> {
        let mut seen = BTreeSet::new();
        for row in routes.as_array().filter(|rows| rows.len() <= 256)? {
            let id = row["network_id"].as_str()?;
            let url = normalized(row["url"].as_str().filter(|s| s.len() <= 4096)?);
            (row["index"] == 0 && row["source"] == json!({"kind":"network"})).then_some(())?;
            (seen.insert(id) && !url.is_empty()).then_some(())?;
            self.permits(id, row["kind"].as_str()?, url).then_some(())?;
        }
        Some(())
    }
}

#[cfg(test)]
pub(super) fn route(id: &str, kind: &str, url: &str) -> Value {
    json!({"network_id":id, "kind":kind, "source":{"kind":"network"}, "index":0, "url":url})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_capsule() {
        let config = include_str!("../../../../../capsules/chain-provider/src/config.rs");
        let networks: Vec<_> = config
            .split("ChainNetwork {")
            .skip(1)
            .map(|row| row.split_once('}').unwrap().0)
            .collect();
        assert_eq!(networks.len(), CHAIN_ROUTE_DEFAULTS.len());
        for (id, kind, url) in CHAIN_ROUTE_DEFAULTS {
            let variant = match kind {
                "mainchain_rest" => "MainchainRest",
                "evm_json_rpc" => "EvmJsonRpc",
                "bitcoin_rest" => "BitcoinRest",
                _ => panic!("unknown default kind {kind}"),
            };
            let row = networks
                .iter()
                .find(|row| row.contains(&format!("id: \"{id}\"")))
                .unwrap_or_else(|| panic!("missing default {id}"));
            assert!(
                row.contains(&format!("kind: ChainKind::{variant},")),
                "{id}"
            );
            assert!(row.contains(&format!("rpc_url: \"{url}\"")), "{id}");
        }
    }

    const BASE: &str = "base-mainnet";
    const BTC: &str = "btc-mainnet";
    const EVM: &str = "evm_json_rpc";
    const REST: &str = "bitcoin_rest";
    const OP: &str = "https://base.example.test";
    const NEW: &str = "https://new.test";
    const PIN: &str = "https://mainnet.base.org";

    fn network(id: &str, kind: &str, url: &str) -> Value {
        json!({"id":id, "kind":kind, "rpc_url":url})
    }
    fn edited(key: &str, value: Value) -> Value {
        let mut row = route(BASE, EVM, PIN);
        row[key] = value;
        row
    }
    macro_rules! rule {
        ($name:ident, $config:tt, $routes:tt => $expected:literal) => {
            rule!($name, $config, $routes => $expected, OP);
        };
        ($name:ident, $config:tt, $routes:tt => $expected:literal, $base:expr) => {
            #[test]
            fn $name() {
                let settings = json!({"BASE_RPC_URL":$base, "BITCOIN_REST_URL":"https://btc.test"});
                let reply = json!({"status":"ok","data":{"routes":$routes}});
                let mut state = ChainRouteState::default();
                assert_eq!(state.accept(&json!($config), &settings, &reply).is_some(), $expected);
            }
        };
    }
    rule!(base_override_is_additive, {}, [route(BASE, EVM, OP)] => true);
    rule!(base_keeps_pin, {}, [route(BASE, EVM, PIN)] => true);
    rule!(btc_override, {}, [route(BTC, REST, "https://btc.test")] => true);
    rule!(duplicate_id, {}, [route(BASE, EVM, OP), route(BASE, EVM, PIN)] => false);
    rule!(wrong_id, {}, [edited("network_id", json!("other"))] => false);
    rule!(wrong_kind, {}, [edited("kind", json!(REST))] => false);
    rule!(wrong_url, {}, [route(BASE, EVM, NEW)] => false);
    rule!(wrong_index, {}, [edited("index", json!(1))] => false);
    rule!(wrong_source, {}, [edited("source", json!({"kind":"market"}))] => false);
    rule!(extra_source_key, {}, [edited("source", json!({"kind":"network","x":1}))] => false);
    rule!(long_raw_url, {}, [route(BASE, EVM, &format!("{OP:<4097}"))] => false);
    rule!(trim_url, {}, [route(BASE, EVM, &format!("{OP}/ "))] => true);
    rule!(trim_config_rpc_url, {"networks":[network(BASE, EVM, &format!(" {NEW}// "))]}, [route(BASE, EVM, NEW)] => true);
    rule!(trim_operator_url, {}, [route(BASE, EVM, OP)] => true, format!(" {OP}// "));
    rule!(empty_list, {"networks":[]}, [] => false);
    rule!(top_level_networks_with_extra, {"extra":{}, "networks":[network(BASE, EVM, NEW)]}, [route(BASE, EVM, NEW)] => true);
    rule!(unknown_kind, {"networks":[network(BASE, "other", NEW)]}, [] => false);
    rule!(empty_id, {"networks":[network(" ", EVM, NEW)]}, [] => false);
    rule!(empty_rpc, {"networks":[network(BASE, EVM, "")]}, [] => false);
    rule!(empty_core_rpc, {"networks":[network(BTC, "bitcoin_core_rpc", "")]}, [] => true);
    rule!(full_drops_default, {"networks":[network(BTC, REST, NEW)]}, [route(BASE, EVM, PIN)] => false);
    rule!(full_wrong_kind, {"networks":[network(BASE, EVM, NEW)]}, [route(BASE, REST, NEW)] => false);
    rule!(base_replaced, {PROTECTED:network(BASE, EVM, NEW)}, [route(BASE, EVM, OP)] => false);
    rule!(btc_replaced, {PROTECTED:network(BTC, REST, NEW)}, [route(BTC, REST, "https://btc.test")] => false);
    rule!(ambiguous, {"networks":[network(BASE, EVM, NEW)], PROTECTED:network(BASE, EVM, NEW)}, [] => false);
    rule!(empty_route, {PROTECTED:network(BTC, "bitcoin_core_rpc", "")}, [route(BTC, "bitcoin_core_rpc", "")] => false);

    fn batch(n: usize, row: fn(&str, &str, &str) -> Value) -> Vec<Value> {
        (0..n).map(|i| row(&i.to_string(), EVM, NEW)).collect()
    }
    rule!(route_limit, {"networks":batch(256, network)}, (batch(256, route)) => true);
    rule!(too_many_routes, {"networks":batch(257, network)}, (batch(257, route)) => false);

    #[test]
    fn full_networks_drop_earlier_replacements() {
        let mut state = ChainRouteState::default();
        let first = json!({PROTECTED: network(BASE, EVM, NEW)});
        let full = json!({"networks": [network(BTC, REST, NEW)]});
        let ok = json!({"status": "ok", "data":{"routes":[]}});
        state.accept(&first, &Value::Null, &ok).unwrap();
        assert!(state.permits(BASE, EVM, NEW));
        state.accept(&full, &Value::Null, &ok).unwrap();
        assert!(state.permits(BTC, REST, NEW));
        assert!(!state.permits(BASE, EVM, NEW));
    }

    #[test]
    fn only_accepted_inits_change_routes() {
        let mut state = ChainRouteState::default();
        let config = json!({"networks":[network(BASE, EVM, NEW)]});
        let ok = json!({"status":"ok","data":{"routes":[route(BASE, EVM, NEW)]}});
        let missing = json!({"status":"ok","data":{}});
        let bad = json!({"status":"ok","data":{"routes":null}});
        let error = json!({"status":"error"});
        state.accept(&config, &Value::Null, &error).unwrap();
        assert!(state.accept(&config, &Value::Null, &missing).is_none());
        assert!(state.accept(&config, &Value::Null, &bad).is_none());
        assert!(!state.permits(BASE, EVM, NEW));
        state.accept(&config, &Value::Null, &ok).unwrap();
        state.accept(&Value::Null, &Value::Null, &ok).unwrap();
        assert!(state.permits(BASE, EVM, NEW));
    }
}
