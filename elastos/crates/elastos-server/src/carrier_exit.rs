//! Runtime-owned admission for a peer's use of a locally issued Browser Exit grant.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use serde_json::Value;

// Inbox controls admission for this Home. Only the helper handshake takes a
// read barrier. Existing copies own receivers for exactly one On interval.
#[derive(Debug, Default)]
struct ExitGate {
    handshake: tokio::sync::RwLock<()>,
    stopped: Mutex<Option<tokio::sync::watch::Sender<bool>>>,
    unsaved_off: std::sync::atomic::AtomicBool,
}

fn exit_gate(data_dir: &std::path::Path) -> Result<Arc<ExitGate>> {
    static GATES: std::sync::OnceLock<Mutex<BTreeMap<std::path::PathBuf, Arc<ExitGate>>>> =
        std::sync::OnceLock::new();
    let key = data_dir.canonicalize()?;
    let mut gates = GATES
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| anyhow::anyhow!("Browser Exit is unavailable"))?;
    // Keep admission closed after a failed write, even when the last permit drops.
    gates.retain(|_, gate| {
        Arc::strong_count(gate) > 1 || gate.unsaved_off.load(std::sync::atomic::Ordering::Acquire)
    });
    Ok(gates.entry(key).or_default().clone())
}

const EXIT_ENABLED: &str = "browser-exit-enabled.json";

fn browser_exit_enabled(data_dir: &std::path::Path) -> Result<bool> {
    use std::io::Read;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match options.open(data_dir.join(EXIT_ENABLED)) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // Older Homes recorded Off only in the local Browser decision.
            return Ok(crate::api::gateway::legacy_browser_exit_enabled(data_dir));
        }
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    anyhow::ensure!(
        metadata.is_file() && metadata.len() <= 64,
        "Invalid Browser Exit state"
    );
    let mut bytes = Vec::new();
    file.take(64).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 == metadata.len(),
        "Browser Exit state changed"
    );
    Ok(serde_json::from_slice(&bytes)?)
}

pub(crate) struct BrowserExitDrain(tokio::sync::watch::Sender<bool>);

impl BrowserExitDrain {
    pub(crate) async fn wait(&self) -> Result<()> {
        // The listener joins its copies and removes its socket before releasing
        // its permit. Incoming streams release theirs after bounded accounting.
        tokio::time::timeout(std::time::Duration::from_secs(2), self.0.closed())
            .await
            .context("Browser Exit is still closing. Try again.")?;
        Ok(())
    }
}

// Inbox serializes decisions under the Browser generation lock. The durable
// interval in which Exit can admit streams lies inside the consent interval.
pub(crate) async fn commit_browser_exit(
    data_dir: &std::path::Path,
    enabled: bool,
    save_consent: impl FnOnce() -> Result<()>,
) -> Result<Option<BrowserExitDrain>> {
    use std::sync::atomic::Ordering;
    let gate = exit_gate(data_dir)?;
    let lock_stopped = || {
        gate.stopped
            .lock()
            .map_err(|_| anyhow::anyhow!("Browser Exit is unavailable"))
    };
    let path = data_dir.join(EXIT_ENABLED);
    if enabled {
        let _barrier = gate.handshake.write().await;
        let mut current = lock_stopped()?;
        // A first Allow must not look like a legacy grant if interrupted
        // between saving consent and opening Exit.
        if !path.try_exists()? {
            crate::auth::atomic_write(&path, b"false")?;
        }
        save_consent()?;
        if let Err(error) = crate::auth::atomic_write(&path, b"true") {
            current
                .get_or_insert_with(|| tokio::sync::watch::channel(true).0)
                .send_replace(true);
            gate.unsaved_off.store(true, Ordering::Release);
            return Err(error);
        }
        gate.unsaved_off.store(false, Ordering::Release);
        if current.as_ref().is_none_or(|sender| *sender.borrow()) {
            *current = Some(tokio::sync::watch::channel(false).0);
        }
        return Ok(None);
    }
    // Signal first so a pending helper handshake can release its read lock.
    let stopped = {
        let mut current = lock_stopped()?;
        let stopped = current.get_or_insert_with(|| tokio::sync::watch::channel(true).0);
        stopped.send_replace(true);
        gate.unsaved_off.store(true, Ordering::Release);
        stopped.clone()
    };
    let _barrier = gate.handshake.write().await;
    crate::auth::atomic_write(&path, b"false")?;
    gate.unsaved_off.store(false, Ordering::Release);
    save_consent()?;
    Ok(Some(BrowserExitDrain(stopped)))
}

