//! Home rights adapter. The Runtime supplies the principal, never a guest-selected wallet.
use crate::access_gate::{AccessDenial, AccessGate, AccessGrant, AccessQuery, DenyAllAccessGate};
use crate::protected_content_runtime::load_runtime_custody_profile_did;
use async_trait::async_trait;
use elastos_common::AccessPolicy;
use elastos_runtime::provider::{ProviderInvocation, ProviderRegistry, ProviderTransfer};
use elastos_wallet_contract::{WalletProviderOperationV2::ListAccounts, *};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use AccessDenial::*;

struct ElacityAccessGate {
    registry: Arc<ProviderRegistry>,
    data_dir: PathBuf,
}

pub(crate) async fn provider_access_gate(
    registry: Arc<ProviderRegistry>,
    data_dir: PathBuf,
) -> Arc<dyn AccessGate> {
    let ready = registry.sub_provider_schemes().await;
    if ready.iter().any(|s| s == "wallet") && ready.iter().any(|s| s == "chain") {
        Arc::new(ElacityAccessGate { registry, data_dir })
    } else {
        Arc::new(DenyAllAccessGate)
    }
}

fn decimal_uint256_to_hex_quantity(id: &str) -> Option<String> {
    if !(1..=78).contains(&id.len()) || (id.len() > 1 && id.starts_with('0')) {
        return None;
    }
    // Multiply the big-endian value by ten and add each digit. A final carry is overflow.
    let mut bytes = [0u8; 32];
    for digit in id.chars() {
        let mut carry = digit.to_digit(10)?;
        for byte in bytes.iter_mut().rev() {
            carry += u32::from(*byte) * 10;
            *byte = carry as u8;
            carry >>= 8;
        }
        if carry != 0 {
            return None;
        }
    }
    let hex = hex::encode(bytes);
    let digits = hex.trim_start_matches('0');
    let quantity = if digits.is_empty() { "0" } else { digits };
    Some(format!("0x{quantity}"))
}

fn wallet<'a>(row: &'a Value, person: &str, target: &str) -> Option<&'a str> {
    let ns = row["chain_namespace"].as_str()?;
    let proof = row["proof_type"].as_str()?;
    let address = row["address"].as_str()?;
    (row["principal_id"] == person
        && row["revoked_at"].is_null()
        && !row["proof_binding_id"].as_str()?.trim().is_empty()
        && matches!(proof, "siwe" | "managed_evm" | "siwe_erc1271")
        && ns.strip_prefix("eip155:")?.parse::<u64>().ok()? > 0
        && account_serves_chain_namespace(ns, proof, target)
        && elastos_runtime::auth::validate_evm_address(address).is_ok())
    .then_some(address)
}

// Limit both lists before scanning. Only the first 17 eligible rows are needed to detect overflow.
fn list<'a>(data: &'a Option<Value>, field: &str, msg: &str) -> Result<&'a [Value], AccessDenial> {
    let rows = data.as_ref().and_then(|v| v[field].as_array());
    match rows {
        Some(a) if a.len() <= 256 => Ok(a),
        _ => Err(Unavailable(msg.into())),
    }
}

fn success(mut reply: Value) -> Option<Value> {
    (reply["status"] == "ok").then(|| reply["data"].take())
}

impl ElacityAccessGate {
    // A read-only Runtime query. Before launch there is no guest session.
    async fn accounts(&self, query: &AccessQuery) -> Option<Value> {
        let now = crate::auth::now_ts();
        let id = format!("wallet-request:{:032x}", rand::random::<u128>());
        let person = &query.principal_id;
        let session = query.session.as_ref().unwrap_or(&id);
        let ctx = VerifiedWalletInvocationContext::new(person, session, None, &id, "runtime", &id)
            .ok()?;
        let operation = ListAccounts {
            include_revoked: false,
        };
        let end = now.checked_add(MAX_INVOCATION_TTL_SECS)?;
        let request = WalletProviderRequestV2::new(&ctx, id, now, end, operation).ok()?;
        let call = ProviderInvocation {
            source: "runtime".into(),
            target: "wallet".into(),
            op: WALLET_BUS_OPERATION.into(),
            request: json!({"op":WALLET_BUS_OPERATION,"request":request}),
            transfer: ProviderTransfer::Json,
            range: None,
            progress: None,
            transport: Default::default(),
        };
        let data = success(self.registry.invoke_provider(call).await.ok()?)?;
        let answer: WalletProviderResponseV2 = serde_json::from_value(data).ok()?;
        answer.validate_for_request(&request).ok()?;
        match answer.result {
            WalletResultV2::Ok { data } => Some(data),
            _ => None,
        }
    }

