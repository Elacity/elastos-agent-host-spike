//! One inherited stream per claim. Home keeps the normal resource and raw
//! interfaces. Runtime decodes the closed operation set before dispatch.
use anyhow::{ensure, Result};
use elastos_common::localhost::rooted_localhost_fs_path;
use elastos_runtime::provider::{
    bridge::{ProviderRequest, ProviderResponse},
    CapsuleProvider, ProviderBridge, ProviderRegistry,
};
use elastos_server::{
    local_apps,
    managed::{LocalhostCall, Peer},
    provider_claims,
};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::io::{self, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{unix::OwnedWriteHalf, UnixStream};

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
                result = read_frame(&mut local, FRAME, "localhost") => result?,
                _ = remote.fill_buf() => anyhow::bail!("lost or unsolicited localhost reply"),
            };
            let call = match serde_json::from_slice::<LocalhostCall>(&bytes) {
                Ok(call) => call,
                Err(error) => {
                    write_frame(local.get_mut(), schema_mismatch(error), FRAME, "localhost")
                        .await?;
                    continue;
                }
            };
            let closing = matches!(call, LocalhostCall::Shutdown {});
            write_frame(remote.get_mut(), (home, call), FRAME, "localhost").await?;
            let (sender, reply): (Peer, ProviderResponse) =
                serde_json::from_slice(&read_frame(&mut remote, FRAME, "localhost").await?)?;
            ensure!(sender == runtime, "wrong localhost reply");
            let success = matches!(reply, ProviderResponse::Ok { .. });
            write_frame(local.get_mut(), reply, FRAME, "localhost").await?;
            if closing {
                ensure!(success, "localhost shutdown failed");
                return Ok(());
            }
        }
    }
    .await;
    let owner = provider_claims::ClaimOwner::Builtin("localhost");
    if let Err(error) = provider_claims::unregister(registry, &owner, "localhost").await {
        tracing::warn!(%error, "Failed to withdraw localhost claim");
    }
    result
}

// A 32 MiB file occupies up to four JSON bytes per byte plus framing.
pub(super) const FRAME: u64 = 129 << 20;

async fn read_frame(
    input: &mut (impl io::AsyncBufRead + Unpin),
    limit: u64,
    service: &str,
) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input.take(limit).read_until(b'\n', &mut bytes).await?;
    ensure!(bytes.last() == Some(&b'\n'), "incomplete {service} frame");
    Ok(bytes)
}

async fn write_frame(
    out: &mut (impl io::AsyncWrite + Unpin),
    value: impl serde::Serialize,
    limit: u64,
    service: &str,
) -> Result<()> {
    out.write_all(&encode_frame(value, limit, service)?).await?;
    Ok(())
}

fn encode_frame(value: impl serde::Serialize, limit: u64, service: &str) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(&value)?;
    bytes.push(b'\n');
    ensure!(bytes.len() as u64 <= limit, "oversized {service} frame");
    Ok(bytes)
}

fn schema_mismatch(error: serde_json::Error) -> ProviderResponse {
    // Serde's error text can include request values and field names.
    const MESSAGE: &str = "LocalhostCall schema mismatch.";
    tracing::warn!(kind = ?error.classify(), line = error.line(), column = error.column(), "{MESSAGE}");
    ProviderResponse::Error {
        code: "localhost_schema_mismatch".into(),
        message: MESSAGE.into(),
    }
}

/// The only folders Runtime serves to Home: files of people, their agents and
/// their site. Sign-in records, wallets, keys and settings stay with Runtime.
pub(super) const HOME_ROOTS: [&str; 5] = ["Users", "UsersAI", "Local", "Public", "MyWebSite"];

