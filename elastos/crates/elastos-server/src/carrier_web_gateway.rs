//! Signed provider messages over a single, explicitly mapped HTTPS origin.
use super::*;
use crate::crypto::{self, encode_signing_key_did};
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::SigningKey;
use reqwest::StatusCode;
use serde_json::{json, Value};
use web_gateway_policy::{build_pinned_gateway_client, AllowlistEntry};

const REQUEST: &str = "elastos.carrier.web-gateway.request/v1";
const RESPONSE: &str = "elastos.carrier.web-gateway.response/v1";
const TTL: u64 = 60;
// Room for base64 and signed metadata around one peer line.
const WIRE: usize = 2 * CARRIER_PEER_REQUEST_MAX_BYTES as usize;

fn now() -> Result<u64> {
    Ok(std::time::UNIX_EPOCH.elapsed()?.as_secs())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    sender_did: String,
    target_did: String,
    nonce: [u8; 16],
    issued_at: u64,
    expires_at: u64,
    service: String,
    op: String,
    body: String,
}

impl Payload {
    fn sign(&self, key: &SigningKey, domain: &str) -> Result<Vec<u8>> {
        let payload = serde_json::to_value(self)?;
        let (signature, signer_did) =
            crypto::domain_separated_sign(key, domain, &serde_json::to_vec(&payload)?);
        let signed = json!({"payload":payload,"signature":signature,"signer_did":signer_did});
        let bytes = serde_json::to_vec(&signed)?;
        anyhow::ensure!(bytes.len() <= WIRE, "Message too large");
        Ok(bytes)
    }

    fn verify(bytes: &[u8], domain: &str, sender: &str, target: &str) -> Result<Self> {
        anyhow::ensure!(bytes.len() <= WIRE, "Message too large");
        let (mut envelope, _) =
            crypto::verify_signed_json_envelope_against_dids(bytes, domain, &[sender.into()])?;
        let p: Self = serde_json::from_value(envelope["payload"].take())?;
        anyhow::ensure!(
            p.sender_did == sender && p.target_did == target,
            "Wrong message identity"
        );
        let time = now()?;
        anyhow::ensure!(
            p.issued_at <= time && time < p.expires_at && p.expires_at - p.issued_at <= TTL,
            "Invalid message lifetime"
        );
        Ok(p)
    }

    async fn answer(&self, mut response: reqwest::Response) -> Result<Value> {
        anyhow::ensure!(response.status() == StatusCode::OK, "Request refused");
        let _budget = CARRIER_REPLY_BUDGET.try_acquire_many(WIRE as u32)?;
        let mut bytes = Vec::with_capacity(WIRE);
        while let Some(chunk) = response.chunk().await? {
            anyhow::ensure!(chunk.len() <= WIRE - bytes.len(), "Reply too large");
            bytes.extend_from_slice(&chunk);
        }
        let p = Self::verify(&bytes, RESPONSE, &self.target_did, &self.sender_did)?;
        anyhow::ensure!(
            p.nonce == self.nonce && p.service == self.service && p.op == self.op,
            "Unrelated reply"
        );
        carrier_provider_invoke_result(serde_json::from_slice(&STANDARD.decode(p.body)?)?)
    }
}

pub(crate) struct WebGatewayClient {
    key: SigningKey,
    pub(super) routes: HashMap<String, Arc<AllowlistEntry>>,
    #[cfg(test)]
    pub(crate) ca: Option<String>,
}

impl WebGatewayClient {
    pub(super) fn load(dir: &Path, key: &SigningKey) -> Result<Option<Arc<Self>>> {
        let mut routes = HashMap::new();
        for entry in web_gateway_policy::load_from_data_dir(dir)? {
            let entry = Arc::new(entry);
            for peer in &entry.peer_dids {
                let old = routes.insert(peer.clone(), entry.clone());
                anyhow::ensure!(old.is_none(), "A peer has more than one gateway.");
            }
        }
        routes.remove(&encode_signing_key_did(key));
        let gateway = Self {
            key: key.clone(),
            routes,
            #[cfg(test)]
            ca: None,
        };
        Ok((!gateway.routes.is_empty()).then(|| Arc::new(gateway)))
    }

