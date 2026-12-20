//! The one provider-invoke exchange on a Carrier peer stream: the request
//! line, the reply bound that applies to it, and the bounded reply read. A
//! backend supplies stream primitives; this module owns the complete exchange.

use super::{
    carrier_answer_read_error, carrier_provider_invoke_line, carrier_provider_invoke_result,
    carrier_provider_response_timeout, peer_route, read_budgeted_reply, read_peer_line,
    CarrierProviderResponseTimeout, CarrierTransportFailure, ProviderInvocation, ProviderTransfer,
    CARRIER_BOUNDED_INVOKE_MAX_RESPONSE_BYTES, CARRIER_PROVIDER_REPLY_MAX_BYTES,
    CARRIER_PROVIDER_REPLY_WAIT, CARRIER_REPLY_BUDGET,
};
use anyhow::{Context, Result};
use std::time::Duration;
use tokio::io::AsyncWriteExt as _;
use tokio::io::BufReader;

/// Every backend exchanges provider messages through this policy-owned path.
pub(super) async fn exchange<B: peer_route::CarrierPeerRoute>(
    client: &B::Client,
    invocation: &ProviderInvocation,
    request: serde_json::Value,
) -> Result<serde_json::Value> {
    let (whole_content, reply_bound) = provider_reply_bound(invocation, &request);
    if whole_content && STAGED.try_with(|_| ()).is_ok() {
        return stream_content::<B>(client, &request).await;
    }
    // The request line is checked against the peer request limit before
    // any stream opens.
    let bytes = carrier_provider_invoke_line(invocation, request)?;
    let (mut send, recv) = B::open(client).await.context(CarrierTransportFailure)?;
    send.write_all(&bytes)
        .await
        .context(CarrierTransportFailure)?;
    B::finish(&mut send)
        .await
        .context(CarrierTransportFailure)?;
    // Keep the path observed after this request was written. Publish it
    // only after a valid reply so failed attempts cannot prove a journey.
    let request_used_relay = B::selected_path_is_relay(client);
    // A peer that accepts the stream and never answers fails its candidate
    // instead of stalling the fan-out. Model runs keep the hosted model
    // stream ceiling.
    let reply_wait = if invocation.target == "model" {
        CARRIER_PROVIDER_REPLY_WAIT
    } else {
        carrier_provider_response_timeout()
    };
    // A read that ran out of time is typed, so the fan-out can report
    // "timed out" apart from a transport failure.
    let timed_out = |error: anyhow::Error| {
        tracing::debug!(
            peer = %B::client_peer(client),
            op = %invocation.op,
            timeout_secs = reply_wait.as_secs(),
            "Carrier provider response read timed out"
        );
        error.context(CarrierProviderResponseTimeout {
            op: invocation.op.clone(),
            timeout_secs: reply_wait.as_secs(),
        })
    };
    let result = read_provider_reply(recv, reply_bound, reply_wait, timed_out).await?;
    if let Some(relay) = request_used_relay {
        tracing::debug!(
            target: "elastos_carrier_path",
            route = if relay { "relay" } else { "direct" },
            operation = %invocation.op,
            provider = %invocation.target,
            "Carrier provider request completed"
        );
    }
    Ok(result)
}

// Only this invocation owns the anonymous file. No path or handle crosses
// the provider JSON boundary. Cancellation drops the file with the future.
tokio::task_local! {
    static STAGED: std::cell::RefCell<Option<tokio::fs::File>>;
}

pub(crate) async fn fetch_peer_content(
    fetch: impl std::future::Future<Output = Result<serde_json::Value, super::ProviderError>>,
) -> Result<(serde_json::Value, Option<tokio::fs::File>), super::ProviderError> {
    STAGED
        .scope(Default::default(), async {
            let reply = fetch.await?;
            Ok((reply, STAGED.with(|file| file.take())))
        })
        .await
}

