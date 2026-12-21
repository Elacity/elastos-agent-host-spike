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
                result = line(&mut local, FRAME) => result?,
                _ = remote.fill_buf() => anyhow::bail!("lost or unsolicited localhost reply"),
            };
            let call = match serde_json::from_slice::<LocalhostCall>(&bytes) {
                Ok(call) => call,
                Err(error) => {
                    send(local.get_mut(), schema_mismatch(error), FRAME).await?;
                    continue;
                }
            };
            let closing = matches!(call, LocalhostCall::Shutdown {});
            send(remote.get_mut(), (home, call), FRAME).await?;
            let (sender, reply): (Peer, ProviderResponse) =
                serde_json::from_slice(&line(&mut remote, FRAME).await?)?;
            ensure!(sender == runtime, "wrong localhost reply");
            let success = matches!(reply, ProviderResponse::Ok { .. });
            send(local.get_mut(), reply, FRAME).await?;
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

async fn line(input: &mut (impl io::AsyncBufRead + Unpin), limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input.take(limit).read_until(b'\n', &mut bytes).await?;
    ensure!(bytes.last() == Some(&b'\n'), "incomplete localhost frame");
    Ok(bytes)
}

async fn send(
    out: &mut (impl io::AsyncWrite + Unpin),
    value: impl serde::Serialize,
    limit: u64,
) -> Result<()> {
    let mut bytes = serde_json::to_vec(&value)?;
    bytes.push(b'\n');
    ensure!(bytes.len() as u64 <= limit, "oversized localhost frame");
    Ok(out.write_all(&bytes).await?)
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
    if path.starts_with('/') || rooted_localhost_fs_path(Path::new(""), path).is_none() {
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
        let bytes = line(&mut input, limit).await?;
        let (sender, call) = match serde_json::from_slice::<(Peer, LocalhostCall)>(&bytes) {
            Ok(frame) => frame,
            Err(error) => {
                // Only a valid envelope from this Home can receive a refusal.
                let (sender, _): (Peer, serde::de::IgnoredAny) = serde_json::from_slice(&bytes)?;
                ensure!(sender == home, "wrong localhost request");
                send(&mut output, (runtime, schema_mismatch(error)), limit).await?;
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
        send(&mut output, (runtime, reply), limit).await?;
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
    send(&mut output, (runtime, reply), FRAME).await?;
    shutdown
}
