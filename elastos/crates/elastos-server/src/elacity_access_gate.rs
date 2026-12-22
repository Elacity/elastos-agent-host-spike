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
    #[cfg(unix)]
    if let Some(gateway) = managed::Gateway::for_child(&data_dir) {
        return Arc::new(gateway);
    }
    #[cfg(not(unix))]
    let data_dir = crate::api::gateway::home_launch_auth_data_dir(&data_dir);
    local_gate(registry, data_dir).await
}

async fn local_gate(registry: Arc<ProviderRegistry>, data_dir: PathBuf) -> Arc<dyn AccessGate> {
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
        && row.get("revoked_at")?.is_null()
        && !row["proof_binding_id"].as_str()?.trim().is_empty()
        && matches!(proof, "siwe" | "managed_evm" | "siwe_erc1271")
        && ns.strip_prefix("eip155:")?.parse::<u64>().ok()? > 0
        && account_serves_chain_namespace(ns, proof, target)
        && address.len() == 42
        && elastos_runtime::auth::validate_evm_address(address).is_ok())
    .then_some(address)
}

// Limit both lists before scanning. Only the first 17 distinct wallets are needed to detect overflow.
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
    ) -> Result<(bool, u64, u64), AccessDenial> {
        let unconfirmed = || Unavailable("the chain could not confirm ownership".into());
        let id = format!("item:{:032x}", rand::random::<u128>());
        let request = json!({"op":"resolve_protected_content_item_access","block":"latest",
            "request_id":id,"network":p.chain,"wallet":address,
            "ledger":p.contract,"token_id":token});
        let reply = self.registry.send_raw("chain", &request).await;
        let reply = reply.map_err(|_| unconfirmed())?;
        if reply["code"] == "carrier_www_unavailable" {
            // The owner must allow an address first; the refusal names it.
            let text = reply["message"].as_str().map(str::to_owned);
            return Err(text.map_or_else(unconfirmed, Unavailable));
        }
        let answer = success(reply).and_then(|r| owned(&r, &id, p, chain_id, token, address));
        answer.ok_or_else(unconfirmed)
    }
}

/// The answer, when it is about exactly the item and address that were asked.
fn owned(
    r: &Value,
    id: &str,
    p: &AccessPolicy,
    chain_id: u64,
    token: &str,
    address: &str,
) -> Option<(bool, u64, u64)> {
    let at = r["observed_at"].as_u64()?;
    let block = r["finalized_block_number"].as_u64()?;
    (r["schema"] == "elastos.chain.protected-content-item-access/v1"
        && r["request_id"] == id
        && r["network"] == p.chain
        && r["chain_id"] == chain_id
        && r["wallet"].as_str()?.eq_ignore_ascii_case(address)
        && r["ledger"].as_str()?.eq_ignore_ascii_case(&p.contract)
        && r["token_id"] == token
        && at > 0)
        .then_some((r["has_access"].as_bool()?, block, at))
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
                r["kind"] == "evm_json_rpc"
                    && r["configured"] == true
                    && r["rights_methods"].as_array().is_some_and(|methods| {
                        // Use the same 256-row bound as the enclosing list.
                        if methods.len() > 256 {
                            return false;
                        }
                        let mut rights = methods
                            .iter()
                            .filter(|m| m["id"] == "has_access_by_content_id");
                        rights.next().is_some_and(|m| m["configured"] == true)
                            && rights.next().is_none()
                    })
                    && found.next().is_none()
            })
            .and_then(|r| r["chain_id"].as_u64())
            .filter(|id| *id > 0)
            .ok_or_else(|| UnsupportedChain(p.chain.clone()))?;
        let target = format!("eip155:{chain_id}");
        let accounts = self.accounts(q).await;
        let rows = list(&accounts, "accounts", "the wallet list could not be read")?;
        // One EOA can have a row per chain. Keep the first eligible spelling
        // and order. The set holds at most 17 validated 42-byte addresses.
        let mut seen = std::collections::HashSet::new();
        let wallets = rows
            .iter()
            .filter_map(|r| wallet(r, &q.principal_id, &target))
            .filter(|address| seen.insert(address.to_ascii_lowercase()))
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
                Ok((true, block, checked_at)) => return Ok(grant(block, checked_at)),
                Ok((false, ..)) => {}
                Err(unavailable) => denial = unavailable,
            }
        }
        Err(denial)
    }
}

#[cfg(test)]
mod quantities {
    use super::decimal_uint256_to_hex_quantity;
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
        for bad in ["", "-1", "00", "x", "٤٢", &format!("{max}0"), &overflow] {
            assert_eq!(hex(bad), None);
        }
    }
}

// A managed Home asks the gateway that owns the live wallet. A second wallet
// process would cache stale links and could miss a revocation. Only the decision
// crosses the private control channel. No account list or provider route does.
#[cfg(unix)]
pub(crate) mod managed {
    use super::*;
    use crate::api::viewer_gateway::CAPSULE_LAUNCH_TIMEOUT;
    use crate::runtime_control as control;
    use aes_gcm::{
        aead::{Aead, Payload},
        Aes256Gcm, KeyInit,
    };
    use axum::{body::Bytes, extract::DefaultBodyLimit, http::StatusCode, routing::post, Router};
    use serde::{Deserialize, Serialize};
    use std::time::Duration;