async fn stream_content<B: peer_route::CarrierPeerRoute>(
    client: &B::Client,
    request: &serde_json::Value,
) -> Result<serde_json::Value> {
    use super::file_transfer::IDLE_TIMEOUT;
    let cid = request["cid"].as_str().context("Missing content ID.")?;
    let limit = elastos_common::MAX_WHOLE_CONTENT_BYTES as u64;
    let max = match request.get("whole_max_bytes") {
        None => limit,
        Some(n) => n
            .as_u64()
            .filter(|n| (1..=limit).contains(n))
            .context("Invalid file size limit.")?,
    };
    let _capacity = super::acquire_staging_slots(B::client_key(client)).await?;
    let (mut send, mut recv) = tokio::time::timeout(IDLE_TIMEOUT, B::open(client))
        .await
        .context(CarrierTransportFailure)?
        .context(CarrierTransportFailure)?;
    let mut file =
        tokio::fs::File::from_std(tokio::task::spawn_blocking(tempfile::tempfile).await??);
    let mut answer = serde_json::json!({"status":"ok","data":{"cid":cid}});
    let (size, hash) = if let Some(nonce) = request.get("serve_nonce") {
        let (result, receipt) =
            signed_stream(&mut send, &mut recv, &mut file, cid, max, nonce).await?;
        answer["_runtime_serve_receipt"] = receipt;
        result
    } else {
        super::request_content_stream(&mut send, &mut recv, &mut file, cid, max).await?
    };
    let Some(file) = crate::content::verified_peer_file(cid, file, hash).await? else {
        return Ok(serde_json::json!({"status":"error","code":"cid_mismatch","bytes":size}));
    };
    STAGED.with(|slot| slot.replace(Some(file)));
    Ok(answer)
}

// A receipt request adds one signed JSON line after the raw body. Isolate
// exactly the declared body so the normal receiver still checks every byte.
async fn signed_stream(
    send: &mut (impl tokio::io::AsyncWrite + Unpin),
    recv: &mut (impl tokio::io::AsyncRead + Unpin),
    file: &mut (impl tokio::io::AsyncWrite + Unpin),
    cid: &str,
    max: u64,
    nonce: &serde_json::Value,
) -> Result<((u64, [u8; 32]), serde_json::Value)> {
    use super::file_transfer::IDLE_TIMEOUT;
    use tokio::{io::AsyncReadExt, time::timeout};
    super::validate_content_cid(cid).map_err(anyhow::Error::msg)?;
    let msg =
        serde_json::json!({"op":"content_stream","cid":cid,"max_bytes":max,"serve_nonce":nonce});
    timeout(IDLE_TIMEOUT, super::write_json_line(send, &msg)).await??;
    timeout(IDLE_TIMEOUT, send.shutdown()).await??;
    let len = timeout(Duration::from_secs(65), recv.read_u64()).await??;
    let prefix = len.to_be_bytes();
    let mut body = prefix.as_slice().chain((&mut *recv).take(len));
    let result = super::receive_content_stream(&mut body, file, max).await?;
    let mut receipt = Vec::new();
    timeout(IDLE_TIMEOUT, recv.take(4097).read_to_end(&mut receipt)).await??;
    anyhow::ensure!(
        receipt.len() <= 4096 && receipt.ends_with(b"\n"),
        "Invalid file receipt."
    );
    Ok((result, serde_json::from_slice(&receipt)?))
}

/// File transfers use the binary stream. Legacy JSON, paths and ranges all
/// use the small line limit, independent of the requested file size.
fn provider_reply_bound(
    invocation: &ProviderInvocation,
    request: &serde_json::Value,
) -> (bool, Option<u64>) {
    let bounded = request.get("bounded_read") == Some(&serde_json::Value::Bool(true));
    let fetch = invocation.target == "content" && invocation.op == "fetch";
    let whole_content = fetch
        && !bounded
        && invocation.range.is_none()
        && request.get("range").is_none()
        && request.get("path").is_none_or(|path| path == "");
    let reply_bound = if invocation.target == crate::collaboration_history::HISTORY_PROVIDER
        && invocation.op == "read"
        && invocation.transfer == ProviderTransfer::Json
    {
        Some(crate::collaboration_history::MAX_HISTORY_CARRIER_REPLY_BYTES as u64)
    } else if invocation.target == crate::collaboration_transport::SHARED_PROVIDER
        && invocation.op == "deliver"
        && invocation.transfer == ProviderTransfer::Json
    {
        Some(crate::collaboration_transport::MAX_SHARED_CARRIER_REPLY_BYTES as u64)
    } else if bounded || fetch {
        Some(CARRIER_BOUNDED_INVOKE_MAX_RESPONSE_BYTES)
    } else {
        None
    };
    (whole_content, reply_bound)
}

// Serialize directly into a capped slice, reserving one byte for LF.
pub(super) fn legacy_content_line(value: &serde_json::Value) -> Vec<u8> {
    let cap = CARRIER_BOUNDED_INVOKE_MAX_RESPONSE_BYTES as usize;
    let mut line = vec![0; cap];
    let mut writer = std::io::Cursor::new(&mut line[..cap - 1]);
    if serde_json::to_writer(&mut writer, value).is_err() {
        return b"{\"ok\":false,\"code\":\"content_too_large\",\"error\":\"Update Home to get this file.\"}\n".to_vec();
    }
    let len = writer.position() as usize;
    line[len] = b'\n';
    line.truncate(len + 1);
    line
}

