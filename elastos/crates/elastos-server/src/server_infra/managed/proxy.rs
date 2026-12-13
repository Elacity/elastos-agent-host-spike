//! One inherited stream per claim. Home keeps the normal resource and raw
//! interfaces. Runtime decodes the closed operation set before dispatch.
use super::Endpoint;
use anyhow::{ensure, Result};
use elastos_common::localhost::rooted_localhost_fs_path;
use elastos_runtime::provider::{
    bridge::ProviderResponse, CapsuleProvider, ProviderBridge, ProviderRegistry,
};
use elastos_runtime::provider::{Provider, ProviderError, ResourceRequest, ResourceResponse};
use elastos_server::{
    local_apps,
    managed::{ChainCall, ChainOpen, LocalhostCall, Peer},
    provider_claims,
};
use serde_json::Value;
use std::{path::Path, sync::Arc, time::Duration};
use tokio::io::{self, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};

pub(super) async fn publish(
    mut channel: UnixStream,
    home: Peer,
    runtime: Peer,
    root: &Path,
    registry: &ProviderRegistry,
) -> Result<()> {
    let (provider, relay) = io::duplex(65536);
    let (reader, writer) = io::split(provider);
    let bridge = ProviderBridge::from_io(BufReader::new(reader), writer);
    let claim = CapsuleProvider::new(Arc::new(bridge));
    provider_claims::replace_builtin(registry, "localhost", Arc::new(claim)).await?;
    let result = async {
        let ack = serde_json::to_vec(&home)?;
        channel.write_u8(ack.len().try_into()?).await?;
        channel.write_all(&ack).await?;
        local_apps::set_local_apps_refusal(root, None);
        let mut local = BufReader::new(relay);
        let mut remote = BufReader::new(channel);
        loop {
            let bytes = tokio::select! {
                result = line(&mut local) => result?,
                _ = remote.fill_buf() => anyhow::bail!("lost or unsolicited localhost reply"),
            };
            let Ok(call) = serde_json::from_slice::<LocalhostCall>(&bytes) else {
                send(local.get_mut(), refused()).await?;
                continue;
            };
            let closing = matches!(call, LocalhostCall::Shutdown {});
            send(remote.get_mut(), (home, call)).await?;
            let (sender, reply): (Peer, ProviderResponse) =
                serde_json::from_slice(&line(&mut remote).await?)?;
            ensure!(sender == runtime, "wrong localhost reply");
            send(local.get_mut(), reply).await?;
            if closing {
                return Ok(());
            }
        }
    }
    .await;
    let owner = provider_claims::ClaimOwner::Builtin("localhost");
    provider_claims::unregister(registry, &owner, "localhost").await?;
    result
}

// A 32 MiB file occupies up to four JSON bytes per byte plus framing.
const FRAME: u64 = 129 << 20;

pub(super) async fn line(input: &mut (impl io::AsyncBufRead + Unpin)) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input.take(FRAME).read_until(b'\n', &mut bytes).await?;
    ensure!(bytes.last() == Some(&b'\n'), "incomplete provider frame");
    Ok(bytes)
}

pub(super) async fn send(
    out: &mut (impl io::AsyncWrite + Unpin),
    value: impl serde::Serialize,
) -> Result<()> {
    let mut bytes = serde_json::to_vec(&value)?;
    bytes.push(b'\n');
    ensure!(bytes.len() as u64 <= FRAME, "oversized provider frame");
    Ok(out.write_all(&bytes).await?)
}

fn refused() -> ProviderResponse {
    ProviderResponse::Error {
        code: "localhost_refused".into(),
        message: "Local file request refused.".into(),
    }
}

async fn dispatch(bridge: &ProviderBridge, call: LocalhostCall) -> Result<ProviderResponse> {
    let request = serde_json::to_value(call)?;
    let path = request["path"].as_str().unwrap_or_default();
    if path.starts_with('/') || rooted_localhost_fs_path(Path::new(""), path).is_none() {
        return Ok(refused());
    }
    let reply = bridge.send_raw(&request).await?;
    let mut response: ProviderResponse = serde_json::from_value(reply)?;
    // A helper's OS error can name its private storage root.
    if let ProviderResponse::Error { message, .. } = &mut response {
        *message = "Local file operation failed.".into();
    }
    Ok(response)
}