#[derive(Clone, Debug)]
pub(crate) struct BrowserExitPermit {
    gate: Arc<ExitGate>,
    stopped: tokio::sync::watch::Receiver<bool>,
}

impl BrowserExitPermit {
    pub(crate) fn admit(data_dir: &std::path::Path) -> Result<Self> {
        let gate = exit_gate(data_dir)?;
        let stopped = {
            let mut current = gate
                .stopped
                .lock()
                .map_err(|_| anyhow::anyhow!("Browser Exit is unavailable"))?;
            match current.as_ref() {
                Some(sender) => sender.subscribe(),
                None => {
                    let (sender, receiver) =
                        tokio::sync::watch::channel(!browser_exit_enabled(data_dir)?);
                    *current = Some(sender);
                    receiver
                }
            }
        };
        anyhow::ensure!(!*stopped.borrow(), "Browser Exit is off");
        Ok(Self { gate, stopped })
    }

    pub(crate) fn check(&self) -> Result<()> {
        #[cfg(not(unix))]
        let _keep_alive = &self.gate;
        anyhow::ensure!(!*self.stopped.borrow(), "Browser Exit is off");
        Ok(())
    }

    pub(super) async fn admit_incoming<T>(
        data_dir: &std::path::Path,
        open: impl AsyncFnOnce(&Self) -> Result<T>,
    ) -> Result<(Self, T)> {
        let permit = Self::admit(data_dir)?;
        let admission = permit.until_off(open(&permit)).await?;
        Ok((permit, admission))
    }

    pub(crate) async fn until_off<T>(
        &self,
        operation: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        tokio::select! {
            biased;
            _ = self.cancelled() => anyhow::bail!("Browser Exit is off"),
            result = operation => result,
        }
    }

    pub(super) async fn run_incoming(
        &self,
        send: &mut iroh::endpoint::SendStream,
        splice: impl AsyncFnOnce(&mut iroh::endpoint::SendStream) -> Result<()>,
    ) -> Result<()> {
        // The splice owns the receive half and helper socket. The caller keeps
        // the send half during accounting. Only Off resets this stream.
        tokio::select! {
            biased;
            () = self.cancelled() => {
                let _ = send.reset(0u32.into());
                anyhow::bail!("Browser Exit is off")
            }
            result = splice(send) => {
                if result.is_err() {
                    let _ = send.finish();
                }
                result
            }
        }
    }

    pub(crate) async fn cancelled(&self) {
        let _ = self.stopped.clone().wait_for(|stopped| *stopped).await;
    }

    #[cfg(unix)]
    pub(crate) async fn connect(
        &self,
        path: &std::path::Path,
        line: &[u8],
    ) -> Result<tokio::net::UnixStream> {
        use tokio::io::AsyncWriteExt as _;
        let _guard = self.gate.handshake.read().await;
        self.check()?;
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            let mut stream = tokio::net::UnixStream::connect(path).await?;
            stream.write_all(line).await?;
            Ok(stream)
        })
        .await?
    }
}

pub(crate) const EXIT_GRANT_TTL_SECS: u64 = 60 * 60;
// A page uses parallel website and browser-service connections. Keep admission
// bounded per approved person and across the host, rather than limiting a page
// to the two streams used by the original transport fixture.
pub(crate) const EXIT_GRANT_MAX_STREAMS: usize = 64;
const EXIT_HOST_MAX_STREAMS: usize = 256;
const SERVICE_MESSAGE_DOMAIN: &str = "elastos.services.access-message.v1";
const MAX_SERVICE_MESSAGE_BYTES: usize = 16 * 1024;