async fn read_provider_reply<R: tokio::io::AsyncRead + Unpin>(
    recv: R,
    reply_bound: Option<u64>,
    reply_wait: Duration,
    timed_out: impl FnOnce(anyhow::Error) -> anyhow::Error,
) -> Result<serde_json::Value> {
    let mut reader = BufReader::new(recv);
    let (line, _budget) = if let Some(limit) = reply_bound {
        let line = read_peer_line(&mut reader, limit, reply_wait).await;
        (line, None)
    } else {
        match read_budgeted_reply(
            &mut reader,
            CARRIER_PROVIDER_REPLY_MAX_BYTES,
            reply_wait,
            &CARRIER_REPLY_BUDGET,
        )
        .await
        {
            Ok((line, permit)) => (Ok(line), permit),
            Err(err) => (Err(err), None),
        }
    };
    let line = line.map_err(|error| {
        let timed_out_read = error.kind() == std::io::ErrorKind::TimedOut;
        let error = carrier_answer_read_error(error);
        if timed_out_read {
            timed_out(error)
        } else {
            error
        }
    })?;
    // Both readers reject oversize lines before returning. A shorter line
    // without its terminator means the peer ended the stream early.
    if !line.ends_with('\n') {
        return Err(carrier_answer_read_error(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "Carrier peer closed stream before completing reply",
        )));
    }
    let response: serde_json::Value = serde_json::from_str(line.trim())?;
    carrier_provider_invoke_result(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_content_fetch_caps_legacy_reply() {
        let invocation = ProviderInvocation {
            source: "carrier-availability".into(),
            target: "content".into(),
            op: "fetch".into(),
            request: serde_json::json!({"op":"fetch"}),
            transfer: ProviderTransfer::Stream,
            range: None,
            progress: None,
            transport: super::super::ProviderInvocationTransport::Local,
        };
        let (_, bound) = provider_reply_bound(&invocation, &invocation.request);
        assert_eq!(bound, Some(CARRIER_BOUNDED_INVOKE_MAX_RESPONSE_BYTES));
    }

    #[tokio::test]
    async fn legacy_reply_limit_plus_one() {
        let limit = CARRIER_BOUNDED_INVOKE_MAX_RESPONSE_BYTES;
        let encode = |n| legacy_content_line(&serde_json::Value::String("x".repeat(n)));
        assert_eq!(encode(limit as usize - 3).len() as u64, limit);
        let refused: serde_json::Value =
            serde_json::from_slice(&encode(limit as usize - 2)).unwrap();
        assert_eq!(refused["code"], "content_too_large");
        let line = vec![b'x'; limit as usize + 1];
        let err = read_provider_reply(&line[..], Some(limit), Duration::from_secs(1), |e| e)
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "The reply exceeds 131072 bytes.");
        let mut frame = vec![0; 8 + 4097];
        frame[8..].fill(b'\n');
        let (mut tx, mut rx, mut file) = (Vec::new(), frame.as_slice(), Vec::new());
        let nonce = serde_json::json!("1234567890abcdef1234567890abcdef");
        let read = signed_stream(&mut tx, &mut rx, &mut file, "testfile", 1, &nonce).await;
        assert_eq!(read.unwrap_err().to_string(), "Invalid file receipt.");
    }

    #[tokio::test]
    async fn incomplete_provider_reply_is_a_transport_failure() {
        for bound in [None, Some(128)] {
            for bytes in [b"".as_slice(), b"{", b"{\"ok\":true,\"result\":{}}"] {
                let error = read_provider_reply(bytes, bound, Duration::from_secs(1), |err| err)
                    .await
                    .unwrap_err();
                assert!(
                    error.downcast_ref::<CarrierTransportFailure>().is_some(),
                    "bound={bound:?}, bytes={bytes:?}: {error:?}"
                );
                assert_eq!(
                    error.downcast_ref::<std::io::Error>().unwrap().kind(),
                    std::io::ErrorKind::UnexpectedEof
                );
            }
        }
    }

    #[tokio::test]
    async fn complete_provider_reply_and_true_oversize_keep_their_meaning() {
        for bound in [None, Some(128)] {
            let response = read_provider_reply(
                b"{\"ok\":true,\"result\":{\"status\":\"ok\"}}\n".as_slice(),
                bound,
                Duration::from_secs(1),
                |err| err,
            )
            .await
            .unwrap();
            assert_eq!(response["status"], "ok");
        }
        let error = read_provider_reply(
            b"xxxxxxxxx".as_slice(),
            Some(8),
            Duration::from_secs(1),
            |err| err,
        )
        .await
        .unwrap_err();
        assert!(error.downcast_ref::<CarrierTransportFailure>().is_none());
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::InvalidData
        );
        assert!(error.to_string().contains("exceeds 8 bytes"), "{error}");
    }
}