    const PATH: &str = "/api/home/check-access";
    const LIMIT: usize = 4096;
    pub(super) struct Gateway(pub(super) PathBuf);

    // Keep the wire representation private to this adapter.
    #[derive(Serialize, Deserialize)]
    #[serde(remote = "AccessDenial")]
    enum Refusal {
        NotConfigured,
        PrincipalRequired,
        NoVerifiedWallet,
        UnsupportedChain(String),
        OwnershipDenied,
        Unavailable(String),
    }

    #[derive(Serialize, Deserialize)]
    enum Decision {
        Grant(String, u64, u64),
        Deny(#[serde(with = "Refusal")] AccessDenial),
    }

    // Derive a separate channel key for this gateway generation. The attach
    // secret stays in the private coordinates. Each response authenticates
    // the exact randomized request as associated data.
    fn cipher(secret: &str) -> Option<Aes256Gcm> {
        let mut decoded = zeroize::Zeroizing::new([0u8; 32]);
        hex::decode_to_slice(secret, &mut *decoded).ok()?;
        let mut key = zeroize::Zeroizing::new([0u8; 32]);
        hkdf::Hkdf::<sha2::Sha256>::new(None, &*decoded)
            .expand(b"home/access/v1", &mut *key)
            .ok()?;
        Aes256Gcm::new_from_slice(&*key).ok()
    }

    // Reserve 12 bytes for the nonce and 16 for the authentication tag.
    const MAX_PLAIN: usize = LIMIT - 12 - 16;

    // Keep the whole buffer under the guard while the writer advances its slice.
    struct Plaintext<'a>(&'a mut [u8; MAX_PLAIN]);