async fn dispatch(bridge: &ProviderBridge, call: LocalhostCall) -> Result<ProviderResponse> {
    let path = match &call {
        LocalhostCall::Read { path, .. }
        | LocalhostCall::Write { path, .. }
        | LocalhostCall::List { path, .. }
        | LocalhostCall::Delete { path, .. }
        | LocalhostCall::Stat { path, .. }
        | LocalhostCall::Mkdir { path, .. }
        | LocalhostCall::Exists { path, .. } => path,
        LocalhostCall::Shutdown {} => anyhow::bail!("shutdown belongs to the relay"),
    };
    let served = rooted_localhost_fs_path(Path::new(""), path)
        .is_some_and(|file| HOME_ROOTS.iter().any(|root| file.starts_with(root)));
    if path.starts_with('/') || !served {
        return Ok(ProviderResponse::Error {
            code: "localhost_refused".into(),
            message: "Local file request refused.".into(),
        });
    }
    let mut response = match call {
        // Move the byte vector directly into the bridge. The helper treats
        // an omitted write token as the empty string.
        LocalhostCall::Write {
            path,
            token,
            content,
            append,
        } => {
            bridge
                .request(ProviderRequest::Write {
                    path,
                    token: token.unwrap_or_default(),
                    content,
                    append,
                })
                .await?
        }
        other => serde_json::from_value(bridge.send_raw(&serde_json::to_value(other)?).await?)?,
    };
    // Preserve the classes CapsuleProvider reads from OS errors while
    // keeping the helper's private storage root inside Runtime.
    if let ProviderResponse::Error { message, .. } = &mut response {
        *message = if message.contains("not found") || message.contains("No such file") {
            "not found"
        } else if message.contains("Permission denied") || message.contains("escapes") {
            "Permission denied"
        } else {
            "Local file operation failed."
        }
        .into();
    }
    Ok(response)
}

pub(super) async fn serve(
    mut channel: UnixStream,
    home: Peer,
    runtime: Peer,
    root: &Path,
    bridge: &ProviderBridge,
    limit: u64,
) -> Result<OwnedWriteHalf> {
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
    let (input, mut output) = channel.into_split();
    let mut input = BufReader::new(input);
    loop {
        let bytes = read_frame(&mut input, limit, "localhost").await?;
        let (sender, call) = match serde_json::from_slice::<(Peer, LocalhostCall)>(&bytes) {
            Ok(frame) => frame,
            Err(error) => {
                // Only a valid envelope from this Home can receive a refusal.
                let (sender, _): (Peer, serde::de::IgnoredAny) = serde_json::from_slice(&bytes)?;
                ensure!(sender == home, "wrong localhost request");
                write_frame(
                    &mut output,
                    (runtime, schema_mismatch(error)),
                    limit,
                    "localhost",
                )
                .await?;
                continue;
            }
        };
        drop(bytes);
        ensure!(sender == home, "wrong localhost request");
        if matches!(call, LocalhostCall::Shutdown {}) {
            return Ok(output);
        }
        let reply = tokio::select! {
            result = tokio::time::timeout(Duration::from_secs(30), dispatch(bridge, call)) => result??,
            _ = input.fill_buf() => anyhow::bail!("lost channel or overlapping localhost calls"),
        };
        write_frame(&mut output, (runtime, reply), limit, "localhost").await?;
    }
}

pub(super) async fn reply_shutdown(
    mut output: OwnedWriteHalf,
    runtime: Peer,
    shutdown: Result<()>,
) -> Result<()> {
    let reply = match &shutdown {
        Ok(()) => ProviderResponse::Ok { data: None },
        Err(_) => ProviderResponse::Error {
            code: "shutdown_failed".into(),
            message: "Local file service failed to stop.".into(),
        },
    };
    write_frame(&mut output, (runtime, reply), FRAME, "localhost").await?;
    shutdown
}

use super::Endpoint;
use elastos_runtime::provider::{
    dispatch::DispatchFence, Provider, ProviderError, ResourceRequest, ResourceResponse,
};
use elastos_server::managed::{ChainCall, ChainOpen, DidCall, DidOpen, ObjectCall, ObjectOpen};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

pub(in crate::server_infra) async fn line(
    input: &mut (impl io::AsyncBufRead + Unpin),
) -> Result<Vec<u8>> {
    read_frame(input, FRAME, "provider").await
}

pub(super) async fn send(
    out: &mut (impl io::AsyncWrite + Unpin),
    value: impl serde::Serialize,
) -> Result<()> {
    write_frame(out, value, FRAME, "provider").await
}

struct Request<C> {
    call: C,
    fence: Option<DispatchFence>,
    reply: oneshot::Sender<Result<Value, ProviderError>>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ChainFailure {
    ChainResolverChanged,
    ChainCallFailed,
}

type ChainReply = Result<ProviderResponse, ChainFailure>;

struct Proxy<C>(mpsc::Sender<Request<C>>);

#[async_trait::async_trait]
impl<C: Call> Provider for Proxy<C> {
    fn schemes(&self) -> Vec<&'static str> {
        vec![C::NAME]
    }