pub(crate) fn sign_service_message<'a>(
    data_dir: &std::path::Path,
    message: impl Into<crate::managed::services::ServiceMessage<'a>>,
) -> Result<()> {
    let crate::managed::services::ServiceMessage(payload, identity) = message.into();
    #[cfg(all(test, unix))]
    if let Some(result) = crate::managed::RESTORE_SERVICE
        .with_borrow(|restore| restore.as_ref().and_then(|operation| operation(payload)))
    {
        return result;
    }
    #[cfg(test)]
    let data_dir = {
        crate::managed::SERVICE_OPENS.set(crate::managed::SERVICE_OPENS.get() + 1);
        let home = identity.is_none();
        if home {
            crate::managed::HOME_SERVICE_OPENS.set(crate::managed::HOME_SERVICE_OPENS.get() + 1);
        }
        // The fault denies the Home signer: legacy calls carry no admitted
        // Runtime identity. Runtime's own checked identity load stays
        // available, so a denied Home path fails before delivery.
        if home && crate::managed::DENY_SERVICE_KEY.get() {
            std::path::Path::new("unavailable-service-identity")
        } else {
            data_dir
        }
    };
    // The managed Runtime signing path reads the key through the checked
    // existing-identity store, which keeps the identity lock, ownership,
    // link and credential checks. Legacy Home callers keep the raw
    // signing-key read.
    let (key, did) = if identity.is_some() {
        elastos_identity::load_existing_did(data_dir)?
    } else {
        crate::collaboration_profile_authority::load_existing_device_signing_key(data_dir)?
            .context("Services requires the existing Runtime signing identity")?
    };
    if let Some(expected) = identity {
        let peer = super::did_to_public_key(&did).context("invalid Services identity")?;
        anyhow::ensure!(
            did == expected.did()
                && payload
                    .get("provider_peer_id")
                    .or_else(|| payload.get("requester_peer_id"))
                    .and_then(Value::as_str)
                    == Some(peer.to_string().as_str()),
            "Services identity changed"
        );
    }
    let object = payload
        .as_object_mut()
        .context("Services message must be an object")?;
    object.remove("signature");
    object.insert("signer_did".into(), Value::String(did));
    let bytes = serde_json::to_vec(payload)?;
    anyhow::ensure!(
        bytes.len() <= MAX_SERVICE_MESSAGE_BYTES,
        "Services message is too large"
    );
    let (signature, _) = crate::crypto::domain_separated_sign(&key, SERVICE_MESSAGE_DOMAIN, &bytes);
    payload["signature"] = Value::String(signature);
    Ok(())
}

pub(crate) fn verify_service_message(message: &Value, peer_field: &str) -> Result<Value> {
    let content = message["content"]
        .as_str()
        .context("Services message content required")?;
    anyhow::ensure!(
        content.len() <= MAX_SERVICE_MESSAGE_BYTES,
        "Services message is too large"
    );
    let mut payload: Value = serde_json::from_str(content)?;
    let signature = payload
        .as_object_mut()
        .context("Services message must be an object")?
        .remove("signature")
        .and_then(|value| value.as_str().map(str::to_string))
        .context("Services message signature required")?;
    let did = payload["signer_did"]
        .as_str()
        .context("Services signer required")?;
    let signer = super::did_to_public_key(did).context("Services signer is invalid")?;
    let endpoint = signer.to_string();
    anyhow::ensure!(
        payload[peer_field].as_str() == Some(endpoint.as_str()),
        "Services message sender does not match signer"
    );
    // A shown sender is the transport-checked Home. On a direct frame it must
    // be the signer, whether it is a DID or the hex form of that key. A
    // forwarded frame has no shown sender: the signature decides. A sender_id
    // inside the signed body is not read.
    if let Some(shown) = message
        .get("sender_id")
        .and_then(Value::as_str)
        .filter(|sender| !sender.is_empty())
    {
        let shown_key = super::home_public_key(shown)
            .context("Services message sender does not match signer")?;
        anyhow::ensure!(
            shown_key == signer,
            "Services message sender does not match signer"
        );
    }
    crate::crypto::verify_domain_separated_signature(
        did,
        SERVICE_MESSAGE_DOMAIN,
        &serde_json::to_vec(&payload)?,
        &signature,
    )?;
    payload["signature"] = Value::String(signature);
    Ok(payload)
}

