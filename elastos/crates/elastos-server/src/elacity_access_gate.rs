//! Home rights adapter. The Runtime supplies the principal, never a guest-selected wallet.
use crate::access_gate::{AccessDenial, AccessGate, AccessGrant, AccessQuery, DenyAllAccessGate};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use crate::paid_witness::{self, Kept, Question, WitnessAsk, WitnessYes};
use crate::protected_content_runtime::load_runtime_custody_profile_did;
use async_trait::async_trait;
use elastos_common::AccessPolicy;
use elastos_runtime::provider::{ProviderInvocation, ProviderRegistry, ProviderTransfer};
use elastos_wallet_contract::{
    WalletProviderOperationV2 as Operation, WalletProviderOperationV2::ListAccounts, *,
};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use AccessDenial::*;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use Operation::ListApprovals;

/// A Runtime keeps it, so it does not keep Home's providers.
struct ElacityAccessGate {
    registry: Weak<ProviderRegistry>,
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
    let home = data_dir.clone();
    let chains: Arc<dyn AccessGate> =
        if ready.iter().any(|s| s == "wallet") && ready.iter().any(|s| s == "chain") {
            let registry = Arc::downgrade(&registry);
            Arc::new(ElacityAccessGate { registry, data_dir })
        } else {
            Arc::new(DenyAllAccessGate)
        };
    crate::owned_copies::gate(chains, home)
}