    fn name(&self) -> &'static str {
        C::NAME
    }

    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::InvalidUri(C::EXPECTED.into()))
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        self.send_raw_fenced(request, DispatchFence::current())
            .await
    }

    async fn send_raw_fenced(
        &self,
        request: &Value,
        fence: Option<DispatchFence>,
    ) -> Result<Value, ProviderError> {
        let refused = |_| ProviderError::PermissionDenied(format!("invalid {} call", C::LABEL));
        let lost = || ProviderError::Unavailable(format!("{} disconnected", C::LABEL));
        let call = serde_json::from_value(request.clone()).map_err(refused)?;
        let (tx, rx) = oneshot::channel();
        self.0
            .send(Request {
                call,
                fence,
                reply: tx,
            })
            .await
            .map_err(|_| lost())?;
        rx.await.map_err(|_| lost())?
    }
}

impl Endpoint {
    pub(in crate::server_infra) fn chain_stream(self) -> Result<BufReader<UnixStream>> {
        // Transfer ownership. A dup would share O_NONBLOCK with the endpoint.
        let stream = self.stream;
        stream.set_nonblocking(true)?;
        Ok(BufReader::new(UnixStream::from_std(stream)?))
    }

    pub(in crate::server_infra) async fn follow_chain(
        self,
        home: Peer,
        registry: &ProviderRegistry,
    ) -> Result<()> {
        self.follow::<ChainCall>(home, registry).await
    }

    pub(in crate::server_infra) async fn follow_did(
        self,
        home: Peer,
        registry: &ProviderRegistry,
    ) -> Result<()> {
        #[cfg(test)]
        crate::server_infra::managed_tests::did::prepare_probe()?;
        self.follow::<DidCall>(home, registry).await
    }

    pub(in crate::server_infra) async fn follow_object(
        self,
        home: Peer,
        registry: &ProviderRegistry,
    ) -> Result<()> {
        self.follow::<ObjectCall>(home, registry).await
    }

    async fn follow<C: Call>(self, home: Peer, registry: &ProviderRegistry) -> Result<()> {
        let runtime = self.peer;
        Peer::check_pair(runtime, home)?;
        let mut stream = self.chain_stream()?;
        send(stream.get_mut(), C::open(home)).await?;
        let ready = tokio::time::timeout(Duration::from_secs(30), line(&mut stream)).await??;
        #[cfg(all(test, feature = "product-bundle"))]
        if C::NAME == "chain"
            && ready == b"null\n"
            && std::env::var_os("ELASTOS_TEST_RESTORE_HOME_CHAIN").is_some()
        {
            return crate::server_infra::managed_tests::registration::legacy_home().await;
        }
        let (sender, available): (Peer, bool) = serde_json::from_slice(&ready)?;
        ensure!(sender == runtime, "wrong {} publisher", C::LABEL);
        if !available {
            return Ok(());
        }
        let (tx, mut calls) = mpsc::channel(1);
        let proxy = Arc::new(Proxy::<C>(tx));
        registry.register_sub_provider(C::NAME, proxy).await?;
        let result = async {
            loop {
                let Request { call, fence, reply } = tokio::select! {
                    request = calls.recv() => match request {
                        Some(call) => call,
                        None => return Ok(()),
                    },
                    _ = stream.fill_buf() => anyhow::bail!("lost or unsolicited {} reply", C::LABEL),
                };
                // Off can revoke a waiting call. Only the write owns the guard.
                if reply.is_closed() {
                    continue;
                }
                let frame = match encode_frame((home, call), FRAME, "provider") {
                    Ok(frame) => frame,
                    Err(error) => {
                        let _ = reply.send(Err(ProviderError::Provider(error.to_string())));
                        continue;
                    }
                };
                let guard = match fence {
                    Some(fence) => match fence.enter().await {
                        Ok(guard) => Some(guard),
                        Err(reason) => {
                            let _ = reply.send(Err(ProviderError::Provider(reason)));
                            continue;
                        }
                    },
                    None => None,
                };
                stream.get_mut().write_all(&frame).await?;
                drop(guard);
                let (sender, response): (Peer, C::Reply) =
                    serde_json::from_slice(&line(&mut stream).await?)?;
                ensure!(sender == runtime, "wrong {} reply", C::LABEL);
                let _ = reply.send(C::response(response));
            }
        }
        .await;
        // Each call set keeps a single Home owner for this proxy, so name
        // removal matches this registration until concurrent lifecycle needs
        // a token.
        registry.unregister_sub_provider(C::NAME).await?;
        result
    }
}