    pub(super) async fn post(
        &self,
        entry: &AllowlistEntry,
        peer: String,
        wait: Option<u64>,
        invocation: &ProviderInvocation,
        request: Value,
    ) -> Result<Value> {
        let body = carrier_provider_invoke_line(invocation, request)?;
        #[cfg(test)]
        let ca = self.ca.as_deref();
        #[cfg(not(test))]
        let ca = None;
        let client = build_pinned_gateway_client(entry, ca).await?;
        let mut nonce = [0; 16];
        getrandom::getrandom(&mut nonce)
            .map_err(|_| anyhow::anyhow!("Cannot create message ID"))?;
        let issued_at = now()?;
        let payload = Payload {
            sender_did: encode_signing_key_did(&self.key),
            target_did: peer,
            nonce,
            issued_at,
            expires_at: issued_at + TTL,
            service: invocation.target.clone(),
            op: invocation.op.clone(),
            body: STANDARD.encode(body),
        };
        // The pinned client connects within 5 s and finishes within 30 s or the shorter caller wait.
        let response = client
            .post(entry.origin.clone())
            .header("content-type", "application/json")
            .timeout(Duration::from_millis(wait.unwrap_or(30_000).min(30_000)))
            .body(payload.sign(&self.key, REQUEST)?)
            .send()
            .await?;
        payload.answer(response).await
    }
}

#[derive(Default)]
pub(super) struct Recent(std::sync::Mutex<HashMap<(String, [u8; 16]), u64>>);

impl Recent {
    fn claim(&self, p: &Payload) -> Result<()> {
        let mut seen = self.0.lock().map_err(|_| anyhow::anyhow!("History busy"))?;
        let time = now()?;
        anyhow::ensure!(time < p.expires_at, "Invalid message lifetime");
        seen.retain(|_, end| *end > time);
        anyhow::ensure!(seen.len() < 4096, "Message history full");
        let key = (p.sender_did.clone(), p.nonce);
        anyhow::ensure!(!seen.contains_key(&key), "Repeated message");
        seen.insert(key, p.expires_at);
        Ok(())
    }
}

#[derive(Clone)]
pub struct Receiver(pub(super) FileHandler, pub(super) Arc<Recent>);

impl Receiver {
    /// The caller supplies the expected device from its authenticated peer binding.
    pub async fn receive(&self, sender: &str, bytes: &[u8]) -> Result<Vec<u8>> {
        use peer_receive::CarrierPeerRequestHooks as _;
        let h = &self.0;
        let (key, inbox) = {
            let state = h.gossip_state.lock().await;
            let key = state.signing_key.clone().context("Device unavailable")?;
            (key, state.did_messages.clone())
        };
        let mut p = Payload::verify(bytes, REQUEST, sender, &encode_signing_key_did(&key))?;
        let body = STANDARD.decode(&p.body)?;
        anyhow::ensure!(
            body.len() as u64 <= CARRIER_PEER_REQUEST_MAX_BYTES,
            "Request too large"
        );
        let msg: CarrierMessage = serde_json::from_slice(&body)?;
        anyhow::ensure!(
            msg.op == "provider_invoke"
                && msg.data["target"] == p.service
                && msg.data["operation"] == p.op,
            "Wrong operation"
        );
        let registry = h.provider_registry.as_ref().and_then(Weak::upgrade);
        let registry = registry.context("Service unavailable")?;
        let source = did_to_public_key(sender).context("Invalid sender")?;
        let mut transport = CarrierTransportObservation::checked_sender_runtime_did(sender.into())?;
        transport.did_messages = Some(inbox);
        self.1.claim(&p)?;
        let answer = IrohPeerRequestHooks(h.gossip_state.clone())
            .invoke(registry, &h.data_dir, source, &msg.data, &transport)
            .await?;
        std::mem::swap(&mut p.sender_did, &mut p.target_did);
        let mut body = vec![0; WIRE / 4 * 3];
        let mut out = std::io::Cursor::new(&mut body[..]);
        serde_json::to_writer(&mut out, &answer)?;
        p.body = STANDARD.encode(&out.get_ref()[..out.position() as usize]);
        p.sign(&key, RESPONSE)
    }
}