pub(crate) fn decimal_uint256_to_hex_quantity(id: &str) -> Option<String> {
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
    async fn wallet(&self, query: &AccessQuery, operation: Operation) -> Option<Value> {
        let now = crate::auth::now_ts();
        let id = format!("wallet-request:{:032x}", rand::random::<u128>());
        let person = &query.principal_id;
        let session = query.session.as_ref().unwrap_or(&id);
        let ctx = VerifiedWalletInvocationContext::new(person, session, None, &id, "runtime", &id)
            .ok()?;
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
        let registry = self.registry.upgrade()?;
        let data = success(registry.invoke_provider(call).await.ok()?)?;
        let answer: WalletProviderResponseV2 = serde_json::from_value(data).ok()?;
        answer.validate_for_request(&request).ok()?;
        match answer.result {
            WalletResultV2::Ok { data } => Some(data),
            _ => None,
        }
    }

    /// The person's wallets that can hold an item on this chain, at most 16.
    /// One EOA can have a row per chain. The first eligible spelling and order
    /// stay. The set holds at most 17 validated 42-byte addresses.
    async fn wallets(
        &self,
        q: &AccessQuery,
        chain_id: u64,
    ) -> Result<Vec<(String, Value)>, AccessDenial> {
        let target = format!("eip155:{chain_id}");
        let operation = ListAccounts {
            include_revoked: false,
        };
        let accounts = self.wallet(q, operation).await;
        let rows = list(&accounts, "accounts", "the wallet list could not be read")?;
        let mut seen = std::collections::HashSet::new();
        let wallets = rows
            .iter()
            .filter_map(|row| Some((wallet(row, &q.principal_id, &target)?, row)))
            .filter(|(address, _)| seen.insert(address.to_ascii_lowercase()))
            .map(|(address, row)| (address.to_string(), row.clone()))
            .take(17)
            .collect::<Vec<_>>();
        if wallets.is_empty() {
            return Err(NoVerifiedWallet);
        }
        if wallets.len() > 16 {
            return Err(Unavailable("over 16 eligible wallets".into()));
        }
        Ok(wallets)
    }

    /// The number of the one chain with this name that answers for items.
    async fn chain_id(&self, p: &AccessPolicy) -> Result<u64, AccessDenial> {
        let chains = self.chain(&json!({"op":"networks"})).await;
        let rows = list(&chains, "networks", "the chain list could not be read")?;
        let mut found = rows.iter().filter(|r| r["id"] == p.chain);
        found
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
            .ok_or_else(|| UnsupportedChain(p.chain.clone()))
    }

    /// The first of the person's wallets that holds the item, with its row, the
    /// block and the second of the look. When it has to sign, a wallet that is a
    /// contract is passed over: others could not check its signature without
    /// asking that contract.
    async fn holding(
        &self,
        q: &AccessQuery,
        signs: bool,
    ) -> Result<(String, Value, u64, u64), AccessDenial> {
        let p = &q.policy;
        let token = token_of(p)?;
        let chain_id = self.chain_id(p).await?;
        let mut denial = OwnershipDenied;
        for (address, row) in self.wallets(q, chain_id).await? {
            match self.ownership(p, chain_id, &token, &address).await {
                Ok((true, ..)) if signs && row["proof_type"] == "siwe_erc1271" => {
                    // A look that failed stays unknown: that wallet may do.
                    if denial == OwnershipDenied {
                        denial = ContractWallet;
                    }
                }
                Ok((true, block, checked_at)) => return Ok((address, row, block, checked_at)),
                Ok((false, ..)) => {}
                Err(unavailable) => denial = unavailable,
            }
        }
        Err(denial)
    }

    async fn chain(&self, request: &Value) -> Option<Value> {
        let registry = self.registry.upgrade()?;
        success(registry.send_raw("chain", request).await.ok()?)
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
        let registry = self.registry.upgrade().ok_or_else(unconfirmed)?;
        let reply = registry.send_raw("chain", &request).await;
        let reply = reply.map_err(|_| unconfirmed())?;
        if reply["code"] == "carrier_www_unavailable" {
            // The owner must allow an address first; the refusal names it.
            let text = reply["message"].as_str().map(str::to_owned);
            return Err(text.map_or_else(unconfirmed, WebAccess));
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
        // Read at every check, so the owner's switch counts at once. Without a
        // word of theirs the chains that this Home knows decide below.
        match crate::paid_apps::paid_apps_word(&self.data_dir) {
            Ok(Some(false)) => return Err(NotConfigured),
            Ok(_) => {}
            Err(_) => return Err(Unavailable("Home's settings could not be read".into())),
        }
        token_of(&q.policy)?;
        let home = self.data_dir.clone();
        let person = q.principal_id.clone();
        let profile = move || load_runtime_custody_profile_did(&home, &person);
        let Ok(Ok(holder_did)) = tokio::task::spawn_blocking(profile).await else {
            return Err(Unavailable("the signed profile could not be read".into()));
        };
        let (_, _, block, checked_at) = self.holding(q, false).await?;
        Ok(AccessGrant {
            holder_did,
            block,
            checked_at,
            copy: None,
        })
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn ask_witnesses(
        &self,
        q: &AccessQuery,
        ask: Option<&WitnessAsk>,
    ) -> Result<Vec<WitnessYes>, AccessDenial> {
        let unreadable = || Unavailable("the yes of the wallet could not be read".into());
        let (home, item) = (&self.data_dir, q.policy.canonical_item_id());
        let key = elastos_identity::existing_runtime_signer(home).map_err(|_| unreadable())?;
        let now = crate::auth::now_ts();
        let read = || paid_witness::kept(home, &q.principal_id, &item).map_err(|_| unreadable());
        if let Some(ask) = ask {
            // The app runs, so Home had the yes when it started. It may have
            // ended since, and then the next start asks the wallet again.
            let yes = read()?.and_then(|kept| kept.yes(&kept.address, key.did(), now));
            let session = q.session.as_deref().unwrap_or_default();
            let question = Question::sign(home, &q.policy, ask, session, yes.ok_or(WalletYes)?)
                .ok_or_else(unreadable)?;
            let list = crate::chain_web_access::owner_home(home);
            return paid_witness::ask(&list, &q.policy, &question).await;
        }
        let (address, row, ..) = self.holding(q, true).await?;
        let _one = paid_witness::RECORDS.lock().await;
        let before = read()?;
        let mut kept = match before.clone() {
            Some(kept) if kept.address == address && kept.home == key.did() => kept,
            _ => wanted(q, &item, address.clone(), &row, key.did()).ok_or_else(unreadable)?,
        };
        if kept.yes(&address, key.did(), now).is_some() {
            return Ok(Vec::new());
        }
        if kept.signature.is_some() {
            // It is over. Another one is asked for.
            (kept.signature, kept.request) = (None, None);
        } else if let Some(request) = kept.request.clone() {
            kept.signature = self.signed(q, &request).await?;
            if kept.signature.is_some() && kept.yes(&address, key.did(), now).is_none() {
                (kept.signature, kept.request) = (None, None);
            }
        }
        if before.as_ref() != Some(&kept) {
            paid_witness::keep(home, &kept).map_err(|_| unreadable())?;
        }
        let given = kept.yes(&address, key.did(), now);
        given.map(|_| Vec::new()).ok_or(WalletYes)
    }
}

/// The record of a yes that nobody asked the wallet for yet.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn wanted(q: &AccessQuery, item: &str, address: String, row: &Value, home: &str) -> Option<Kept> {
    Some(Kept {
        person: q.principal_id.clone(),
        item: item.into(),
        address,
        account_id: row["account_id"].as_str()?.into(),
        chain_namespace: row["chain_namespace"].as_str()?.into(),
        witness: q.policy.witnesses.first()?.address.clone(),
        home: home.into(),
        until: 0,
        request: None,
        signature: None,
    })
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl ElacityAccessGate {
    /// The signature that Wallet has for this request, when the person gave it.
    async fn signed(&self, q: &AccessQuery, request: &str) -> Result<Option<String>, AccessDenial> {
        let operation = ListApprovals {
            include_resolved: true,
        };
        let data = self.wallet(q, operation).await;
        let rows = data
            .as_ref()
            .and_then(|it| it["approval_requests"].as_array());
        let rows =
            rows.ok_or_else(|| Unavailable("Wallet did not say whether it has the yes".into()))?;
        let row = rows.iter().find(|row| row["request_id"] == request);
        let row = row.filter(|row| row["status"] == "completed");
        let signature = row.and_then(|row| row["signed_result"]["signature"].as_str());
        Ok(signature.map(str::to_owned))
    }

    /// This Home as a witness: it looks at its own chain for somebody else.
    async fn look(
        &self,
        item: &AccessPolicy,
        wallet: &str,
    ) -> Result<(bool, u64, u64), AccessDenial> {
        let chain_id = self.chain_id(item).await?;
        self.ownership(item, chain_id, &token_of(item)?, wallet)
            .await
    }
}

/// The answer of this Home to another one's question, when its owner made it a
/// witness. `None` when it is none.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) async fn answer_as_witness(
    registry: &Arc<ProviderRegistry>,
    data_dir: PathBuf,
    question: Question,
) -> Option<Result<paid_witness::WitnessSaid, paid_witness::No>> {
    if !paid_witness::enabled(&data_dir) {
        return None;
    }
    let gate = ElacityAccessGate {
        registry: Arc::downgrade(registry),
        data_dir,
    };
    let now = crate::auth::now_ts();
    let look = |item, wallet: String| {
        let gate = &gate;
        async move { gate.look(&item, &wallet).await }
    };
    Some(paid_witness::answer(&gate.data_dir, question, now, look).await)
}

fn token_of(p: &AccessPolicy) -> Result<String, AccessDenial> {
    decimal_uint256_to_hex_quantity(&p.item_id)
        .ok_or_else(|| Unavailable("the item number is invalid".into()))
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
    use crate::runtime_control as control;
    use aes_gcm::{
        aead::{Aead, Payload},
        Aes256Gcm, KeyInit,
    };
    use axum::{body::Bytes, extract::DefaultBodyLimit, http::StatusCode, routing::post, Router};
    use serde::{Deserialize, Serialize};
    #[cfg(test)]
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
        NoCopy,
        WebAccess(String),
        WalletYes,
        ContractWallet,
        Unavailable(String),
    }

    /// What the second process wants to know, beside who, what and where.
    #[derive(Serialize, Deserialize)]
    enum Step {
        Check,
        /// Whether the witnesses of the app can be asked.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        Ready,
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        Witnesses(WitnessAsk),
    }

    #[derive(Serialize, Deserialize)]
    enum Decision {
        /// The holder, the block, the time of the check, and the numbered copy.
        Grant(String, u64, u64, Option<String>),
        Deny(#[serde(with = "Refusal")] AccessDenial),
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        Witnesses(Vec<WitnessYes>),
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
                    let (principal_id, policy, session, step) =
                        open(key, &packet, PATH.as_bytes()).ok_or(StatusCode::FORBIDDEN)?;
                    let query = AccessQuery {
                        principal_id,
                        policy,
                        session,
                    };
                    let gate = local_gate(registry.clone(), home).await;
                    let decision = match step {
                        Step::Check => gate.check_access(&query).await.map(|g| {
                            let copy = g.copy.map(|copy| copy.to_string());
                            Decision::Grant(g.holder_did, g.block, g.checked_at, copy)
                        }),
                        #[cfg(any(target_os = "macos", target_os = "linux"))]
                        Step::Ready => gate
                            .ask_witnesses(&query, None)
                            .await
                            .map(Decision::Witnesses),
                        #[cfg(any(target_os = "macos", target_os = "linux"))]
                        Step::Witnesses(ask) => gate
                            .ask_witnesses(&query, Some(&ask))
                            .await
                            .map(Decision::Witnesses),
                    };
                    let decision = decision.unwrap_or_else(Decision::Deny);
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
            Some(match self.decide(q, Step::Check, send).await? {
                Decision::Grant(holder_did, block, checked_at, copy) => Ok(AccessGrant {
                    holder_did,
                    block,
                    checked_at,
                    copy: match copy {
                        Some(copy) => Some(copy.parse().ok()?),
                        None => None,
                    },
                }),
                Decision::Deny(e) => Err(e),
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                Decision::Witnesses(_) => return None,
            })
        }

        async fn decide(
            &self,
            q: &AccessQuery,
            step: Step,
            send: impl AsyncFnOnce(url::Url, Vec<u8>) -> Option<reqwest::Response>,
        ) -> Option<Decision> {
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
                (&q.principal_id, &q.policy, &q.session, step),
                PATH.as_bytes(),
            )?;
            let response = send(base.join(PATH).ok()?, request.clone()).await?;
            if response.status() != StatusCode::OK || response.content_length()? > LIMIT as u64 {
                return None;
            }
            open(&key, &response.bytes().await.ok()?, &request)
        }
    }

    pub(super) fn check_request(
        url: url::Url,
        request: Vec<u8>,
    ) -> Option<reqwest::RequestBuilder> {
        static CLIENT: std::sync::LazyLock<Option<reqwest::Client>> =
            std::sync::LazyLock::new(|| {
                crate::tls_provider::reqwest_loopback_client_builder()
                    .build()
                    .ok()
            });
        // `InstalledGate::check` ends the whole check: both lists and all
        // wallet reads share the launch's budget.
        Some(CLIENT.as_ref()?.post(url).body(request))
    }

    fn no_answer() -> AccessDenial {
        Unavailable(say!("server.home_could_not_answer_the_rights_check").into())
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
        let gate = crate::access_gate::InstalledGate::default();
        gate.set(std::sync::Arc::new(Gateway(home.path().into())))
            .await;
        let query = super::tests::paid_query();
        let send = gate.check(&query);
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
        // No step ends sooner than the launch does. 5s were for the receipt.
        let limit = crate::api::gateway::HOME_LAUNCH_LIMIT;
        assert_eq!(
            time::timeout(limit + Duration::from_secs(1), send)
                .await
                .unwrap(),
            Err(Unavailable("it took too long".into()))
        );
        assert!(start.elapsed() >= limit - Duration::from_secs(5));
    }

    #[async_trait]
    impl AccessGate for Gateway {
        async fn check_access(&self, q: &AccessQuery) -> Result<AccessGrant, AccessDenial> {
            let answer = self.ask(q, post_check).await;
            answer.unwrap_or_else(|| Err(no_answer()))
        }

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        async fn ask_witnesses(
            &self,
            q: &AccessQuery,
            ask: Option<&WitnessAsk>,
        ) -> Result<Vec<WitnessYes>, AccessDenial> {
            let step = ask.map_or(Step::Ready, |ask| Step::Witnesses(ask.clone()));
            match self.decide(q, step, post_check).await {
                Some(Decision::Witnesses(yes)) => Ok(yes),
                Some(Decision::Deny(e)) => Err(e),
                _ => Err(no_answer()),
            }
        }
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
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
        rt.set_provider_registry(reg.clone(), manager.into(), pending.into(), home)
            .await;
        let mut query = paid_query();
        let result = rt.access_gate.check(&query).await;
        if matches!(result, Err(UnsupportedChain(_))) {
            assert_eq!(p.lists.load(Ordering::SeqCst), 0);
        }
        if let Ok(grant) = &result {
            assert_eq!(grant.holder_did, did);
            query.principal_id = "unknown".into();
            let missing = rt.access_gate.check(&query).await;
            let profile = Unavailable("the signed profile could not be read".into());
            assert_eq!(missing, Err(profile));
            query.principal_id = PERSON.into();
            query.policy.item_id = "42?".into();
            let bad = rt.access_gate.check(&query).await;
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

    /// Whose yes the witnesses of an app get. An ordinary wallet that holds the
    /// item gives it, wherever it stands in the list. A look that failed is no
    /// answer about any wallet.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_contract_wallet_is_named_and_does_not_hide_an_ordinary_one() {
        let home = home_with_profile();
        elastos_identity::load_or_create_did(home.path()).unwrap();
        let mut ordinary = pair().accounts[0].clone();
        ordinary["account_id"] = json!("account:1");
        let mut contract = ordinary.clone();
        contract["proof_type"] = json!("siwe_erc1271");
        contract["address"] = json!(LEDGER);
        let mut query = paid_query();
        query.policy.witnesses = vec![elastos_common::access_witness::AccessWitness {
            key: "did:key:one".into(),
            address: "https://one.example".into(),
        }];
        for (accounts, answers, expected) in [
            (json!([contract]), json!([true]), ContractWallet),
            (json!([contract]), json!([false]), OwnershipDenied),
            (
                json!([contract, ordinary]),
                json!([true, false]),
                ContractWallet,
            ),
            (json!([contract, ordinary]), json!([true, null]), outage()),
            (json!([ordinary, contract]), json!([null, true]), outage()),
            (json!([contract, ordinary]), json!([true, true]), WalletYes),
        ] {
            let case = format!("{accounts} {answers}");
            let p = Pair {
                accounts,
                answers,
                ..pair()
            };
            let registry = registered_pair(&Arc::new(p), BOTH).await;
            let gate = local_gate(registry.clone(), home.path().into()).await;
            let answer = gate.ask_witnesses(&query, None).await;
            assert_eq!(answer, Err(expected), "{case}");
        }
        let item = query.policy.canonical_item_id();
        let kept = paid_witness::kept(home.path(), PERSON, &item).unwrap();
        assert_eq!(kept.unwrap().address, ADDRESS);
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
            let registry = registered_pair(&Arc::new(p), BOTH).await;
            let gate = local_gate(registry.clone(), home).await;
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
                witnesses: Vec::new(),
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
        let local = local_gate(registry.clone(), home.into()).await;
        assert_eq!(local.check_access(&query).await.map(|g| g.block), Ok(9001));
    }

    /// The Runtime of an agent that did not end, or that a late request still
    /// started, stays on record after the stop. Home ends all the same: neither
    /// the Runtime, nor its apps' calls, nor its check of a paid app keeps the
    /// providers.
    #[tokio::test]
    async fn a_runtime_with_apps_does_not_keep_the_providers() {
        use elastos_compute::providers::ComponentProvider;
        let home = home_with_profile();
        let storage = elastos_storage::providers::LocalFSProvider::new(home.path().join("s"));
        let rt = crate::runtime::Runtime::with_providers_and_component(
            Arc::new(storage.await.unwrap()),
            Vec::new(),
            Some(Arc::new(ComponentProvider::new())),
        );
        let registry = registered_pair(&Arc::new(pair()), BOTH).await;
        let manager = CapabilityManager::new(Arc::default(), Arc::default(), Arc::default());
        let pending = PendingRequestStore::new(manager.audit_log().clone());
        let data = home.path().into();
        rt.set_provider_registry(registry.clone(), manager.into(), pending.into(), data)
            .await;
        assert!(rt.access_gate.check(&paid_query()).await.is_ok());
        let kept = Arc::downgrade(&registry);
        drop(registry);
        assert_eq!(kept.strong_count(), 0);
        assert!(rt.access_gate.check(&paid_query()).await.is_err());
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
            copy: None,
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
        let gate = provider_access_gate(child_registry.clone(), child).await;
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
        // Two 29s lists and two 19s ownership reads take 96s of the launch.
        assert_eq!(later_wallet(29).await, (true, 96));
    }

    #[tokio::test(start_paused = true)]
    async fn auditmed_gateway_stops_waiting_for_a_late_grant() {
        // Two 135s lists and two 19s reads need 308s, beyond any launch.
        assert_eq!(later_wallet(135).await, (false, 300));
    }

    /// Whether the second of two wallets opened the app, and after how long.
    async fn later_wallet(list_delay_secs: u64) -> (bool, u64) {
        let home = home_with_profile();
        let did = load_runtime_custody_profile_did(home.path(), PERSON).unwrap();
        let mut providers = wallets(2);
        providers.list_delay_secs = Some(list_delay_secs);
        providers.answers = json!([false, true]);
        let pair = Arc::new(providers);
        let registry = registered_pair(&pair, BOTH).await;
        let gate = crate::access_gate::InstalledGate::default();
        gate.set(local_gate(registry.clone(), home.path().into()).await)
            .await;
        let start = tokio::time::Instant::now();
        let answer = gate.check(&paid_query()).await;
        let opened = answer.is_ok();
        match answer {
            Ok(grant) => assert_eq!(grant, expected_grant(did)),
            Err(why) => assert_eq!(why, Unavailable("it took too long".into())),
        }
        assert_eq!(pair.lists.load(Ordering::SeqCst), 1);
        // The second wallet's answer is the one that opens the app or is late.
        let answered = if opened { 2 } else { 1 };
        assert_eq!(pair.calls.load(Ordering::SeqCst), answered);
        (opened, start.elapsed().as_secs())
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
        WebAccess("allow chain.example".into())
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

    /// A stand-in for the chain and Wallet of a Home, for the tests that open a
    /// real paid app.
    pub(crate) mod world {
        use super::*;
        use elastos_runtime::provider::{
            Provider, ProviderError, ResourceRequest, ResourceResponse,
        };
        use std::collections::BTreeSet;
        use std::sync::Mutex;

        /// The chain and the wallet of one Home. The wallet is the real signature of a
        /// key made for the test. Two Homes share a chain when they share `holders`.
        pub(crate) struct World {
            pub(crate) holders: Arc<Mutex<BTreeSet<String>>>,
            pub(crate) person: &'static str,
            pub(crate) wallet: String,
            /// The answer of Wallet to the request with this number.
            pub(crate) given: Mutex<Option<(String, String)>>,
        }

        #[async_trait::async_trait]
        impl Provider for World {
            fn name(&self) -> &'static str {
                "test-world"
            }

            fn schemes(&self) -> Vec<&'static str> {
                vec![]
            }

            async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
                unreachable!()
            }

            async fn send_raw(&self, asked: &Value) -> Result<Value, ProviderError> {
                let data = match asked["op"].as_str().unwrap() {
                    "networks" => json!({"networks": [{"id": "local-test", "kind": "evm_json_rpc",
                    "configured": true, "chain_id": 31337,
                    "rights_methods": [{"id": "has_access_by_content_id", "configured": true}]}]}),
                    WALLET_BUS_OPERATION => {
                        let request: WalletProviderRequestV2 =
                            serde_json::from_value(asked["request"].clone()).unwrap();
                        let data = match &request.operation {
                            Operation::ListAccounts { .. } => json!({"accounts": [{
                            "principal_id": self.person, "chain_namespace": "eip155:31337",
                            "address": self.wallet, "account_id": "account:1",
                            "proof_type": "managed_evm", "proof_binding_id": "proof:1",
                            "revoked_at": null}]}),
                            Operation::ListApprovals { .. } => {
                                let given = self.given.lock().unwrap().clone();
                                let rows = given.map(|(request, signature)| {
                                    json!({"request_id": request, "status": "completed",
                                    "signed_result": {"signature": signature}})
                                });
                                json!({"approval_requests": Vec::from_iter(rows)})
                            }
                            other => panic!("{other:?}"),
                        };
                        let result = WalletResultV2::Ok { data };
                        json!(WalletProviderResponseV2::for_request(&request, result))
                    }
                    "resolve_protected_content_item_access" => {
                        let wallet = asked["wallet"].as_str().unwrap().to_ascii_lowercase();
                        let held = self.holders.lock().unwrap().contains(&wallet);
                        json!({"schema": "elastos.chain.protected-content-item-access/v1",
                        "request_id": asked["request_id"], "network": "local-test",
                        "chain_id": 31337, "ledger": asked["ledger"], "wallet": wallet,
                        "token_id": asked["token_id"], "has_access": held,
                        "finalized_block_number": 9001, "observed_at": crate::auth::now_ts()})
                    }
                    other => panic!("{other}"),
                };
                Ok(json!({"status": "ok", "data": data}))
            }
        }

        pub(crate) async fn registry_of(world: Arc<World>) -> Arc<ProviderRegistry> {
            let registry = Arc::new(ProviderRegistry::new());
            for name in ["wallet", "chain"] {
                let provider = world.clone();
                registry
                    .register_sub_provider(name, provider)
                    .await
                    .unwrap();
            }
            registry
        }
    }
}