pub(super) trait Call:
    serde::de::DeserializeOwned + serde::Serialize + Send + 'static
{
    const NAME: &'static str;
    const LABEL: &'static str;
    const EXPECTED: &'static str;
    type Reply: serde::de::DeserializeOwned;

    fn open(home: Peer) -> impl serde::Serialize;
    fn response(reply: Self::Reply) -> Result<Value, ProviderError>;
}

impl Call for ChainCall {
    const NAME: &'static str = "chain";
    const LABEL: &'static str = "Chain";
    const EXPECTED: &'static str = "expected a Chain call";
    type Reply = ChainReply;

    fn open(home: Peer) -> impl serde::Serialize {
        ChainOpen::Chain { home }
    }

    fn response(reply: ChainReply) -> Result<Value, ProviderError> {
        let reply = reply.map_err(|failure| {
            let code = match failure {
                ChainFailure::ChainResolverChanged => "chain_resolver_changed",
                ChainFailure::ChainCallFailed => "chain_call_failed",
            };
            ProviderError::Provider(code.into())
        })?;
        value(reply)
    }
}

impl Call for DidCall {
    const NAME: &'static str = "did";
    const LABEL: &'static str = "provider";
    const EXPECTED: &'static str = "expected a typed provider call";
    type Reply = ProviderResponse;

    fn open(home: Peer) -> impl serde::Serialize {
        DidOpen::Did { home }
    }

    fn response(reply: ProviderResponse) -> Result<Value, ProviderError> {
        value(reply)
    }
}

fn value(reply: ProviderResponse) -> Result<Value, ProviderError> {
    serde_json::to_value(reply).map_err(|error| ProviderError::Provider(error.to_string()))
}

/// Library's answers keep their own code and text. They are written for the
/// person who asked, and the helper sent them to Home directly before.
impl Call for ObjectCall {
    const NAME: &'static str = "object";
    const LABEL: &'static str = "Library";
    const EXPECTED: &'static str = "expected a Library call";
    type Reply = Value;

    fn open(home: Peer) -> impl serde::Serialize {
        ObjectOpen::Object { home }
    }

    fn response(reply: Value) -> Result<Value, ProviderError> {
        Ok(reply)
    }
}

pub(in crate::server_infra) async fn relay_chain(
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
            result = registry.send_raw("chain", &request) => result,
            _ = stream.fill_buf() => anyhow::bail!("lost channel or overlapping Chain calls"),
        };
        // Withdraw a lost provider. A failed call on a live provider gets
        // one reply and is never replayed.
        let reply: ChainReply = match result {
            Err(error)
                if matches!(&error, ProviderError::NoProvider(_))
                    || elastos_runtime::provider::is_chain_off(&error)
                    || elastos_runtime::provider::is_bridge_transport_failure(&error) =>
            {
                return Err(error.into());
            }
            Err(ProviderError::Provider(code)) if code == "chain_resolver_changed" => {
                Err(ChainFailure::ChainResolverChanged)
            }
            Err(_) => Err(ChainFailure::ChainCallFailed),
            Ok(value) => serde_json::from_value(value).map_err(|_| ChainFailure::ChainCallFailed),
        };
        send(stream.get_mut(), (runtime, reply)).await?;
    }
}

pub(super) async fn relay<C: Call>(
    stream: &mut BufReader<UnixStream>,
    home: Peer,
    runtime: Peer,
    registry: &ProviderRegistry,
) -> Result<()> {
    send(stream.get_mut(), (runtime, true)).await?;
    loop {
        let (sender, call): (Peer, C) = serde_json::from_slice(&line(stream).await?)?;
        ensure!(sender == home, "wrong provider caller");
        let request = serde_json::to_value(call)?;
        let result = tokio::select! {
            result = registry.send_raw(C::NAME, &request) => result?,
            _ = stream.fill_buf() => anyhow::bail!("lost channel or overlapping provider calls"),
        };
        let mut reply: ProviderResponse = serde_json::from_value(result)?;
        if let ProviderResponse::Error { message, .. } = &mut reply {
            *message = format!("{} operation failed.", C::NAME);
        }
        send(stream.get_mut(), (runtime, reply)).await?;
    }
}