    async fn chain(&self, request: &Value) -> Option<Value> {
        success(self.registry.send_raw("chain", request).await.ok()?)
    }

    async fn ownership(
        &self,
        p: &AccessPolicy,
        chain_id: u64,
        token: &str,
        address: &str,
    ) -> Option<(bool, u64, u64)> {
        let id = format!("item:{:032x}", rand::random::<u128>());
        let request = json!({"op":"resolve_protected_content_item_access","block":"latest",
            "request_id":id,"network":p.chain,"wallet":address,
            "ledger":p.contract,"token_id":token});
        let r = self.chain(&request).await?;
        let at = r["observed_at"].as_u64()?;
        let block = r["finalized_block_number"].as_u64()?;
        (r["schema"] == "elastos.chain.protected-content-item-access/v1"
            && r["request_id"] == id
            && r["network"] == p.chain
            && r["chain_id"] == chain_id
            && r["wallet"].as_str()?.eq_ignore_ascii_case(address)
            && r["ledger"] == p.contract
            && r["token_id"] == token
            && at > 0)
            .then_some((r["has_access"].as_bool()?, block, at))
    }
}

#[async_trait]
impl AccessGate for ElacityAccessGate {
    async fn check_access(&self, q: &AccessQuery) -> Result<AccessGrant, AccessDenial> {
        let p = &q.policy;
        let token = decimal_uint256_to_hex_quantity(&p.item_id)
            .ok_or_else(|| Unavailable("the item number is invalid".into()))?;
        let home = self.data_dir.clone();
        let person = q.principal_id.clone();
        let profile = move || load_runtime_custody_profile_did(&home, &person);
        let Ok(Ok(holder_did)) = tokio::task::spawn_blocking(profile).await else {
            return Err(Unavailable("the signed profile could not be read".into()));
        };
        let chains = self.chain(&json!({"op":"networks"})).await;
        let rows = list(&chains, "networks", "the chain list could not be read")?;
        let mut found = rows.iter().filter(|r| r["id"] == p.chain);
        let chain_id = found
            .next()
            .filter(|r| {
                r["kind"] == "evm_json_rpc" && r["configured"] == true && found.next().is_none()
            })
            .and_then(|r| r["chain_id"].as_u64())
            .filter(|id| *id > 0)
            .ok_or_else(|| UnsupportedChain(p.chain.clone()))?;
        let target = format!("eip155:{chain_id}");
        let accounts = self.accounts(q).await;
        let rows = list(&accounts, "accounts", "the wallet list could not be read")?;
        let wallets = rows
            .iter()
            .filter_map(|r| wallet(r, &q.principal_id, &target))
            .take(17)
            .collect::<Vec<_>>();
        if wallets.is_empty() {
            return Err(NoVerifiedWallet);
        }
        if wallets.len() > 16 {
            return Err(Unavailable("over 16 eligible wallets".into()));
        }
        let mut denial = OwnershipDenied;
        let grant = |block, checked_at| AccessGrant {
            holder_did,
            block,
            checked_at,
        };
        for address in wallets {
            match self.ownership(p, chain_id, &token, address).await {
                Some((true, block, checked_at)) => return Ok(grant(block, checked_at)),
                Some((false, ..)) => {}
                None => denial = Unavailable("the chain could not confirm ownership".into()),
            }
        }
        Err(denial)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::collaboration_profile_authority::tests::write_test_profile;
    use elastos_runtime::capability::{CapabilityManager, PendingRequestStore};
    use elastos_runtime::provider::{Provider, ProviderError, ResourceRequest, ResourceResponse};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BOTH: &[&str] = &["wallet", "chain"];
    const PERSON: &str = "person:local:paid";
    const LEDGER: &str = "0x1111111111111111111111111111111111111111";
    const ADDRESS: &str = "0x22222222222222222222222222222222222222aB";

    struct Pair {
        chains: Value,
        accounts: Value,
        answers: Value,
        calls: AtomicUsize,
    }

    fn pair() -> Pair {
        Pair {
            chains: json!([{"id":"base","kind":"evm_json_rpc","configured":true,"chain_id":8453}]),
            accounts: json!([{"principal_id":PERSON,"chain_namespace":"eip155:8453",
                "address":ADDRESS,"proof_type":"managed_evm","proof_binding_id":"proof:managed:1",
                "revoked_at":null,"label":"Ada: wallet 🪙"}]),
            answers: json!([true]),
            calls: AtomicUsize::new(0),
        }
    }

    #[async_trait]
    impl Provider for Pair {
        fn name(&self) -> &'static str {
            "test-pair"
        }
        fn schemes(&self) -> Vec<&'static str> {
            vec![]
        }
        async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
            unreachable!()
        }
        async fn send_raw(&self, q: &Value) -> Result<Value, ProviderError> {
            let data = match q["op"].as_str().unwrap() {
                "networks" => json!({"networks":self.chains}),
                WALLET_BUS_OPERATION => {
                    let r: WalletProviderRequestV2 =
                        serde_json::from_value(q["request"].clone()).unwrap();
                    r.validate_at(crate::auth::now_ts()).unwrap();
                    assert_eq!(r.authority.principal_id, PERSON);
                    let ListAccounts { include_revoked } = r.operation else {
                        panic!()
                    };
                    assert!(!include_revoked);
                    let data = json!({"accounts":self.accounts});
                    let result = WalletResultV2::Ok { data };
                    let mut response = WalletProviderResponseV2::for_request(&r, result);
                    if self.accounts == json!(["wrong binding"]) {
                        response.request_id = "other".into();
                    }
                    json!(response)
                }
                "resolve_protected_content_item_access" => {
                    let i = self.calls.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(q["wallet"], self.accounts[i]["address"]);
                    assert_eq!(q["network"], "base");
                    assert_eq!(q["ledger"], LEDGER);
                    assert_eq!(q["token_id"], "0x2a");
                    assert_eq!(q["block"], "latest");
                    if self.answers[i].is_null() {
                        return Err(ProviderError::Provider("timeout".into()));
                    }
                    let mut reply = json!({"schema":"elastos.chain.protected-content-item-access/v1",
                        "request_id":q["request_id"],"network":"base","chain_id":8453,
                        "ledger":LEDGER,"wallet":q["wallet"].as_str().unwrap().to_ascii_lowercase(),"token_id":"0x2a",
                        "has_access":self.answers[i],"finalized_block_number":9001,"observed_at":1800000000});
                    if let Some(field) = self.answers[i].as_str() {
                        reply["has_access"] = json!(true);
                        reply[field] = json!(if field == "observed_at" { 0 } else { -1 });
                    }
                    reply
                }
                _ => unreachable!(),
            };
            Ok(json!({"status":"ok","data":data}))
        }
    }

    async fn check(p: Pair, providers: &[&str]) -> Result<AccessGrant, AccessDenial> {
        let (rt, dir) = crate::runtime::tests::test_runtime().await;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        write_test_profile(dir.path(), PERSON, "Ada");
        let did = load_runtime_custody_profile_did(dir.path(), PERSON).unwrap();
        let reg = Arc::new(ProviderRegistry::new());
        let p = Arc::new(p);
        for name in providers {
            reg.register_sub_provider(name, p.clone()).await.unwrap();
        }
        let manager = CapabilityManager::new(Arc::default(), Arc::default(), Arc::default());
        let pending = PendingRequestStore::new(manager.audit_log().clone());
        let home = dir.path().into();
        rt.set_provider_registry(reg, manager.into(), pending.into(), home)
            .await;
        let spec = json!({"chain":"base","contract":LEDGER,"item_id":"42"});
        let mut policy: AccessPolicy = serde_json::from_value(spec).unwrap();
        let result = rt.check_capsule_access(PERSON, &policy, None).await;
        if let Ok(grant) = &result {
            assert_eq!(grant.holder_did, did);
            let missing = rt.check_capsule_access("unknown", &policy, None).await;
            let profile = Unavailable("the signed profile could not be read".into());
            assert_eq!(missing, Err(profile));
            policy.item_id = "42?".into();
            let bad = rt.check_capsule_access(PERSON, &policy, None).await;
            assert_eq!(bad, Err(Unavailable("the item number is invalid".into())));
        } else if !matches!(result, Err(OwnershipDenied)) && result != Err(outage()) {
            assert_eq!(p.calls.load(Ordering::SeqCst), 0);
        }
        result
    }

    #[test]
    fn full_uint256() {
        let hex = decimal_uint256_to_hex_quantity;
        let max = "115792089237316195423570985008687907853269984665640564039457584007913129639935";
        assert_eq!(hex("0").as_deref(), Some("0x0"));
        assert_eq!(hex("42").as_deref(), Some("0x2a"));
        let mid = u128::MAX;
        assert_eq!(hex(&mid.to_string()), Some(format!("{mid:#x}")));
        assert_eq!(hex(max), Some(format!("0x{}", "f".repeat(64))));
        let overflow = format!("{}6", &max[..77]);
        for bad in ["", "-1", "00", "x", &format!("{max}0"), &overflow] {
            assert_eq!(hex(bad), None);
        }
    }

    #[tokio::test]
    async fn startup_grants_the_verified_holder() {
        let got = check(pair(), BOTH).await.map(|g| (g.block, g.checked_at));
        assert_eq!(got, Ok((9001, 1800000000)));
    }

    #[tokio::test]
    async fn startup_requires_both_providers() {
        for present in ["chain", "wallet"] {
            assert_eq!(check(pair(), &[present]).await, Err(NotConfigured));
        }
    }

    #[tokio::test]
    async fn only_one_configured_evm_chain() {
        let base = pair().chains[0].clone();
        let names = "BASE|Base|bases|baseCoin|base?|base#||.|..|::1";
        for name in names.split('|') {
            let mut p = pair();
            p.chains[0]["id"] = json!(name);
            assert_eq!(check(p, BOTH).await, Err(UnsupportedChain("base".into())));
        }
        for chains in [
            json!([]),
            json!([base, base]),
            json!([{"id":"base","kind":"bitcoin_rest","chain_id":8453,"configured":true}]),
            json!([{"id":"base","kind":"evm_json_rpc","chain_id":8453,"configured":false}]),
            json!([{"id":"base","kind":"evm_json_rpc","configured":true,"chain_id":0}]),
        ] {
            let p = Pair { chains, ..pair() };
            assert_eq!(check(p, BOTH).await, Err(UnsupportedChain("base".into())));
        }
    }

    #[tokio::test]
    async fn wallets_are_verified_active_and_scoped() {
        let mut p = pair();
        p.accounts[0]["chain_namespace"] = json!("eip155:1");
        assert!(check(p, BOTH).await.is_ok());
        for (proof, field, value) in [
            ("siwe", "principal_id", json!("other")),
            ("siwe", "revoked_at", json!(1)),
            ("siwe", "proof_binding_id", json!("")),
            ("siwe", "proof_type", json!("unknown")),
            ("siwe", "address", json!("bad")),
            ("siwe", "chain_namespace", json!("eip155:bad")),
            ("siwe_erc1271", "chain_namespace", json!("eip155:1")),
        ] {
            let mut p = pair();
            p.accounts[0]["proof_type"] = json!(proof);
            p.accounts[0][field] = value;
            assert_eq!(check(p, BOTH).await, Err(NoVerifiedWallet), "{field}");
        }
    }

    #[tokio::test]
    async fn wallet_fallback_and_outage() {
        for (answers, expected) in [
            (json!([false, true]), Ok(9001)),
            (json!([null, true]), Ok(9001)),
            (json!([false, false]), Err(OwnershipDenied)),
            (json!([null, false]), Err(outage())),
            (json!([false, null]), Err(outage())),
        ] {
            let mut p = pair();
            p.answers = answers;
            p.accounts = json!([p.accounts[0], p.accounts[0]]);
            p.accounts[1]["address"] = json!(LEDGER);
            assert_eq!(check(p, BOTH).await.map(|g| g.block), expected);
        }
    }

    fn outage() -> AccessDenial {
        Unavailable("the chain could not confirm ownership".into())
    }

    #[tokio::test]
    async fn rejects_unbound_chain_replies() {
        let fields = "schema request_id network chain_id ledger wallet token_id \
            finalized_block_number observed_at has_access";
        for field in fields.split_whitespace() {
            let mut p = pair();
            p.answers = json!([field]);
            assert_eq!(check(p, BOTH).await, Err(outage()), "{field}");
        }
    }

    #[tokio::test]
    async fn provider_lists_are_bounded_and_bound() {
        assert!(success(json!({"status":"error","data":true})).is_none());
        let mut p = pair();
        p.chains = json!(vec![0; 257]);
        let chains = Unavailable("the chain list could not be read".into());
        assert_eq!(check(p, BOTH).await, Err(chains));
        for accounts in [json!(["wrong binding"]), json!(vec![0; 257])] {
            let p = Pair { accounts, ..pair() };
            let wallets = Unavailable("the wallet list could not be read".into());
            assert_eq!(check(p, BOTH).await, Err(wallets));
        }
    }

    #[tokio::test]
    async fn wallet_limit_precedes_item_reads() {
        let mut p = pair();
        p.accounts = Value::Array(vec![p.accounts[0].clone(); 16]);
        p.answers = json!(vec![false; 16]);
        assert_eq!(check(p, BOTH).await, Err(OwnershipDenied));
        let mut p = pair();
        p.accounts = Value::Array(vec![p.accounts[0].clone(); 17]);
        let limit = Unavailable("over 16 eligible wallets".into());
        assert_eq!(check(p, BOTH).await, Err(limit));
    }
}