#[derive(Clone)]
pub(super) struct BrowserExitAuthority {
    pub data_dir: std::path::PathBuf,
    pub network: crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    pub source: iroh::PublicKey,
    pub request: Value,
}

impl BrowserExitAuthority {
    pub async fn read(&self) -> Result<BrowserExitGrant> {
        let authority = self.clone();
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            tokio::task::spawn_blocking(move || {
                crate::api::gateway::authorize_home_service_exit(
                    &authority.data_dir,
                    &authority.network,
                    &authority.source,
                    &authority.request,
                    crate::auth::now_ts(),
                )
            }),
        )
        .await
        .context("Exit authority check deadline")??
    }

    pub async fn until_revoked(&self, original: &BrowserExitGrant) -> Result<()> {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            anyhow::ensure!(self.read().await? == *original, "Exit grant changed");
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BrowserExitGrant {
    pub provider_principal_id: String,
    pub requester_principal_id: String,
    pub requester_endpoint: iroh::PublicKey,
    pub grant_id: String,
    pub revision: u64,
    pub expires_at: u64,
    pub max_active_streams: usize,
    pub max_active_streams_per_principal: usize,
}

impl BrowserExitGrant {
    pub fn validate(&self, source: &iroh::PublicKey, request: &Value, now: u64) -> Result<()> {
        anyhow::ensure!(
            self.max_active_streams > 0
                && self.max_active_streams <= EXIT_GRANT_MAX_STREAMS
                && self.max_active_streams_per_principal > 0
                && self.max_active_streams_per_principal <= self.max_active_streams,
            "Browser Exit stream limits are invalid"
        );
        anyhow::ensure!(
            self.requester_endpoint == *source
                && request["principal_id"].as_str() == Some(&self.requester_principal_id)
                && request["grant_id"].as_str() == Some(&self.grant_id),
            "Browser Exit grant does not authorize this requester"
        );
        anyhow::ensure!(
            self.revision > 0
                && self.revision <= now.saturating_add(30)
                && self.expires_at > now
                && self.expires_at > self.revision
                && self.expires_at - self.revision <= EXIT_GRANT_TTL_SECS,
            "Browser Exit grant is expired or invalid"
        );
        let target = request["target"]
            .as_str()
            .context("Browser Exit target required")?;
        anyhow::ensure!(target.len() <= 2048, "Browser Exit target is too long");
        let url = url::Url::parse(target)?;
        anyhow::ensure!(
            matches!(url.scheme(), "tcp" | "tls")
                && matches!(url.port(), Some(80 | 443))
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && matches!(url.path(), "" | "/")
                && url.query().is_none()
                && url.fragment().is_none(),
            "Browser Exit target is outside the issued grant"
        );
        let stream = request["stream_id"]
            .as_str()
            .context("Browser Exit stream id required")?;
        anyhow::ensure!(
            !stream.is_empty()
                && stream.len() <= 256
                && stream
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'-' | b'_')),
            "Browser Exit stream id is invalid"
        );
        Ok(())
    }
}

#[derive(Clone, Default)]
pub(crate) struct BrowserExitReservations(Arc<Mutex<BTreeMap<(String, String), BrowserExitGrant>>>);

pub(crate) struct BrowserExitReservation {
    state: BrowserExitReservations,
    key: (String, String),
}

impl BrowserExitReservations {
    pub fn reserve(
        &self,
        grant: &BrowserExitGrant,
        stream_id: &str,
    ) -> Result<BrowserExitReservation> {
        let mut active = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("Browser Exit accounting unavailable"))?;
        let key = (grant.grant_id.clone(), stream_id.to_string());
        anyhow::ensure!(
            !active.contains_key(&key),
            "Browser Exit stream is already active"
        );
        anyhow::ensure!(
            active.len() < EXIT_HOST_MAX_STREAMS
                && active
                    .values()
                    .filter(|value| value.grant_id == grant.grant_id)
                    .count()
                    < grant.max_active_streams
                && active
                    .values()
                    .filter(|value| value.requester_endpoint == grant.requester_endpoint
                        && value.requester_principal_id == grant.requester_principal_id)
                    .count()
                    < grant.max_active_streams_per_principal,
            "Browser Exit stream quota is exhausted"
        );
        active.insert(key.clone(), grant.clone());
        Ok(BrowserExitReservation {
            state: self.clone(),
            key,
        })
    }
}