pub(super) async fn serve(
    mut channel: UnixStream,
    home: Peer,
    runtime: Peer,
    root: &Path,
    bridge: &ProviderBridge,
) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut ack = vec![0; channel.read_u8().await? as usize];
        channel.read_exact(&mut ack).await?;
        ensure!(
            serde_json::from_slice::<Peer>(&ack)? == home,
            "wrong localhost publisher"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    local_apps::set_local_apps_refusal(root, None);
    let (input, mut output) = channel.split();
    let mut input = BufReader::new(input);
    loop {
        let (sender, call): (Peer, LocalhostCall) =
            serde_json::from_slice(&line(&mut input).await?)?;
        ensure!(sender == home, "wrong localhost request");
        if matches!(call, LocalhostCall::Shutdown {}) {
            return send(&mut output, (runtime, ProviderResponse::Ok { data: None })).await;
        }
        let reply = tokio::select! {
            result = tokio::time::timeout(Duration::from_secs(30), dispatch(bridge, call)) => result??,
            _ = input.fill_buf() => anyhow::bail!("lost channel or overlapping localhost calls"),
        };
        send(&mut output, (runtime, reply)).await?;
    }
}

struct ChainProxy(mpsc::Sender<(ChainCall, oneshot::Sender<ProviderResponse>)>);

#[async_trait::async_trait]
impl Provider for ChainProxy {
    fn schemes(&self) -> Vec<&'static str> {
        vec!["chain"]
    }

    fn name(&self) -> &'static str {
        "chain"
    }

    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::InvalidUri("expected a Chain call".into()))
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        let refused = |_| ProviderError::PermissionDenied("invalid Chain call".into());
        let lost = || ProviderError::Unavailable("Chain disconnected".into());
        let call = serde_json::from_value(request.clone()).map_err(refused)?;
        let (tx, rx) = oneshot::channel();
        self.0.send((call, tx)).await.map_err(|_| lost())?;
        serde_json::to_value(rx.await.map_err(|_| lost())?).map_err(|_| lost())
    }
}

impl Endpoint {
    pub(super) fn chain_stream(&self) -> Result<BufReader<UnixStream>> {
        let stream = self.stream.try_clone()?;
        stream.set_nonblocking(true)?;
        Ok(BufReader::new(UnixStream::from_std(stream)?))
    }

    pub(in crate::server_infra) async fn follow_chain(
        self,
        home: Peer,
        registry: &ProviderRegistry,
    ) -> Result<()> {
        let runtime = self.peer;
        Peer::check_pair(runtime, home)?;
        let mut stream = self.chain_stream()?;
        send(stream.get_mut(), ChainOpen::Chain { home }).await?;
        let ready = tokio::time::timeout(Duration::from_secs(30), line(&mut stream)).await??;
        #[cfg(all(test, feature = "product-bundle"))]
        if ready == b"null\n" && std::env::var_os("ELASTOS_TEST_RESTORE_HOME_CHAIN").is_some() {
            return crate::server_infra::managed_tests::registration::legacy_home().await;
        }
        let (sender, available): (Peer, bool) = serde_json::from_slice(&ready)?;
        ensure!(sender == runtime, "wrong Chain publisher");
        if !available {
            return Ok(());
        }
        let (tx, mut calls) = mpsc::channel(1);
        let proxy = Arc::new(ChainProxy(tx));
        registry.register_sub_provider("chain", proxy).await?;
        let result = async {
            loop {
                let (call, reply) = tokio::select! {
                    request = calls.recv() => match request {
                        Some(call) => call,
                        None => return Ok(()),
                    },
                    _ = stream.fill_buf() => anyhow::bail!("lost or unsolicited Chain reply"),
                };
                send(stream.get_mut(), (home, call)).await?;
                let (sender, response): (Peer, ProviderResponse) =
                    serde_json::from_slice(&line(&mut stream).await?)?;
                ensure!(sender == runtime, "wrong Chain reply");
                let _ = reply.send(response);
            }
        }
        .await;
        registry.unregister_sub_provider("chain").await?;
        result
    }
}

pub(super) async fn relay_chain(
    stream: &mut BufReader<UnixStream>,
    home: Peer,
    runtime: Peer,
    registry: &ProviderRegistry,
) -> Result<()> {
    send(stream.get_mut(), (runtime, true)).await?;
    loop {
        let (sender, call): (Peer, ChainCall) = serde_json::from_slice(&line(stream).await?)?;
        ensure!(sender == home, "wrong Chain caller");
        let request = serde_json::to_value(call)?;
        let result = tokio::select! {
            result = registry.send_raw("chain", &request) => result?,
            _ = stream.fill_buf() => anyhow::bail!("lost channel or overlapping Chain calls"),
        };
        let mut reply: ProviderResponse = serde_json::from_value(result)?;
        if let ProviderResponse::Error { message, .. } = &mut reply {
            *message = "Chain operation failed.".into();
        }
        send(stream.get_mut(), (runtime, reply)).await?;
    }
}