#[cfg(test)]
#[tokio::test]
async fn web_gateway_binds_reply_and_rejects_replays() -> Result<()> {
    let home = SigningKey::from_bytes(&[10; 32]);
    let peer = SigningKey::from_bytes(&[11; 32]);
    let issued_at = now()?;
    let mut p = Payload {
        sender_did: encode_signing_key_did(&home),
        target_did: encode_signing_key_did(&peer),
        issued_at,
        expires_at: issued_at + TTL,
        nonce: [0; 16],
        service: "echo".into(),
        op: "send".into(),
        body: STANDARD.encode(r#"{"ok":true,"result":{"a":{"b":"Home: 🔑"}}}"#),
    };
    let seen = Recent::default();
    seen.claim(&p)?;
    assert_eq!(seen.claim(&p).unwrap_err().to_string(), "Repeated message");
    for i in 1u128..4096 {
        p.nonce = i.to_be_bytes();
        seen.claim(&p)?;
    }
    p.nonce = [255; 16];
    let full = seen.claim(&p).unwrap_err();
    assert_eq!(full.to_string(), "Message history full");
    let mut reply = p.clone();
    std::mem::swap(&mut reply.sender_did, &mut reply.target_did);
    let http = |status: u16, bytes: Vec<u8>| {
        let response = axum::http::Response::builder().status(status);
        reqwest::Response::from(response.body(bytes).unwrap())
    };
    let mut valid = reply.sign(&peer, RESPONSE)?;
    let answer = p.answer(http(200, valid.clone())).await?;
    assert_eq!(answer["a"]["b"], "Home: 🔑");
    let mut tampered: Value = serde_json::from_slice(&valid)?;
    tampered["payload"]["body"] = json!(STANDARD.encode(r#"{"ok":true,"result":1}"#));
    let wrong = reply.sign(&home, RESPONSE)?;
    let tamper = serde_json::to_vec(&tampered)?;
    for bytes in [tamper, wrong, reply.sign(&peer, REQUEST)?] {
        assert!(p.answer(http(200, bytes)).await.is_err());
    }
    let identity = "Wrong message identity";
    let lifetime = "Invalid message lifetime";
    for (field, value, cause) in [
        ("nonce", json!(vec![0; 16]), "Unrelated reply"),
        ("service", json!("Echo"), "Unrelated reply"),
        ("op", json!("sends"), "Unrelated reply"),
        ("sender_did", json!(p.sender_did), identity),
        ("target_did", json!(p.target_did), identity),
        ("issued_at", json!(issued_at + 40), lifetime),
        ("expires_at", json!(issued_at), lifetime),
        ("expires_at", json!(issued_at + TTL + 1), lifetime),
    ] {
        let mut changed = serde_json::to_value(&reply)?;
        changed[field] = value;
        let altered: Payload = serde_json::from_value(changed)?;
        let response = http(200, altered.sign(&peer, RESPONSE)?);
        let err = p.answer(response).await.unwrap_err();
        assert_eq!(err.to_string(), cause);
    }
    let status = p.answer(http(201, valid.clone())).await.unwrap_err();
    assert_eq!(status.to_string(), "Request refused");
    valid.resize(WIRE + 1, b' ');
    let large = p.answer(http(200, valid)).await.unwrap_err();
    assert_eq!(large.to_string(), "Reply too large");
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn web_gateway_refuses_unapproved_destination() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (home, local) = elastos_identity::derive_did(&[18; 32]);
    let (_, peer) = elastos_identity::derive_did(&[19; 32]);
    std::fs::write(dir.path().join("config.toml"), format!(
        "[[carrier.web_gateway.allowlist]]\norigin='https://localhost'\ngateway_did='{local}'\npeer_dids=['{local}','{peer}']"
    ))?;
    let web_gateway = WebGatewayClient::load(dir.path(), &home)?;
    assert!(!web_gateway.as_ref().unwrap().routes.contains_key(&local));
    let mut invoker = CarrierProviderInvoker::new();
    invoker.web_gateway = web_gateway;
    let registry = ProviderRegistry::new();
    registry.set_carrier_invoker(Arc::new(invoker)).await;
    let err = send_did_message(&registry, &peer, b"x").await.unwrap_err();
    assert!(matches!(err, ProviderError::Unavailable(s) if s == "service_provider_unreachable"));
    Ok(())
}
