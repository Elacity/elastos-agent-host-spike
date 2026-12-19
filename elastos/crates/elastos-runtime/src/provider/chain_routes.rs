use super::chain_resolver::PROTECTED;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use ChainRouteKind::*;
use ChainWireError::{Invalid, Unknown};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChainRouteKind {
    EvmJsonRpc,
    MainchainRest,
    BitcoinCoreRpc,
    BitcoinRest,
}

#[derive(Clone, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum PolicyAction {
    View,
    Stream,
    Download,
    Execute,
}

#[derive(Clone, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum RouteSource {
    Network {},
    Market {},
    Policy {
        rights_method: String,
        action: PolicyAction,
    },
}

#[derive(Clone, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
struct RouteKey {
    network_id: String,
    source: RouteSource,
    index: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PublishedRoute {
    #[serde(flatten)]
    key: RouteKey,
    kind: ChainRouteKind,
    url: String,
}

#[derive(Clone)]
pub struct AcceptedRoute {
    pub kind: ChainRouteKind,
    pub url: String,
}

const ELA_API: &str = "https://blockchain.elastos.io/api/v1";
pub(super) const CHAIN_ROUTE_DEFAULTS: [(&str, ChainRouteKind, &str); 4] = [
    ("ela-mainnet", MainchainRest, ELA_API),
    ("esc-mainnet", EvmJsonRpc, "https://api.elastos.io/esc"),
    ("base-mainnet", EvmJsonRpc, "https://mainnet.base.org"),
    ("btc-mainnet", BitcoinRest, "https://mempool.space/api"),
];

fn normalized(url: &str) -> &str {
    url.trim().trim_end_matches('/')
}

#[derive(Clone)]
struct NetworkRoutes {
    kind: ChainRouteKind,
    lists: BTreeMap<RouteSource, Vec<String>>,
}

impl NetworkRoutes {
    fn from_init(row: &Value) -> Option<Self> {
        let kind = serde_json::from_value(row["kind"].clone()).ok()?;
        let url = normalized(row["rpc_url"].as_str()?);
        if url.is_empty() && kind != BitcoinCoreRpc {
            return None;
        }
        let mut lists = BTreeMap::from([(RouteSource::Network {}, vec![url.into()])]);
        let mut add = |source, item: &Value| {
            let urls = serde_json::from_value(item["evidence_rpc_urls"].clone()).ok()?;
            (kind == EvmJsonRpc && lists.insert(source, urls).is_none()).then_some(())
        };
        if let Some(market) = row.get("protected_content_market").filter(|v| !v.is_null()) {
            add(RouteSource::Market {}, market)?;
        }
        let methods = match row.get("rights_methods") {
            Some(list) => list.as_array()?.as_slice(),
            None => &[],
        };
        for method in methods {
            if let Some(policies) = method.get("protected_content_policies") {
                for policy in policies.as_array()? {
                    let source = RouteSource::Policy {
                        rights_method: method["id"].as_str()?.into(),
                        action: serde_json::from_value(policy["action"].clone()).ok()?,
                    };
                    add(source, policy)?;
                }
            }
        }
        Some(Self { kind, lists })
    }
}

// Runtime replacements survive issuer refreshes and shadow both pins and operator URLs.
#[derive(Clone, Default)]
pub struct ChainRouteState {
    full: bool,
    replaced: BTreeMap<String, NetworkRoutes>,
    overrides: BTreeMap<&'static str, String>,
    accepted: BTreeMap<RouteKey, AcceptedRoute>,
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
            next.replaced
                .insert(id.into(), NetworkRoutes::from_init(row)?);
        }
        let base = ("base-mainnet", "BASE_RPC_URL");
        let btc = ("btc-mainnet", "BITCOIN_REST_URL");
        for (id, key) in [base, btc] {
            if let Some(url) = settings[key].as_str() {
                next.overrides.insert(id, normalized(url).into());
            }
        }
        next.accepted.clear();
        let rows = reply["data"]["routes"]
            .as_array()
            .filter(|r| r.len() <= 256)?;
        for row in rows {
            let PublishedRoute { key, kind, url } = serde_json::from_value(row.clone()).ok()?;
            (url.len() <= 4096).then_some(())?;
            let url = normalized(&url);
            (!url.is_empty() && next.permits(&key, kind, url)).then_some(())?;
            let route = AcceptedRoute {
                kind,
                url: url.into(),
            };
            next.accepted.insert(key, route).is_none().then_some(())?;
        }
        *self = next;
        Some(())
    }

    fn permits(&self, key: &RouteKey, kind: ChainRouteKind, url: &str) -> bool {
        let id = key.network_id.as_str();
        if let Some(network) = self.replaced.get(id) {
            return kind == network.kind
                && network
                    .lists
                    .get(&key.source)
                    .and_then(|urls| urls.get(key.index))
                    .is_some_and(|s| normalized(s) == url);
        }
        let operator = self.overrides.get(id).is_some_and(|u| u == url);
        !self.full
            && key.index == 0
            && matches!(key.source, RouteSource::Network {})
            && CHAIN_ROUTE_DEFAULTS
                .iter()
                .any(|&(n, k, pin)| id == n && kind == k && (url == pin || operator))
    }

    /// Reserve the id only after validating the complete request. The socket
    /// owner removes it from the per-connection set when the attempt ends.
    pub fn parse_request_line(
        &self,
        line: &[u8],
        in_flight: &mut BTreeSet<String>,
    ) -> Result<(ChainRequest, AcceptedRoute), ChainWireError> {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        if line.len() > 1 << 20 || line.contains(&b'\n') {
            return Err(Invalid);
        }
        let call: ChainRequest = serde_json::from_slice(line).map_err(|_| Invalid)?;
        if !valid_id(&call.id)
            || in_flight.contains(&call.id)
            || !(1..=15000).contains(&call.timeout_ms)
            || (matches!(call.key.source, RouteSource::Network {}) && call.key.index != 0)
        {
            return Err(Invalid);
        }
        let rpc = match &call.request {
            ChainWireRequest::JsonRpc(Value::Object(_)) => true,
            ChainWireRequest::JsonRpc(Value::Array(a))
                if !a.is_empty() && a.iter().all(Value::is_object) =>
            {
                true
            }
            ChainWireRequest::Get { path, .. } if relative(path) => false,
            _ => return Err(Invalid),
        };
        let route = self.accepted.get(&call.key).ok_or(Unknown)?;
        if rpc != matches!(route.kind, EvmJsonRpc | BitcoinCoreRpc) {
            return Err(Invalid);
        }
        in_flight.insert(call.id.clone());
        Ok((call, route.clone()))
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

fn relative(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let base = path.split_once('?').map_or(path, |(base, _)| base);
    !path.is_empty()
        && !path.starts_with(['/', '?'])
        && !path.contains(['\\', ':', '#', '@'])
        && !path.chars().any(|c| c.is_control() || c.is_whitespace())
        && !["%2e", "%2f", "%5c"].iter().any(|s| lower.contains(s))
        && !base.split('/').any(|s| matches!(s, "." | ".."))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChainRequest {
    #[serde(flatten)]
    key: RouteKey,
    pub id: String,
    pub timeout_ms: u64,
    pub request: ChainWireRequest,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ChainWireRequest {
    JsonRpc(Value),
    Get { path: String, accept: ChainAccept },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChainAccept {
    Json,
    Text,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub enum ChainWireError {
    #[serde(rename = "www_chain_line_invalid")]
    Invalid,
    #[serde(rename = "www_chain_route_unknown")]
    Unknown,
    #[serde(rename = "www_chain_unreachable")]
    Unreachable,
    #[serde(rename = "www_chain_http_error")]
    HttpError,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ChainWireReply {
    Ok {
        http_status: u16,
        body: Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        retry_after_secs: Option<u64>,
    },
    Error {
        code: ChainWireError,
    },
}

pub fn parse_retry_after_secs(header: &str) -> Option<u64> {
    let value = header.trim();
    value.bytes().all(|b| b.is_ascii_digit()).then_some(())?;
    value.parse().ok()
}

pub fn write_reply_line(id: &str, reply: ChainWireReply) -> Result<Vec<u8>, ChainWireError> {
    if !valid_id(id) {
        return Err(Invalid);
    }
    let mut value = json!(reply);
    value["id"] = json!(id);
    if matches!(reply, ChainWireReply::Error { .. }) {
        value["message"] = json!("Chain request failed");
    }
    let mut bytes = serde_json::to_vec(&value).map_err(|_| Invalid)?;
    bytes.push(b'\n');
    Ok(bytes)
}

#[cfg(test)]
pub(super) fn route(id: &str, kind: impl Serialize, url: &str) -> Value {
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
            let row = networks
                .iter()
                .find(|row| row.contains(&format!("id: \"{id}\"")))
                .unwrap_or_else(|| panic!("missing default {id}"));
            assert!(row.contains(&format!("kind: ChainKind::{kind:?},")), "{id}");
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
            #[test]
            fn $name() {
                let settings = json!({"BASE_RPC_URL":OP, "BITCOIN_REST_URL":"https://btc.test"});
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
    rule!(extra_route_key, {}, [edited("caller", json!("a"))] => false);
    rule!(long_raw_url, {}, [route(BASE, EVM, &format!("{OP:<4097}"))] => false);
    rule!(trim_url, {}, [route(BASE, EVM, &format!("{OP}/ "))] => true);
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

    fn batch(n: usize, row: fn(&str, &'static str, &str) -> Value) -> Vec<Value> {
        (0..n).map(|i| row(&i.to_string(), EVM, NEW)).collect()
    }
    rule!(route_limit, {"networks":batch(256, network)}, (batch(256, route)) => true);
    rule!(too_many_routes, {"networks":batch(257, network)}, (batch(257, route)) => false);

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn requests_bind_to_accepted_routes_and_reserve_valid_ids_only() {
        let mut state = ChainRouteState::default();
        let rows = [
            route(BASE, EVM, PIN),
            route(BTC, REST, "https://mempool.space/api"),
        ];
        let ok = json!({"status":"ok","data":{"routes":rows}});
        state.accept(&Value::Null, &Value::Null, &ok).unwrap();
        let batch = json!([{"id":1},{"id":0}]);
        let line = json!({"id":ID,"network_id":BASE,"source":{"kind":"network"},"index":0,
                          "timeout_ms":15000,"request":{"json_rpc":batch}});
        let mut ids = BTreeSet::new();
        let mut parse = |v: &Value| state.parse_request_line(v.to_string().as_bytes(), &mut ids);
        for patch in [
            json!({"caller":"a"}),
            json!({"url":PIN}),
            json!({"id":"a"}),
            json!({"id":ID.to_uppercase()}),
            json!({"timeout_ms":0}),
            json!({"timeout_ms":15001}),
            json!({"index":1}),
            json!({"network_id":BTC}),
            json!({"source":{"kind":"network","url":PIN}}),
            json!({"request":{"json_rpc":{},"url":PIN}}),
            json!({"request":{"json_rpc":[]}}),
            json!({"request":{"json_rpc":[1]}}),
        ] {
            let mut bad = line.clone();
            for (key, value) in patch.as_object().unwrap() {
                bad[key] = value.clone();
            }
            assert_eq!(parse(&bad).err(), Some(Invalid), "{bad}");
        }
        let mut get = line.clone();
        get["request"] = json!({"get":{"path":"blocks?page=1","accept":"json"}});
        assert_eq!(parse(&get).err(), Some(Invalid));
        get["network_id"] = json!("absent");
        assert_eq!(parse(&get).err(), Some(Unknown));
        get["network_id"] = json!(BTC);
        get["request"]["get"]["url"] = json!(PIN);
        assert_eq!(parse(&get).err(), Some(Invalid));
        get["request"]["get"].as_object_mut().unwrap().remove("url");
        for path in [
            "..", "a/./b", "a/%2E.", "a%2fb", "%5C", "http://x", "/x", "\\x", "#", "@", "a b",
        ] {
            get["request"]["get"]["path"] = json!(path);
            assert_eq!(parse(&get).err(), Some(Invalid), "{path}");
        }
        get["request"]["get"]["path"] = json!("blocks?page=1&pageSize=1");
        get["id"] = json!("a".repeat(32));
        assert!(parse(&get).is_ok());
        let (call, _) = parse(&line).unwrap();
        assert!(matches!(call.request, ChainWireRequest::JsonRpc(v) if v == batch));
        assert_eq!(parse(&line).err(), Some(Invalid));
        let padded = line.to_string() + &" ".repeat(1 << 20);
        let result = state.parse_request_line(padded.as_bytes(), &mut BTreeSet::new());
        assert_eq!(result.err(), Some(Invalid));
    }

    #[test]
    fn replies_only_carry_delta_seconds_for_http_responses() {
        let reply = |result| {
            let bytes = write_reply_line(ID, result).unwrap();
            assert_eq!(bytes.last(), Some(&b'\n'));
            serde_json::from_slice::<Value>(&bytes).unwrap()
        };
        let http = |header| {
            reply(ChainWireReply::Ok {
                http_status: 429,
                body: json!({"error":1}),
                retry_after_secs: parse_retry_after_secs(header),
            })
        };
        assert_eq!(
            http(" 1 "),
            json!({"id":ID,"status":"ok","http_status":429,
            "body":{"error":1},"retry_after_secs":1})
        );
        assert_eq!(http("42")["retry_after_secs"], 42);
        for header in [
            "Wed, 21 Oct 2015 07:28:00 GMT",
            "+1",
            "1.5",
            "18446744073709551616",
        ] {
            assert!(http(header).get("retry_after_secs").is_none());
        }
        let error = reply(ChainWireReply::Error {
            code: ChainWireError::Unreachable,
        });
        assert_eq!(error["code"], "www_chain_unreachable");
        assert!(error.get("retry_after_secs").is_none());
    }

    #[test]
    fn evidence_positions_survive_refresh_and_reject_substitution() {
        let fixture = include_str!("../../../../tests/fixtures/chain-second-init.json");
        let mut config: Value = serde_json::from_str(fixture).unwrap();
        let market = json!({"kind":"market"});
        let policy =
            json!({"kind":"policy","rights_method":"has_access_by_content_id","action":"view"});
        let row = |source: &Value, host: &str| {
            json!({"network_id":"esc-mainnet","kind":EVM,
            "source":source,"index":0,"url":format!("https://{host}.example.invalid")})
        };
        let mut state = ChainRouteState::default();
        let ok = json!({"status":"ok","data":{"routes":[row(&market,"market-a"),row(&policy,"rights-a")]}});
        state.accept(&config, &Value::Null, &ok).unwrap();
        state.accept(&json!({}), &Value::Null, &ok).unwrap();
        assert_eq!(state.accepted.len(), 2);
        for wrong in [row(&policy, "market-a"), row(&market, "market-b")] {
            let bad = json!({"status":"ok","data":{"routes":[wrong]}});
            assert!(state.accept(&Value::Null, &Value::Null, &bad).is_none());
            assert_eq!(state.accepted.len(), 2);
        }
        let empty = json!({"status":"ok","data":{"routes":[]}});
        config[PROTECTED]["kind"] = json!(REST);
        assert!(state.accept(&config, &Value::Null, &empty).is_none());
        config[PROTECTED]["kind"] = json!(EVM);
        let methods = &mut config[PROTECTED]["rights_methods"];
        *methods = json!([methods[0], methods[0]]);
        assert!(state.accept(&config, &Value::Null, &empty).is_none());
    }

    #[test]
    fn full_networks_drop_earlier_replacements() {
        let mut state = ChainRouteState::default();
        let first = json!({PROTECTED: network(BASE, EVM, NEW)});
        let full = json!({"networks": [network(BTC, REST, NEW)]});
        let ok = json!({"status":"ok","data":{"routes":[route(BASE,EVM,NEW)]}});
        state.accept(&first, &Value::Null, &ok).unwrap();
        let other = json!({"status":"ok","data":{"routes":[route(BTC,REST,NEW)]}});
        state.accept(&full, &Value::Null, &other).unwrap();
        assert_eq!(state.accepted.len(), 1);
        let resolve = |network_id: &str, request: Value| {
            let line = json!({"id":ID,"network_id":network_id,"source":{"kind":"network"},
                              "index":0,"timeout_ms":15000,"request":request});
            state
                .parse_request_line(line.to_string().as_bytes(), &mut BTreeSet::new())
                .map(|(_, route)| route.url)
        };
        let get = json!({"get":{"path":"blocks","accept":"json"}});
        assert_eq!(resolve(BTC, get), Ok(NEW.into()));
        assert_eq!(resolve(BASE, json!({"json_rpc":{}})), Err(Unknown));
        assert!(state.accept(&Value::Null, &Value::Null, &ok).is_none());
    }

    #[test]
    fn only_accepted_inits_change_routes() {
        let mut state = ChainRouteState::default();
        let config = json!({"networks":[network(BASE, EVM, NEW)]});
        let ok = json!({"status":"ok","data":{"routes":[route(BASE,EVM,NEW)]}});
        state.accept(&config, &Value::Null, &ok).unwrap();
        let other = json!({"networks":[network(BTC, REST, PIN)]});
        state
            .accept(&other, &Value::Null, &json!({"status":"error"}))
            .unwrap();
        assert_eq!(state.accepted.values().next().unwrap().url, NEW);
        let bad = json!({"status":"ok","data":{"routes":null}});
        assert!(state.accept(&other, &Value::Null, &bad).is_none());
        assert_eq!(state.accepted.values().next().unwrap().url, NEW);
        state.accept(&Value::Null, &Value::Null, &ok).unwrap();
    }
}