    impl zeroize::Zeroize for Plaintext<'_> {
        fn zeroize(&mut self) {
            self.0.zeroize();
        }
    }

    fn seal(key: &Aes256Gcm, value: impl Serialize, aad: &[u8]) -> Option<Vec<u8>> {
        seal_in(key, value, aad, &mut [0; MAX_PLAIN])
    }

    fn seal_in(
        key: &Aes256Gcm,
        value: impl Serialize,
        aad: &[u8],
        storage: &mut [u8; MAX_PLAIN],
    ) -> Option<Vec<u8>> {
        let mut plain = zeroize::Zeroizing::new(Plaintext(storage));
        let mut nonce = [0; 12];
        getrandom::getrandom(&mut nonce).ok()?;
        let mut remaining = plain.0.as_mut_slice();
        serde_json::to_writer(&mut remaining, &value).ok()?;
        let len = MAX_PLAIN - remaining.len();
        let msg = &plain.0[..len];
        let ciphertext = key.encrypt((&nonce).into(), Payload { msg, aad }).ok()?;
        Some([nonce.as_slice(), &ciphertext].concat())
    }

    #[cfg(test)]
    #[test]
    fn bounded_authenticated_packet() {
        let secret = hex::encode(rand::random::<[u8; 32]>());
        let key = cipher(&secret).unwrap();
        let value = "a".repeat(LIMIT - 30); // nonce, tag and two JSON quotes
        let packet = seal(&key, &value, b"check").unwrap();
        assert_eq!(packet.len(), LIMIT);
        assert_eq!(open::<String>(&key, &packet, b"check"), Some(value.clone()));
        assert!(seal(&key, value + "a", b"check").is_none());
        assert!(open::<String>(&key, &packet[..11], b"check").is_none());
        assert!(cipher("bad").is_none());
    }

    fn open<T: serde::de::DeserializeOwned>(
        key: &Aes256Gcm,
        packet: &[u8],
        aad: &[u8],
    ) -> Option<T> {
        let (nonce, msg) = packet.split_at_checked(12)?;
        let plain = key.decrypt(nonce.into(), Payload { msg, aad }).ok()?;
        serde_json::from_slice(&plain).ok()
    }

    pub(crate) fn router(registry: Arc<ProviderRegistry>, home: PathBuf, secret: &str) -> Router {
        let key = cipher(secret).map(Arc::new);
        Router::new()
            .route(
                PATH,
                post(move |packet: Bytes| async move {
                    let key = key.as_deref().ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
                    let (principal_id, policy, session) =
                        open(key, &packet, PATH.as_bytes()).ok_or(StatusCode::FORBIDDEN)?;
                    let query = AccessQuery {
                        principal_id,
                        policy,
                        session,
                    };
                    let gate = local_gate(registry, home).await;
                    let decision = match gate.check_access(&query).await {
                        Ok(g) => Decision::Grant(g.holder_did, g.block, g.checked_at),
                        Err(e) => Decision::Deny(e),
                    };
                    seal(key, decision, &packet).ok_or(StatusCode::SERVICE_UNAVAILABLE)
                }),
            )
            .layer(DefaultBodyLimit::max(LIMIT))
    }

    impl Gateway {
        // A separate trusted profile root means the gateway owns the wallet.
        // Child paths can have aliases, so the child directory layout is irrelevant.
        pub(super) fn for_child(data_dir: &std::path::Path) -> Option<Self> {
            let home = crate::api::gateway::home_launch_auth_data_dir(data_dir);
            (home != data_dir).then_some(Self(home))
        }

        pub(super) async fn ask(
            &self,
            q: &AccessQuery,
            send: impl AsyncFnOnce(url::Url, Vec<u8>) -> Option<reqwest::Response>,
        ) -> Option<Result<AccessGrant, AccessDenial>> {
            let path = control::gateway_runtime_coord_path(&self.0);
            let bytes = tokio::task::spawn_blocking(move || {
                control::read_private_runtime_coord_bytes(&path)
            })
            .await
            .ok()??;
            let coords: control::RuntimeCoords = serde_json::from_slice(&bytes).ok()?;
            if !coords.is_gateway_runtime() || !control::pid_is_alive(coords.pid) {
                return None;
            }
            let base = crate::local_http::LoopbackHttpBaseUrl::parse(&coords.api_url).ok()?;
            let key = cipher(&coords.attach_secret)?;
            let request = seal(
                &key,
                (&q.principal_id, &q.policy, &q.session),
                PATH.as_bytes(),
            )?;
            let response = send(base.join(PATH).ok()?, request.clone()).await?;
            if response.status() != StatusCode::OK || response.content_length()? > LIMIT as u64 {
                return None;
            }
            Some(match open(&key, &response.bytes().await.ok()?, &request)? {
                Decision::Grant(holder_did, block, checked_at) => Ok(AccessGrant {
                    holder_did,
                    block,
                    checked_at,
                }),
                Decision::Deny(e) => Err(e),
            })
        }
    }

    pub(super) fn check_request(
        url: url::Url,
        request: Vec<u8>,
    ) -> Option<reqwest::RequestBuilder> {
        static CLIENT: std::sync::LazyLock<Option<reqwest::Client>> =
            std::sync::LazyLock::new(|| {
                crate::tls_provider::reqwest_client_builder()
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .ok()
            });
        // Resident and content launches wait 70s. Both lists and all wallet
        // reads share 60s, leaving 10s for other launch work and the reply.
        // A slow lookup returns Unavailable even if a later wallet would grant.
        Some(
            CLIENT
                .as_ref()?
                .post(url)
                .body(request)
                .timeout(CAPSULE_LAUNCH_TIMEOUT - Duration::from_secs(10)),
        )
    }

    async fn post_check(url: url::Url, request: Vec<u8>) -> Option<reqwest::Response> {
        check_request(url, request)?.send().await.ok()
    }

    #[cfg(test)]
    #[test]
    fn auditmed_seal_wipes_serialization_storage() {
        let key = cipher(&hex::encode(rand::random::<[u8; 32]>())).unwrap();
        let mut storage = [0xa5; MAX_PLAIN];
        let value = json!(["Ada: wallet 🪙", {"session":"fixture"}]);
        let packet = seal_in(&key, &value, b"check", &mut storage).unwrap();
        assert_eq!(open::<Value>(&key, &packet, b"check"), Some(value));
        assert!(storage.iter().all(|&byte| byte == 0));
    }

    #[cfg(test)]
    #[test]
    fn auditmed_seal_wipes_partial_write() {
        let key = cipher(&hex::encode(rand::random::<[u8; 32]>())).unwrap();
        let mut storage = [0xa5; MAX_PLAIN];
        // The closing JSON quote exceeds the packet limit by one byte.
        let value = "x".repeat(MAX_PLAIN - 1);
        assert!(seal_in(&key, value, b"check", &mut storage).is_none());
        assert!(storage.iter().all(|&byte| byte == 0));
    }

    #[cfg(test)]
    #[tokio::test(start_paused = true)]
    async fn auditmed_gateway_leaves_time_for_start() {
        let url = format!("http://[::1]:1234{PATH}").parse().unwrap();
        let request = check_request(url, vec![1]).unwrap().build().unwrap();
        assert!(request.timeout().unwrap() < &CAPSULE_LAUNCH_TIMEOUT);
        assert_eq!(request.timeout(), Some(&Duration::from_secs(60)));
        // Stall connection setup without opening a socket. Bound the test
        // at 61s of virtual time, one second beyond the request deadline.
        let stalled = tower::ServiceBuilder::new().map_future(|connect| async move {
            std::future::pending::<()>().await;
            connect.await
        });
        let client = crate::tls_provider::reqwest_client_builder()
            .no_proxy()
            .connector_layer(stalled.clone())
            .build()
            .unwrap();
        let start = tokio::time::Instant::now();
        let result = tokio::time::timeout(Duration::from_secs(61), client.execute(request)).await;
        assert!(result.unwrap().unwrap_err().is_timeout());
        assert_eq!(start.elapsed().as_secs(), 60);

        // Exercise the shared outer client too. A missing timeout must fail by 71s.
        let launch = crate::api::viewer_gateway::capsule_launch_client_builder()
            .no_proxy()
            .connector_layer(stalled)
            .build()
            .unwrap();
        let start = tokio::time::Instant::now();
        let send = launch.post("http://[::1]:1234/api/launch/open").send();
        let result = tokio::time::timeout(Duration::from_secs(71), send).await;
        assert!(result.unwrap().unwrap_err().is_timeout());
        assert_eq!(start.elapsed().as_secs(), CAPSULE_LAUNCH_TIMEOUT.as_secs());
    }

    #[cfg(test)]
    #[tokio::test]
    async fn auditmed_gateway_times_out_on_silent_loopback() {
        use tokio::{io::AsyncReadExt, net::TcpListener, time};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let home = tempfile::tempdir().unwrap();
        let coords = serde_json::from_value(json!({
            "pid":std::process::id(), "runtime_kind":"gateway",
            "api_url":format!("http://{}", listener.local_addr().unwrap()),
            "attach_secret":hex::encode(rand::random::<[u8; 32]>()),
        }))
        .unwrap();
        control::write_runtime_coords(&control::gateway_runtime_coord_path(home.path()), &coords)
            .unwrap();
        let gateway = Gateway(home.path().into());
        let query = super::tests::paid_query();
        let send = gateway.check_access(&query);
        tokio::pin!(send);
        // Wait up to 5 real seconds for the POST, then advance only Tokio time.
        let receive = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut method = [0; 5];
            socket.read_exact(&mut method).await.unwrap();
            assert_eq!(&method, b"POST ");
            socket
        };
        let _silent = tokio::select! {
            _ = &mut send => panic!("Request ended before the gateway received it"),
            socket = time::timeout(Duration::from_secs(5), receive) => socket.unwrap(),
        };
        time::pause();
        let start = time::Instant::now();
        // The 61s test deadline outlasts the 60s HTTP timeout.
        assert_eq!(
            time::timeout(Duration::from_secs(61), send).await.unwrap(),
            Err(Unavailable("Home could not answer the rights check".into()))
        );
        assert!(start.elapsed() >= Duration::from_secs(55));
    }

    #[async_trait]
    impl AccessGate for Gateway {
        async fn check_access(&self, q: &AccessQuery) -> Result<AccessGrant, AccessDenial> {
            self.ask(q, post_check).await.unwrap_or_else(|| {
                Err(Unavailable("Home could not answer the rights check".into()))
            })
        }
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
    const LEDGER: &str = "0x11111111111111111111111111111111111111ab";
    const ADDRESS: &str = "0x22222222222222222222222222222222222222aB";

    struct Pair {
        chains: Value,
        accounts: Value,
        answers: Value,
        list_delay_secs: Option<u64>,
        calls: AtomicUsize,
        lists: AtomicUsize,
    }

    fn pair() -> Pair {
        Pair {
            chains: json!([{"id":"base","kind":"evm_json_rpc","configured":true,"chain_id":8453,"rights_methods":[{"id":"has_access_by_content_id","configured":true}]}]),
            accounts: json!([{"principal_id":PERSON,"chain_namespace":"eip155:8453",
                "address":ADDRESS,"proof_type":"managed_evm","proof_binding_id":"proof:managed:1",
                "revoked_at":null,"label":"Ada: wallet 🪙"}]),
            answers: json!([true]),
            list_delay_secs: None,
            calls: AtomicUsize::new(0),
            lists: AtomicUsize::new(0),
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
            if let Some(delay) = self.list_delay_secs {
                let seconds = match q["op"].as_str().unwrap() {
                    "networks" | WALLET_BUS_OPERATION => delay,
                    _ => 19,
                };
                tokio::time::sleep(std::time::Duration::from_secs(seconds)).await;
            }
            let data = match q["op"].as_str().unwrap() {
                "networks" => json!({"networks":self.chains}),
                WALLET_BUS_OPERATION => {
                    self.lists.fetch_add(1, Ordering::SeqCst);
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
                    if self.answers[i] == "refused" {
                        return Ok(json!({"status":"error","code":"carrier_www_unavailable",
                            "message":"allow chain.example"}));
                    }
                    if self.answers[i].is_null() {
                        return Err(ProviderError::Provider("timeout".into()));
                    }
                    let mut reply = json!({"schema":"elastos.chain.protected-content-item-access/v1",
                        "request_id":q["request_id"],"network":"base","chain_id":8453,
                        "ledger":LEDGER,"wallet":q["wallet"].as_str().unwrap().to_ascii_lowercase(),"token_id":"0x2a",
                        "has_access":self.answers[i],"finalized_block_number":9001,"observed_at":1800000000});
                    if let Some(field) = self.answers[i].as_str() {
                        reply["has_access"] = json!(true);
                        match field {
                            "ledger_case" => reply["ledger"] = json!(LEDGER.replace("ab", "AB")),
                            "other_wallet" => reply["wallet"] = json!(LEDGER),
                            "other_ledger" => reply["ledger"] = json!(ADDRESS),
                            "other_token" => reply["token_id"] = json!("0x2b"),
                            "observed_at" => reply[field] = json!(0),
                            _ => reply[field] = json!(-1),
                        }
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
        let p = Arc::new(p);
        let reg = registered_pair(&p, providers).await;
        let manager = CapabilityManager::new(Arc::default(), Arc::default(), Arc::default());
        let pending = PendingRequestStore::new(manager.audit_log().clone());
        let home = dir.path().into();
        rt.set_provider_registry(reg, manager.into(), pending.into(), home)
            .await;
        let mut policy = paid_query().policy;
        let result = rt.check_capsule_access(PERSON, &policy, None).await;
        if matches!(result, Err(UnsupportedChain(_))) {
            assert_eq!(p.lists.load(Ordering::SeqCst), 0);
        }
        if let Ok(grant) = &result {
            assert_eq!(grant.holder_did, did);
            let missing = rt.check_capsule_access("unknown", &policy, None).await;
            let profile = Unavailable("the signed profile could not be read".into());
            assert_eq!(missing, Err(profile));
            policy.item_id = "42?".into();
            let bad = rt.check_capsule_access(PERSON, &policy, None).await;
            assert_eq!(bad, Err(Unavailable("the item number is invalid".into())));
        } else if !matches!(result, Err(OwnershipDenied))
            && ![Err(outage()), Err(not_allowed())].contains(&result)
        {
            assert_eq!(p.calls.load(Ordering::SeqCst), 0);
        }
        if result == Err(OwnershipDenied) {
            assert_eq!(
                p.calls.load(Ordering::SeqCst),
                p.answers.as_array().unwrap().len()
            );
        }
        result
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

    fn home_with_profile() -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt;
        let parent = tempfile::tempdir().unwrap();
        std::fs::set_permissions(parent.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        write_test_profile(parent.path(), PERSON, "Ada");
        parent
    }

    #[tokio::test]
    async fn managed_home_uses_parent_profile() {
        let parent = home_with_profile();
        let child = home_with_profile();
        let parent_did = load_runtime_custody_profile_did(parent.path(), PERSON).unwrap();
        let child_did = load_runtime_custody_profile_did(child.path(), PERSON).unwrap();
        assert_ne!(parent_did, child_did);
        let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(parent.path());
        let check_parent = async |p: Pair| {
            let home = managed::Gateway::for_child(child.path()).unwrap().0;
            let gate = local_gate(registered_pair(&Arc::new(p), BOTH).await, home).await;
            gate.check_access(&paid_query()).await
        };
        assert_eq!(check_parent(pair()).await, Ok(expected_grant(parent_did)));
        let empty = || Pair {
            accounts: json!([]),
            ..pair()
        };
        assert_eq!(check_parent(empty()).await, Err(NoVerifiedWallet));
        let _missing =
            crate::api::gateway::set_test_home_launch_auth_data_dir(&parent.path().join("missing"));
        assert_eq!(
            check_parent(empty()).await,
            Err(Unavailable("the signed profile could not be read".into()))
        );
    }

    pub(super) fn paid_query() -> AccessQuery {
        AccessQuery {
            principal_id: PERSON.into(),
            session: None,
            policy: AccessPolicy {
                chain: "base".into(),
                contract: LEDGER.into(),
                item_id: "42".into(),
            },
        }
    }

    #[tokio::test]
    async fn managed_home_alias_keeps_the_gateway_wallet() {
        let parent = home_with_profile();
        let home = parent.path();
        let child = crate::runtime_control::managed_home_child_data_dir(home);
        std::fs::create_dir_all(&child).unwrap();
        let alias = home.join("Home: alias 🏡");
        std::os::unix::fs::symlink(&child, &alias).unwrap();
        check_child(home, alias).await;
    }

    #[tokio::test]
    async fn managed_home_does_not_use_a_child_wallet() {
        let parent = home_with_profile();
        let home = parent.path();
        let child = crate::runtime_control::managed_home_child_data_dir(home);
        check_child(home, child).await;
    }

    async fn check_child(home: &std::path::Path, child: PathBuf) {
        let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(home);
        let providers = Arc::new(pair());
        let registry = registered_pair(&providers, BOTH).await;
        let gate = provider_access_gate(registry.clone(), child).await;
        let query = paid_query();
        assert_eq!(
            gate.check_access(&query).await,
            Err(Unavailable("Home could not answer the rights check".into()))
        );
        assert_eq!(providers.lists.load(Ordering::SeqCst), 0);
        assert_eq!(providers.calls.load(Ordering::SeqCst), 0);

        // The same providers would grant access if the child fell back to a local check.
        let local = local_gate(registry, home.into()).await;
        assert_eq!(local.check_access(&query).await.map(|g| g.block), Ok(9001));
    }

    async fn registered_pair(pair: &Arc<Pair>, names: &[&str]) -> Arc<ProviderRegistry> {
        let reg = Arc::new(ProviderRegistry::new());
        for name in names {
            reg.register_sub_provider(name, pair.clone()).await.unwrap();
        }
        reg
    }

    fn expected_grant(holder_did: String) -> AccessGrant {
        AccessGrant {
            holder_did,
            block: 9001,
            checked_at: 1800000000,
        }
    }

    #[tokio::test]
    async fn managed_home_checks_access_over_loopback_http() {
        use crate::api::gateway_local_control::start_gateway_local_control;

        let parent = home_with_profile();
        let home = parent.path();
        let holder_did = load_runtime_custody_profile_did(home, PERSON).unwrap();
        let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(home);
        let child = crate::runtime_control::managed_home_child_data_dir(home);
        let child_pair = Arc::new(pair());
        let child_registry = registered_pair(&child_pair, BOTH).await;
        let gateway_pair = Arc::new(pair());
        let registry = registered_pair(&gateway_pair, BOTH).await;
        let control = start_gateway_local_control(home, registry.clone())
            .await
            .unwrap();
        let gate = provider_access_gate(child_registry, child).await;
        let query = paid_query();
        let grant = gate.check_access(&query).await;
        registry.unregister_sub_provider("wallet").await.unwrap();
        let refusal = gate.check_access(&query).await;
        control.shutdown().await.unwrap();

        assert_eq!(grant, Ok(expected_grant(holder_did)));
        assert_eq!(refusal, Err(NotConfigured));
        assert_eq!(gateway_pair.lists.load(Ordering::SeqCst), 1);
        assert_eq!(gateway_pair.calls.load(Ordering::SeqCst), 1);
        assert_eq!(child_pair.lists.load(Ordering::SeqCst), 0);
        assert_eq!(child_pair.calls.load(Ordering::SeqCst), 0);
        assert!(!crate::runtime_control::gateway_runtime_coord_path(home).exists());
    }

    #[tokio::test]
    async fn managed_home_asks_the_live_gateway_and_binds_the_answer() {
        use crate::runtime_control as control;
        use axum::{
            body::{to_bytes, Body},
            http::{Request, Response, StatusCode},
        };
        use tower::ServiceExt;

        let parent = home_with_profile();
        let home = parent.path();
        let did = load_runtime_custody_profile_did(home, PERSON).unwrap();
        let secret = hex::encode(rand::random::<[u8; 32]>());
        let coord = control::gateway_runtime_coord_path(home);
        let mut coords: control::RuntimeCoords = serde_json::from_value(json!({
            "pid":std::process::id(), "runtime_kind":"gateway",
            "api_url":"http://[::1]:1234", "attach_secret":secret,
        }))
        .unwrap();
        control::write_runtime_coords(&coord, &coords).unwrap();
        let pair = Arc::new(pair());
        let registry = registered_pair(&pair, BOTH).await;
        let app = managed::router(registry.clone(), home.into(), &secret);
        let post = async |url: url::Url, body: Vec<u8>| {
            let request = Request::post(url.path()).body(Body::from(body)).unwrap();
            let (parts, body) = app.clone().oneshot(request).await.unwrap().into_parts();
            Some(reqwest::Response::from(Response::from_parts(
                parts,
                to_bytes(body, 4096).await.unwrap(),
            )))
        };
        let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(home);
        let gateway = managed::Gateway::for_child(&home.join("child")).unwrap();
        let q = AccessQuery {
            session: Some("test-session".into()),
            ..paid_query()
        };
        let mut reply = None;
        let oversized = AccessQuery {
            session: Some("x".repeat(4096)),
            ..q.clone()
        };
        assert!(gateway
            .ask(&oversized, async |_, _| panic!("oversized"))
            .await
            .is_none());
        let result = gateway
            .ask(&q, async |url: url::Url, body: Vec<u8>| {
                assert_eq!(
                    post(url.clone(), vec![0; 4097]).await.unwrap().status(),
                    StatusCode::PAYLOAD_TOO_LARGE
                );
                let mut corrupt = body.clone();
                corrupt[0] ^= 1;
                assert_eq!(
                    post(url.clone(), corrupt).await.unwrap().status(),
                    StatusCode::FORBIDDEN
                );
                assert_eq!(pair.lists.load(Ordering::SeqCst), 0);
                let response = post(url, body).await.unwrap();
                let bytes = response.bytes().await.unwrap();
                reply = Some(bytes.clone());
                Some(reqwest::Response::from(Response::new(bytes)))
            })
            .await;
        assert_eq!(result, Some(Ok(expected_grant(did))));
        let replay = reply.unwrap();
        let len = replay.len() as u64;
        let response = reqwest::Response::from(Response::new(replay));
        // The replay must reach authentication, past the response length check.
        assert_eq!(response.content_length(), Some(len));
        assert!(gateway.ask(&q, async |_, _| Some(response)).await.is_none());
        registry.unregister_sub_provider("wallet").await.unwrap();
        assert_eq!(gateway.ask(&q, post).await, Some(Err(NotConfigured)));
        let pid = std::process::id();
        for (kind, pid, url) in [
            ("operator", pid, "http://localhost"),
            ("gateway", 0, "http://localhost"),
            ("gateway", pid, "http://example.org"),
            ("gateway", pid, "http://localhost/?wrong"),
            ("gateway", pid, "http://localhost/#wrong"),
            ("gateway", pid, "http://localhost/checkAccess"),
            ("gateway", pid, "http://localhost/WALLETS"),
            ("gateway", pid, ""),
        ] {
            coords.runtime_kind = kind.into();
            coords.api_url = url.into();
            coords.pid = pid;
            control::write_runtime_coords(&coord, &coords).unwrap();
            assert!(gateway
                .ask(&q, async |_, _| panic!("invalid Home"))
                .await
                .is_none());
        }
        coords.api_url = "http://localhost".into();
        control::write_runtime_coords(&coord, &coords).unwrap();
        let moved = home.join("original");
        std::fs::rename(&coord, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &coord).unwrap();
        assert!(gateway
            .ask(&q, async |_, _| panic!("symlink"))
            .await
            .is_none());
    }

    #[tokio::test]
    async fn auditmed_rights_method_by_id() {
        let mut p = pair();
        let right = p.chains[0]["rights_methods"][0].clone();
        p.chains[0]["rights_methods"] = json!([{"id":"other","configured":false},right]);
        assert_eq!(check(p, BOTH).await.map(|g| g.block), Ok(9001));
    }

    #[tokio::test]
    async fn auditmed_unrelated_method_cannot_grant() {
        let right = pair().chains[0]["rights_methods"][0].clone();
        let other = json!({"id":"other","configured":true});
        let mut disabled = right.clone();
        disabled["configured"] = json!(false);
        let mut many = vec![other.clone(); 256];
        many[255] = right.clone();
        let mut p = pair();
        p.chains[0]["rights_methods"] = json!(many);
        assert_eq!(check(p, BOTH).await.map(|g| g.block), Ok(9001));
        many.push(other.clone());
        for methods in [
            json!([other]),
            json!([other, disabled]),
            json!([right, right]),
            json!([{"configured":true,"has_access_by_content_id":"id"}]),
            json!(many),
        ] {
            let mut p = pair();
            p.chains[0]["rights_methods"] = methods;
            assert_eq!(check(p, BOTH).await, Err(UnsupportedChain("base".into())));
        }
        let ids = "HAS_ACCESS_BY_CONTENT_ID|Has_access_by_content_id|has_access_by_content_ids|\
            hasAccessByContentId|has_access_by_content_id?|has_access_by_content_id#||.|..|::1";
        for id in ids.split('|') {
            let mut p = pair();
            p.chains[0]["rights_methods"][0]["id"] = json!(id);
            assert_eq!(check(p, BOTH).await, Err(UnsupportedChain("base".into())));
        }
    }

    #[tokio::test]
    async fn chain_without_rights_stops_before_wallet_lookup() {
        for methods in [
            json!([]),
            Value::Null,
            json!({}),
            json!([{"configured":false}]),
        ] {
            let mut p = pair();
            p.chains[0]["rights_methods"] = methods;
            assert_eq!(check(p, BOTH).await, Err(UnsupportedChain("base".into())));
        }
    }

    #[tokio::test]
    async fn ledger_case_preserves_the_grant() {
        let mut p = pair();
        p.answers = json!(["ledger_case"]);
        assert_eq!(check(p, BOTH).await.map(|g| g.block), Ok(9001));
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
        let changed = |field: &str, value: Value| {
            let mut row = base.clone();
            row[field] = value;
            json!([row])
        };
        for chains in [
            changed("kind", json!("bitcoin_rest")),
            changed("configured", json!(false)),
            changed("chain_id", json!(0)),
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
    async fn wallet_needs_explicit_active_state_and_an_exact_address() {
        let mut p = pair();
        p.accounts[0].as_object_mut().unwrap().remove("revoked_at");
        assert_eq!(check(p, BOTH).await, Err(NoVerifiedWallet));
        for address in [
            "",
            ".",
            "..",
            "::1",
            "walletAddresses",
            "WALLETS",
            "Wallet",
            &format!("{ADDRESS}?"),
            &format!("{ADDRESS}#"),
            &format!(" {ADDRESS}"),
        ] {
            let mut p = pair();
            p.accounts[0]["address"] = json!(address);
            assert_eq!(check(p, BOTH).await, Err(NoVerifiedWallet));
        }
        let mut p = pair();
        p.accounts[0].as_object_mut().unwrap().remove("address");
        p.accounts[0][ADDRESS] = json!("address");
        assert_eq!(check(p, BOTH).await, Err(NoVerifiedWallet));
    }

    #[tokio::test]
    async fn wallets_are_verified_active_and_scoped() {
        let mut p = pair();
        p.accounts[0]["chain_namespace"] = json!("eip155:1");
        p.accounts[0]["metadata"] =
            json!({"wallets":{"Wallet":{"label":"Ada: wallet 🪙","sha256":"ab".repeat(32)}}});
        assert!(check(p, BOTH).await.is_ok());
        let mut contract = pair();
        contract.accounts[0]["proof_type"] = json!("siwe_erc1271");
        assert!(check(contract, BOTH).await.is_ok());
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

    #[tokio::test(start_paused = true)]
    async fn auditmed_gateway_allows_later_wallet_grant() {
        // Two 9s lists and two 19s ownership reads fit within 60s.
        later_wallet(9, false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn auditmed_gateway_stops_waiting_for_a_late_grant() {
        // Two 29s lists and two 19s reads need 96s, beyond launch.
        later_wallet(29, true).await;
    }

    async fn later_wallet(list_delay_secs: u64, late: bool) {
        use tokio::time::{timeout, Duration, Instant};

        let home = home_with_profile();
        let did = load_runtime_custody_profile_did(home.path(), PERSON).unwrap();
        let mut providers = wallets(2);
        providers.list_delay_secs = Some(list_delay_secs);
        providers.answers = json!([false, true]);
        let pair = Arc::new(providers);
        let registry = registered_pair(&pair, BOTH).await;
        let gate = local_gate(registry, home.path().into()).await;
        let url = "http://[::1]:1234/api/home/check-access".parse().unwrap();
        let request = managed::check_request(url, vec![])
            .unwrap()
            .build()
            .unwrap();
        // Run the gateway's local check under the actual child request deadline.
        let start = Instant::now();
        let query = paid_query();
        let check = gate.check_access(&query);
        tokio::pin!(check);
        let result = timeout(*request.timeout().unwrap(), &mut check).await;
        let grant = if late {
            assert!(result.is_err());
            assert_eq!(start.elapsed().as_secs(), 60);
            // Finish the local check separately to prove the late grant was real.
            timeout(Duration::from_secs(40), check).await.unwrap()
        } else {
            result.unwrap()
        };
        assert_eq!(grant, Ok(expected_grant(did)));
        assert_eq!(pair.lists.load(Ordering::SeqCst), 1);
        assert_eq!(pair.calls.load(Ordering::SeqCst), 2);
        assert!(start.elapsed() >= Duration::from_secs(if late { 96 } else { 56 }));
    }

    #[tokio::test]
    async fn wallet_fallback_and_outage() {
        for (answers, expected) in [
            (json!([false, true]), Ok(9001)),
            (json!([null, true]), Ok(9001)),
            (json!([false, false]), Err(OwnershipDenied)),
            (json!([null, false]), Err(outage())),
            (json!([false, null]), Err(outage())),
            // A refusal by the owner's web access list names the address.
            (json!([false, "refused"]), Err(not_allowed())),
        ] {
            let mut p = pair();
            p.answers = answers;
            p.accounts = json!([p.accounts[0], p.accounts[0]]);
            p.accounts[1]["address"] = json!(LEDGER);
            assert_eq!(check(p, BOTH).await.map(|g| g.block), expected);
        }
    }

    /// What the owner's web access list answers for an address not on it.
    fn not_allowed() -> AccessDenial {
        Unavailable("allow chain.example".into())
    }

    fn outage() -> AccessDenial {
        Unavailable("the chain could not confirm ownership".into())
    }

    #[tokio::test]
    async fn rejects_unbound_chain_replies() {
        let fields = "schema request_id network chain_id ledger wallet token_id \
            finalized_block_number observed_at has_access other_wallet other_ledger other_token";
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

    fn wallets(count: usize) -> Pair {
        let mut p = pair();
        p.accounts = Value::Array(
            (0..count)
                .map(|i| {
                    let mut row = p.accounts[0].clone();
                    row["address"] = json!(format!("0xab{i:038x}"));
                    row
                })
                .collect(),
        );
        p
    }

    #[tokio::test]
    async fn distinct_wallet_limit_ignores_cross_chain_duplicates() {
        for count in [1, 9, 16] {
            let mut p = wallets(count);
            let mut duplicates = p.accounts.clone();
            for row in duplicates.as_array_mut().unwrap() {
                row["chain_namespace"] = json!("eip155:20");
                row["address"] = json!(row["address"].as_str().unwrap().replace("ab", "Ab"));
            }
            p.accounts
                .as_array_mut()
                .unwrap()
                .extend(duplicates.as_array().unwrap().iter().cloned());
            p.answers = json!(vec![false; count]);
            assert_eq!(check(p, BOTH).await, Err(OwnershipDenied));
        }
    }

    #[tokio::test]
    async fn wallet_limit_precedes_item_reads() {
        let mut p = wallets(16);
        p.answers = json!(vec![false; 16]);
        assert_eq!(check(p, BOTH).await, Err(OwnershipDenied));
        let p = wallets(17);
        let limit = Unavailable("over 16 eligible wallets".into());
        assert_eq!(check(p, BOTH).await, Err(limit));
    }
}