impl Drop for BrowserExitReservation {
    fn drop(&mut self) {
        if let Ok(mut active) = self.state.0.lock() {
            active.remove(&self.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn browser_exit_missing_flag_keeps_contact_access_without_revocation() {
        let home = tempfile::tempdir().unwrap();
        let data = home.path();
        let consent = data.join("browser-internet.json");
        // No switch record: the owner has not turned Exit off, so a fresh
        // Home admits streams without a local Browser internet decision.
        assert!(browser_exit_enabled(data).unwrap());
        BrowserExitPermit::admit(data).unwrap();
        for record in [
            json!({"status":"requested","request_id":"req","expires_at":10,"at":1}),
            json!({"status":"refused","request_id":"req","by_principal_id":"owner","at":1}),
            json!({"status":"granted","token_id":"old","owner":{"principal_id":"owner","proof_binding_id":"key"},"at":1}),
        ] {
            std::fs::write(&consent, record.to_string()).unwrap();
            BrowserExitPermit::admit(data).unwrap();
        }
        std::fs::write(data.join(EXIT_ENABLED), b"false").unwrap();
        assert!(BrowserExitPermit::admit(data).is_err());
    }

    #[test]
    fn browser_exit_missing_flag_honors_legacy_revocation() {
        let home = tempfile::tempdir().unwrap();
        let data = home.path();
        let revoked = json!({"status":"revoked","token_id":"old","by_principal_id":"owner","at":1});
        std::fs::write(data.join("browser-internet.json"), revoked.to_string()).unwrap();
        assert!(!browser_exit_enabled(data).unwrap());
        assert!(BrowserExitPermit::admit(data).is_err());
    }

    #[test]
    fn browser_exit_missing_flag_refuses_unreadable_consent() {
        let home = tempfile::tempdir().unwrap();
        let data = home.path();
        let consent = data.join("browser-internet.json");
        for invalid in ["{", r#"{"status":"granted"}"#] {
            std::fs::write(&consent, invalid).unwrap();
            assert!(!browser_exit_enabled(data).unwrap());
            assert!(BrowserExitPermit::admit(data).is_err());
        }
        std::fs::remove_file(&consent).unwrap();
        std::fs::create_dir(consent).unwrap();
        assert!(!browser_exit_enabled(data).unwrap());
    }

    #[tokio::test]
    async fn browser_exit_off_refuses_new_connections_while_waiting_for_handshake() {
        let home = tempfile::tempdir().unwrap();
        let data = home.path();
        commit_browser_exit(data, true, || Ok(())).await.unwrap();
        let active = BrowserExitPermit::admit(data).unwrap();
        let handshake = active.gate.handshake.read().await;
        let off = commit_browser_exit(data, false, || Ok(()));
        tokio::pin!(off);
        assert!(futures_util::poll!(&mut off).is_pending());
        assert!(browser_exit_enabled(data).unwrap());
        let refused = BrowserExitPermit::admit_incoming(data, async |_| Ok(())).await;
        assert_eq!(refused.unwrap_err().to_string(), "Browser Exit is off");
        assert!(active.check().is_err());

        drop(handshake);
        let drain = off.await.unwrap().unwrap();
        assert!(!browser_exit_enabled(data).unwrap());
        drop(active);
        drain.wait().await.unwrap();
    }

    #[tokio::test]
    async fn browser_exit_off_drops_pending_admission_before_drain() {
        let home = tempfile::tempdir().unwrap();
        let data = home.path();
        commit_browser_exit(data, true, || Ok(())).await.unwrap();
        let started = tokio::sync::Notify::new();
        let admission = BrowserExitPermit::admit_incoming(data, async |_| {
            started.notify_one();
            std::future::pending::<Result<()>>().await
        });
        tokio::pin!(admission);
        tokio::select! {
            _ = &mut admission => panic!("the provider has not answered"),
            () = started.notified() => {}
        }
        let drain = commit_browser_exit(data, false, || Ok(()))
            .await
            .unwrap()
            .unwrap();
        let result = tokio::time::timeout(std::time::Duration::from_secs(1), admission)
            .await
            .expect("Off must interrupt the provider wait");
        assert_eq!(result.unwrap_err().to_string(), "Browser Exit is off");
        drain.wait().await.unwrap();
    }

    #[tokio::test]
    async fn browser_exit_first_allow_stays_closed_until_both_writes_finish() {
        let home = tempfile::tempdir().unwrap();
        let data = home.path();
        commit_browser_exit(data, true, || {
            let grant = json!({"status":"granted","token_id":"new","at":1,
                "owner":{"principal_id":"owner","proof_binding_id":"binding"}});
            std::fs::write(data.join("browser-internet.json"), grant.to_string())?;
            assert!(!browser_exit_enabled(data)?);
            Ok(())
        })
        .await
        .unwrap();
        assert!(browser_exit_enabled(data).unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn browser_exit_failed_consent_write_keeps_both_transitions_closed() {
        for enabled in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let data = home.path();
            let exit = data.join(EXIT_ENABLED);
            let consent = data.join("browser-internet.json");
            std::fs::write(&exit, (!enabled).to_string()).unwrap();
            std::fs::create_dir(&consent).unwrap();
            let active = (!enabled).then(|| BrowserExitPermit::admit(data).unwrap());
            let result = commit_browser_exit(data, enabled, || {
                // Off is already durable here. Allow has yet to open Exit.
                assert_eq!(std::fs::read(&exit).unwrap(), b"false");
                crate::auth::atomic_write(&consent, b"{}")
            })
            .await;
            assert!(result.is_err());
            if let Some(permit) = active {
                assert!(permit.check().is_err());
            }
            assert_eq!(std::fs::read(&exit).unwrap(), b"false");
            assert!(BrowserExitPermit::admit(data).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn browser_exit_rejects_symlink() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("other"), b"true").unwrap();
        std::os::unix::fs::symlink("other", home.path().join("browser-exit-enabled.json")).unwrap();
        assert!(BrowserExitPermit::admit(home.path()).is_err());
    }

    #[test]
    fn browser_exit_rejects_oversized_record() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("browser-exit-enabled.json");
        std::fs::write(&file, format!("{:64}", "true")).unwrap();
        BrowserExitPermit::admit(home.path()).unwrap();
        std::fs::write(&file, format!("{:65}", "true")).unwrap();
        assert!(BrowserExitPermit::admit(home.path()).is_err());
    }

    #[tokio::test]
    async fn browser_exit_off_preserves_fetch_deadline_on_the_same_connection() {
        use super::super::{
            tests::wait_for_direct_endpoint_addr, CarrierClient, CARRIER_ALPN,
            DOWNLOAD_IDLE_TIMEOUT,
        };
        use iroh::{endpoint::presets::Minimal, Endpoint};
        use tokio::time::{timeout, Duration, Instant};

        let host = Endpoint::builder(Minimal)
            .alpns(vec![CARRIER_ALPN.to_vec()])
            .bind()
            .await
            .unwrap();
        let peer = Endpoint::builder(Minimal).bind().await.unwrap();
        let address = wait_for_direct_endpoint_addr(&host).await;
        let (client, connection) = tokio::try_join!(
            CarrierClient::connect_known_endpoint(&peer, address, 5),
            async { Ok(host.accept().await.unwrap().await?) }
        )
        .unwrap();
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(EXIT_ENABLED), b"true").unwrap();
        let permit = BrowserExitPermit::admit(home.path()).unwrap();
        let exercise = async {
            // A splice error with Exit still On retains the usual stream finish.
            let (mut request, mut reply) = client.conn.open_bi().await.unwrap();
            request.write_all(b"open").await.unwrap();
            let (mut send, _recv) = connection.accept_bi().await.unwrap();
            permit
                .run_incoming(&mut send, async |_| anyhow::bail!("relay unavailable"))
                .await
                .unwrap_err();
            assert_eq!(reply.read(&mut [0]).await.unwrap(), None);

            let (mut request, mut reply) = client.conn.open_bi().await.unwrap();
            request.write_all(b"open").await.unwrap();
            let (mut send, mut recv) = connection.accept_bi().await.unwrap();
            let splice = permit.run_incoming(&mut send, async move |_| {
                recv.read_to_end(64).await?;
                anyhow::bail!("Exit request ended before Off")
            });
            let downloads = async {
                let header = Arc::new(tokio::sync::Notify::new());
                let received = header.clone();
                let stalled = super::super::with_reply_progress(
                    Arc::new(move |_, _| received.notify_one()),
                    client.fetch_file("artifact"),
                );
                let serve = async {
                    let (mut body, _request) = connection.accept_bi().await.unwrap();
                    body.write_all(&7u64.to_be_bytes()).await.unwrap();
                    header.notified().await;
                    commit_browser_exit(home.path(), false, || Ok(()))
                        .await
                        .unwrap();
                    assert!(matches!(
                        reply.read(&mut [0]).await,
                        Err(iroh::endpoint::ReadError::Reset(_))
                    ));
                    assert!(request.stopped().await.unwrap().is_some());
                    // Hold the body open until the client ends its own read.
                    body.stopped().await.unwrap();
                };
                let started = Instant::now();
                let (result, ()) = tokio::join!(stalled, serve);
                assert_eq!(
                    result.unwrap_err().to_string(),
                    "no data for 1 s while downloading artifact"
                );
                assert!(started.elapsed() >= DOWNLOAD_IDLE_TIMEOUT);

                let serve = async {
                    let (mut body, _request) = connection.accept_bi().await.unwrap();
                    body.write_all(&2u64.to_be_bytes()).await.unwrap();
                    body.write_all(b"ok").await.unwrap();
                    body.finish().unwrap();
                };
                let (result, ()) = tokio::join!(client.fetch_content("fixture", None), serve);
                assert_eq!(result.unwrap(), b"ok");
            };
            let (result, ()) = tokio::join!(splice, downloads);
            assert_eq!(result.unwrap_err().to_string(), "Browser Exit is off");
        };
        timeout(Duration::from_secs(5), exercise).await.unwrap();
        peer.close().await;
        host.close().await;
    }

    fn fixture() -> (BrowserExitGrant, Value) {
        let endpoint = iroh::SecretKey::from_bytes(&[41; 32]).public();
        (
            BrowserExitGrant {
                provider_principal_id: "person:provider".into(),
                requester_principal_id: "person:requester".into(),
                requester_endpoint: endpoint,
                grant_id: "issued-grant".into(),
                revision: 100,
                expires_at: 200,
                max_active_streams: 4,
                max_active_streams_per_principal: 2,
            },
            json!({"grant_id":"issued-grant", "principal_id":"person:requester",
            "target":"tls://example.com:443", "stream_id":"stream:1"}),
        )
    }

    #[test]
    fn authenticated_endpoint_grant_principal_lifetime_and_target_are_required() {
        let (grant, request) = fixture();
        grant
            .validate(&grant.requester_endpoint, &request, 150)
            .unwrap();
        assert!(grant
            .validate(
                &iroh::SecretKey::from_bytes(&[42; 32]).public(),
                &request,
                150
            )
            .is_err());
        for (field, value) in [
            ("grant_id", "other"),
            ("principal_id", "person:forged"),
            ("target", "tcp://example.com:22"),
            ("target", "tls://user@example.com:443"),
            ("stream_id", "bad/stream"),
        ] {
            let mut forged = request.clone();
            forged[field] = json!(value);
            assert!(grant
                .validate(&grant.requester_endpoint, &forged, 150)
                .is_err());
        }
        assert!(grant
            .validate(&grant.requester_endpoint, &request, 200)
            .is_err());
        let mut unbounded = grant.clone();
        unbounded.expires_at = 100 + EXIT_GRANT_TTL_SECS + 1;
        assert!(unbounded
            .validate(&grant.requester_endpoint, &request, 150)
            .is_err());
    }

    #[test]
    fn reservations_bound_concurrent_opens_and_release_on_cancel() {
        let (grant, _) = fixture();
        let state = BrowserExitReservations::default();
        let first = state.reserve(&grant, "stream:1").unwrap();
        assert!(state.reserve(&grant, "stream:1").is_err());
        let second = state.reserve(&grant, "stream:2").unwrap();
        assert!(state.reserve(&grant, "stream:3").is_err());
        drop(first);
        let third = state.reserve(&grant, "stream:3").unwrap();
        drop((second, third));
        assert!(state.0.lock().unwrap().is_empty());
    }

    #[test]
    fn normal_page_parallel_streams_remain_bounded_and_release_capacity() {
        let (mut grant, _) = fixture();
        grant.max_active_streams = EXIT_GRANT_MAX_STREAMS;
        grant.max_active_streams_per_principal = EXIT_GRANT_MAX_STREAMS;
        let state = BrowserExitReservations::default();
        let mut streams = (0..EXIT_GRANT_MAX_STREAMS)
            .map(|n| state.reserve(&grant, &format!("stream:{n}")).unwrap())
            .collect::<Vec<_>>();
        assert!(state.reserve(&grant, "stream:overflow").is_err());
        let mut another_grant = grant.clone();
        another_grant.grant_id = "another-grant".into();
        assert!(state.reserve(&another_grant, "stream:other-grant").is_err());
        streams.pop();
        let replacement = state.reserve(&grant, "stream:replacement").unwrap();
        drop((streams, replacement));
        assert!(state.0.lock().unwrap().is_empty());
        let mut all = Vec::new();
        for person in 0..4 {
            grant.requester_principal_id = format!("person:{person}");
            grant.grant_id = format!("grant:{person}");
            for n in 0..EXIT_GRANT_MAX_STREAMS {
                all.push(state.reserve(&grant, &format!("stream:{n}")).unwrap());
            }
        }
        grant.requester_principal_id = "person:overflow".into();
        grant.grant_id = "grant:overflow".into();
        assert!(state.reserve(&grant, "stream:overflow").is_err());
        drop(all);
        assert!(state.reserve(&grant, "stream:after-close").is_ok());
        assert!(state.0.lock().unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn service_envelopes_reject_forgery_relay_substitution_and_payload_changes() {
        let root = tempfile::tempdir().unwrap();
        let (_, did) = elastos_identity::load_or_create_did(root.path()).unwrap();
        let peer = crate::carrier::did_to_public_key(&did).unwrap().to_string();
        let mut payload = json!({"provider_peer_id":peer, "decision":"approved", "created_at":100});
        sign_service_message(root.path(), &mut payload).unwrap();
        let mut message = json!({"sender_id":peer, "content":payload.to_string()});
        assert_eq!(
            verify_service_message(&message, "provider_peer_id").unwrap(),
            payload
        );
        message["sender_id"] = json!("other");
        assert!(verify_service_message(&message, "provider_peer_id").is_err());
        let (_, other_did) = elastos_identity::derive_did(&[0x5a; 32]);
        message["sender_id"] = json!(other_did);
        assert!(verify_service_message(&message, "provider_peer_id").is_err());
        message["sender_id"] = json!(did);
        assert_eq!(
            verify_service_message(&message, "provider_peer_id").unwrap(),
            payload
        );
        let forwarded = json!({"content": payload.to_string()});
        assert_eq!(
            verify_service_message(&forwarded, "provider_peer_id").unwrap(),
            payload
        );
        message["sender_id"] = json!(peer);
        payload["decision"] = json!("denied");
        message["content"] = json!(payload.to_string());
        assert!(verify_service_message(&message, "provider_peer_id").is_err());
        payload.as_object_mut().unwrap().remove("signature");
        message["content"] = json!(payload.to_string());
        assert!(verify_service_message(&message, "provider_peer_id").is_err());
    }
}
