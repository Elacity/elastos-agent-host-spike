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
    let again = STAGED.try_with(|_| request.clone()).ok();
    match (
        exchange_once::<B>(client, invocation, request, false).await,
        again,
    ) {
        // Before 3.0 a Home sent a whole file only as one reply. It comes
        // out of the shared reply budget, and the caller checks its CID.
        (Err(error), Some(request)) if error.is::<NoFileStream>() => {
            exchange_once::<B>(client, invocation, request, true).await
        }
        (done, _) => done,
    }
}

async fn exchange_once<B: peer_route::CarrierPeerRoute>(
    client: &B::Client,
    invocation: &ProviderInvocation,
    request: serde_json::Value,
    one_reply: bool,
) -> Result<serde_json::Value> {
    let (whole_content, reply_bound) = provider_reply_bound(invocation, &request);
    if whole_content && !one_reply && STAGED.try_with(|_| ()).is_ok() {
        return stream_content::<B>(client, &request).await;
    }
    let reply_bound = reply_bound.filter(|_| !one_reply);
    // The request line is checked against the peer request limit before
    // any stream opens.
    let bytes = carrier_provider_invoke_line(invocation, request)?;
    let (mut send, recv) = B::open(client).await.context(CarrierTransportFailure)?;
    super::write_in_time(&mut send, &bytes)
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
    let result = read_provider_reply(
        recv,
        (&invocation.target, &invocation.op),
        reply_bound,
        reply_wait,
        timed_out,
    )
    .await?;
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

/// The other Home runs a version without the file stream.
#[derive(Debug)]
struct NoFileStream;

impl std::fmt::Display for NoFileStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(say!("server.the_other_home_does_not_know_the_file_stream"))
    }
}

impl std::error::Error for NoFileStream {}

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
    let cid = request["cid"]
        .as_str()
        .context(say!("server.missing_content_id"))?;
    let limit = elastos_common::MAX_WHOLE_CONTENT_BYTES as u64;
    let max = match request.get("whole_max_bytes") {
        None => limit,
        Some(n) => n
            .as_u64()
            .filter(|n| (1..=limit).contains(n))
            .context(say!("server.invalid_file_size_limit"))?,
    };
    let _capacity = super::acquire_staging_slots(B::client_key(client)).await?;
    let (mut send, mut recv) = tokio::time::timeout(IDLE_TIMEOUT, B::open(client))
        .await
        .context(CarrierTransportFailure)?
        .context(CarrierTransportFailure)?;
    let mut file =
        tokio::fs::File::from_std(tokio::task::spawn_blocking(tempfile::tempfile).await??);
    let mut answer = serde_json::json!({"status":"ok","data":{"cid":cid}});
    #[cfg(test)]
    let mut measured = FileWriter::new(&mut file, None);
    #[cfg(not(test))]
    let sink = &mut file;
    #[cfg(test)]
    let sink = &mut measured;
    let ((size, hash), receipt) =
        transfer_file(&mut send, &mut recv, &mut *sink, cid, max, request).await?;
    #[cfg(test)]
    {
        answer["_test_peak_write"] = sink.peak.into();
    }
    if let Some(receipt) = receipt {
        answer["_runtime_serve_receipt"] = receipt;
    }
    if request["path"]
        .as_str()
        .is_some_and(|path| !path.is_empty())
    {
        // A folder CID identifies the tree. The consumer checks the file
        // against its manifest, never against the folder's CID.
        use tokio::io::AsyncSeekExt;
        file.rewind().await?;
    } else {
        let Some(verified) = crate::content::verified_peer_file(cid, file, hash).await? else {
            return Ok(serde_json::json!({"status":"error","code":"cid_mismatch","bytes":size}));
        };
        file = verified;
    }
    STAGED.with(|slot| slot.replace(Some(file)));
    Ok(answer)
}

type Decision = std::sync::OnceLock<super::CarrierProviderDecision>;
pub(super) struct FileWriter<'a, W> {
    pub(super) inner: &'a mut W,
    decision: Option<&'a Decision>,
    #[cfg(test)]
    peak: usize,
}

impl<'a, W> FileWriter<'a, W> {
    pub(super) fn new(inner: &'a mut W, decision: Option<&'a Decision>) -> Self {
        Self {
            inner,
            decision,
            #[cfg(test)]
            peak: 0,
        }
    }
}

impl<W: tokio::io::AsyncWrite + Unpin> tokio::io::AsyncWrite for FileWriter<'_, W> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        bytes: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        // A typed refusal replaces the primitive's generic error line.
        // Only the common finish hook writes that decision to the peer.
        if self.decision.is_some_and(|code| code.get().is_some()) {
            return std::task::Poll::Ready(Ok(bytes.len()));
        }
        #[cfg(test)]
        {
            self.peak = self.peak.max(bytes.len());
        }
        std::pin::Pin::new(&mut *self.inner).poll_write(cx, bytes)
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut *self.inner).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut *self.inner).poll_shutdown(cx)
    }
}

// The holder has 60 s to prepare, the reader waits 65 s for the header.
// Each subsequent operation has a separate 30 s idle deadline.
async fn transfer_file(
    send: &mut (impl tokio::io::AsyncWrite + Unpin),
    recv: &mut (impl tokio::io::AsyncRead + Unpin),
    file: &mut (impl tokio::io::AsyncWrite + Unpin),
    cid: &str,
    max: u64,
    request: &serde_json::Value,
) -> Result<((u64, [u8; 32]), Option<serde_json::Value>)> {
    use super::file_transfer::IDLE_TIMEOUT;
    use tokio::{io::AsyncReadExt, time::timeout};
    super::validate_content_cid(cid).map_err(anyhow::Error::msg)?;
    let mut msg = serde_json::json!({"op":"content_stream","cid":cid,"max_bytes":max});
    if let Some(path) = request.get("path") {
        super::validate_carrier_content_path(
            path.as_str().context(say!("server.invalid_folder_path"))?,
        )
        .map_err(anyhow::Error::msg)?;
        msg["path"] = path.clone();
    }
    // The right of a pool's member to this copy: nothing else admits it before
    // the item is on sale.
    if let Some(grant) = request.get("mint_replica") {
        msg["mint_replica"] = grant.clone();
    }
    let nonce = request["serve_nonce"].as_str();
    if let Some(nonce) = nonce {
        msg["serve_nonce"] = nonce.into();
    }
    let mut line = serde_json::to_vec(&msg)?;
    line.push(b'\n');
    anyhow::ensure!(
        line.len() as u64 <= super::CARRIER_PEER_REQUEST_MAX_BYTES,
        say!("server.the_file_request_exceeds_carrier_peer_request"),
        carrier_peer_request_max_bytes = super::CARRIER_PEER_REQUEST_MAX_BYTES
    );
    let exchange = async {
        timeout(IDLE_TIMEOUT, send.write_all(&line)).await??;
        timeout(IDLE_TIMEOUT, send.shutdown()).await??;
        let len = timeout(Duration::from_secs(65), recv.read_u64()).await??;
        let prefix = len.to_be_bytes();
        if prefix[0] == b'{' {
            let mut line = prefix.to_vec();
            timeout(IDLE_TIMEOUT, recv.take(16385 - 8).read_to_end(&mut line)).await??;
            anyhow::ensure!(
                line.len() <= 16384 && line.ends_with(b"\n"),
                say!("server.invalid_file_refusal")
            );
            let answer = serde_json::from_slice(&line)?;
            if let Some(decision) = super::CarrierProviderDecision::from_response(&answer) {
                if decision.code == super::CARRIER_CONTENT_BUSY {
                    return Err(anyhow::Error::new(decision)
                        .context(say!("server.the_other_home_is_busy_sending_content_try")));
                }
                return Err(anyhow::Error::new(decision));
            }
            if answer["error"] == "unknown op" {
                return Err(NoFileStream.into());
            }
            anyhow::bail!(say!("server.the_other_home_could_not_send_the_content"));
        }
        if len > max {
            return Err(anyhow::Error::new(super::CarrierProviderDecision {
                code: super::CARRIER_CONTENT_TOO_LARGE,
            }));
        }
        let mut body = prefix.as_slice().chain((&mut *recv).take(len));
        let result = super::receive_content_stream(&mut body, file, max)
            .await
            .map_err(|err| {
                if body.get_ref().1.limit() > 0 && !err.is::<std::io::Error>() {
                    err.context(CarrierTransportFailure)
                } else {
                    err
                }
            })?;
        let mut receipt = Vec::new();
        let cap = if nonce.is_some() { 4096 } else { 0 };
        timeout(IDLE_TIMEOUT, recv.take(cap + 1).read_to_end(&mut receipt)).await??;
        // A holder can finish the file without signing it. Check the CID
        // before classifying the missing countersignature.
        if receipt.is_empty() {
            return Ok((result, None));
        }
        anyhow::ensure!(nonce.is_some(), "Content exceeds its declared size");
        anyhow::ensure!(
            receipt.len() <= 4096 && receipt.ends_with(b"\n"),
            say!("server.invalid_file_receipt")
        );
        Ok((result, Some(serde_json::from_slice(&receipt)?)))
    };
    exchange.await.map_err(|error| {
        if error.is::<tokio::time::error::Elapsed>() {
            error.context(CarrierTransportFailure)
        } else {
            match error.downcast::<std::io::Error>() {
                Ok(io) => carrier_answer_read_error(io),
                Err(other) => other,
            }
        }
    })
}

/// File transfers use the binary stream. Legacy JSON and ranges all
/// use the small line limit, independent of the requested file size.
fn provider_reply_bound(
    invocation: &ProviderInvocation,
    request: &serde_json::Value,
) -> (bool, Option<u64>) {
    let bounded = request.get("bounded_read") == Some(&serde_json::Value::Bool(true));
    let fetch = invocation.target == "content" && invocation.op == "fetch";
    let whole_content =
        fetch && !bounded && invocation.range.is_none() && request.get("range").is_none();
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
    } else if let Some(bound) = super::person_move_reply_bound(&invocation.target) {
        Some(bound)
    } else if bounded || fetch {
        Some(CARRIER_BOUNDED_INVOKE_MAX_RESPONSE_BYTES)
    } else {
        None
    };
    (whole_content, reply_bound)
}

pub(super) fn legacy_content_line(value: &serde_json::Value) -> Vec<u8> {
    content_line(value, || {
        say!("server.this_file_is_too_large_for_a_single_reply").into()
    })
}

pub(super) fn says_too_large(line: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(line)
        .is_ok_and(|answer| answer["code"] == super::CARRIER_CONTENT_TOO_LARGE)
}

// For a range or metadata read, only the reply is known to exceed the cap.
// Report the same limit as read_peer_line even when the holder catches it first.
pub(super) fn bounded_content_line(value: &serde_json::Value) -> Vec<u8> {
    content_line(value, || {
        format!(
            say!("server.the_reply_exceeds_carrier_bounded_invoke_max"),
            CARRIER_BOUNDED_INVOKE_MAX_RESPONSE_BYTES = CARRIER_BOUNDED_INVOKE_MAX_RESPONSE_BYTES
        )
    })
}

// Serialize directly into a capped slice, reserving one byte for LF.
fn content_line(value: &serde_json::Value, overflow: impl FnOnce() -> String) -> Vec<u8> {
    let cap = CARRIER_BOUNDED_INVOKE_MAX_RESPONSE_BYTES as usize;
    let mut line = vec![0; cap];
    let mut writer = std::io::Cursor::new(&mut line[..cap - 1]);
    if serde_json::to_writer(&mut writer, value).is_err() {
        let refusal = serde_json::json!({
            "ok": false, "code": super::CARRIER_CONTENT_TOO_LARGE, "error": overflow()
        });
        return format!("{refusal}\n").into_bytes();
    }
    let len = writer.position() as usize;
    line[len] = b'\n';
    line.truncate(len + 1);
    line
}

async fn read_provider_reply<R: tokio::io::AsyncRead + Unpin>(
    recv: R,
    asked: (&str, &str),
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
    carrier_provider_invoke_result(asked.0, asked.1, response)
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
        for path in ["", "Covers/myFiles: 1 🌎?x#y", "[::1]/UPPER", "MixedCase"] {
            let (stream, _) = provider_reply_bound(&invocation, &serde_json::json!({"path":path}));
            assert!(stream);
            assert!(
                !provider_reply_bound(
                    &invocation,
                    &serde_json::json!({"path":path,"bounded_read":true})
                )
                .0
            );
        }
        let (_, bound) = provider_reply_bound(&invocation, &invocation.request);
        assert_eq!(bound, Some(CARRIER_BOUNDED_INVOKE_MAX_RESPONSE_BYTES));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn staged_get_imports_by_file_and_pins_only_exact_bytes() {
        use super::super::{
            tests, ProviderCarrierInvoker, ProviderCarrierRoute, ProviderError, ProviderRegistry,
        };
        use serde_json::{json, Value};
        struct FilePeer;
        #[async_trait::async_trait]
        impl ProviderCarrierInvoker for FilePeer {
            async fn invoke_carrier_provider(
                &self,
                _: &ProviderCarrierRoute,
                _: &ProviderInvocation,
                request: Value,
            ) -> Result<Value, ProviderError> {
                if request["cid"] == tests::raw_bytes_cid(b"large!") {
                    let mut file = tempfile::tempfile()?;
                    file.set_len(crate::content::HOME_SHARED_CONTENT_MAX_BYTES as u64 + 1)?;
                    std::io::Seek::rewind(&mut file)?;
                    STAGED.with(|slot| slot.replace(Some(tokio::fs::File::from_std(file))));
                    return Ok(json!({"status":"ok","data":{}}));
                }
                let mut file = tempfile::tempfile().unwrap();
                std::io::Write::write_all(&mut file, b"shared").unwrap();
                std::io::Seek::rewind(&mut file).unwrap();
                STAGED.with(|slot| slot.replace(Some(tokio::fs::File::from_std(file))));
                Ok(json!({"status":"ok","data":{}}))
            }
        }
        let home = tempfile::tempdir().unwrap();
        let registry = std::sync::Arc::new(ProviderRegistry::new());
        let ipfs = tests::register_shared_content_receiver(&registry, home.path()).await;
        registry
            .set_carrier_invoker(std::sync::Arc::new(FilePeer))
            .await;
        let (file, transfer, _) = super::super::fetch_content_via_carrier_provider_invocation(
            &registry,
            "peer",
            "",
            &tests::raw_bytes_cid(b"shared"),
            "",
            None,
            super::super::ContentAsk::Plain,
        )
        .await
        .unwrap();
        let (reply, staged) = crate::content::receive_file(
            super::super::carrier_fetch_success_response(file, "peer", transfer, true, &[], 0),
        )
        .await
        .unwrap();
        assert!(reply.pointer("/data/data").is_none());
        assert_eq!(staged.unwrap().metadata().await.unwrap().len(), 6);
        use crate::content::{get_shared_content_from_peer, SharedContentGet};
        for (bytes, expected) in [
            (b"other!".as_slice(), SharedContentGet::Mismatch),
            (b"large!", SharedContentGet::TooLarge),
            (b"shared", SharedContentGet::Local),
        ] {
            let cid = tests::raw_bytes_cid(bytes);
            let result = get_shared_content_from_peer(
                &registry,
                tests::for_ann(home.path()),
                "peer",
                &cid,
                "File: 🌎",
                Duration::from_secs(5),
            )
            .await
            .unwrap();
            assert_eq!(result, expected);
            assert_eq!(
                ipfs.pinned.lock().unwrap().contains(&cid),
                expected == SharedContentGet::Local
            );
        }
        let imports = ipfs.imports.lock().unwrap();
        assert_eq!(imports.len(), 2, "oversize must stop before add_path");
        for path in imports.iter() {
            let folder = path.parent().unwrap().parent().unwrap();
            assert_eq!(folder, home.path().canonicalize().unwrap().join("ipfs-in"));
            assert!(
                !path.exists(),
                "remove the staged file after either CID outcome"
            );
        }
    }

    #[tokio::test]
    async fn busy_file_reply_preserves_only_the_retryable_decision() {
        let mut sink = Vec::new();
        let err = transfer_file(
            &mut Vec::new(),
            &mut &b"{\"ok\":false,\"code\":\"busy\",\"error\":\"private\"}\n"[..],
            &mut sink,
            "testfile",
            1,
            &serde_json::json!({}),
        )
        .await
        .unwrap_err();
        assert!(sink.is_empty());
        let detail = super::super::carrier_provider_public_invoke_error(0, &err);
        assert_eq!(detail, "ticket[0] busy");
        assert_eq!(
            err.to_string(),
            "The other Home is busy sending content. Try again soon."
        );
        let error = anyhow::Error::new(super::super::ProviderError::Provider(detail));
        assert!(super::super::carrier_read_busy(&error));
        assert!(super::super::carrier_read_failed_in_transit(&error));
        assert!(!super::super::carrier_read_refused(&error));
    }

    #[tokio::test]
    async fn stream_reports_decision_and_lost_body() {
        let nonce = serde_json::json!({"serve_nonce":"1234567890abcdef1234567890abcdef"});
        for code in [
            "content_too_large",
            "unauthorized_provider_peer",
            "content_not_found",
        ] {
            let reply = format!("{{\"ok\":false,\"code\":\"{code}\",\"error\":\"private\"}}\n");
            let err = transfer_file(
                &mut Vec::new(),
                &mut reply.as_bytes(),
                &mut Vec::new(),
                "testfile",
                1,
                &nonce,
            )
            .await
            .unwrap_err();
            assert_eq!(
                err.downcast_ref::<super::super::CarrierProviderDecision>()
                    .map(|d| d.code),
                Some(code)
            );
            assert!(!err.to_string().contains("private"));
        }
        let err = transfer_file(
            &mut Vec::new(),
            &mut 1u64.to_be_bytes().as_slice(),
            &mut Vec::new(),
            "testfile",
            1,
            &nonce,
        )
        .await
        .unwrap_err();
        assert!(err.is::<CarrierTransportFailure>());
    }

    #[tokio::test]
    async fn file_stream_boundaries() {
        use serde_json::json;
        let mut sent = Vec::new();
        let mut file = tokio::fs::File::from_std(tempfile::tempfile().unwrap());
        let mut sink = FileWriter::new(&mut file, None);
        let size = 131073u64;
        let mut frame = size.to_be_bytes().to_vec();
        frame.resize(8 + size as usize, 5);
        let request = json!({"serve_nonce":null,"path":"Files/testName: 🌎?#",
            "mint_replica":{"payload":{"nonce":"n"}}});
        let ((len, _), receipt) = transfer_file(
            &mut sent,
            &mut frame.as_slice(),
            &mut sink,
            "testfile",
            size,
            &request,
        )
        .await
        .unwrap();
        assert_eq!(len, size);
        assert!((1..=65536).contains(&sink.peak));
        assert!(receipt.is_none());
        let msg: serde_json::Value = serde_json::from_slice(&sent).unwrap();
        assert!(msg.get("serve_nonce").is_none());
        assert_eq!(msg["path"], request["path"]);
        assert_eq!(msg["mint_replica"], request["mint_replica"]);
        for (data, expected) in [
            (2u64.to_be_bytes().to_vec(), "content_too_large"),
            (vec![0; 9], "Content exceeds its declared size"),
            (vec![b'{'; 16385], "Invalid file refusal."),
        ] {
            let mut output = Vec::new();
            let err = transfer_file(
                &mut sent,
                &mut data.as_slice(),
                &mut output,
                "testfile",
                1,
                &request,
            )
            .await
            .unwrap_err();
            assert_eq!(err.to_string(), expected);
            assert!(output.is_empty());
        }
        for path in ["a//b", "./c", "d/../e"] {
            sent.clear();
            let err = transfer_file(
                &mut sent,
                &mut &b""[..],
                &mut sink,
                "testfile",
                1,
                &json!({"path":path}),
            )
            .await
            .unwrap_err();
            assert_eq!(
                err.to_string(),
                "content fetch path contains an invalid segment"
            );
            assert!(sent.is_empty());
        }
        let large = "x".repeat(super::super::CARRIER_PEER_REQUEST_MAX_BYTES as usize);
        let err = transfer_file(
            &mut sent,
            &mut &b""[..],
            &mut sink,
            "testfile",
            1,
            &json!({"path":large}),
        )
        .await
        .unwrap_err();
        assert_eq!(err.to_string(), "The file request exceeds 1114112 bytes.");
        assert!(sent.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn silent_header_reports_transit_at_deadline() {
        let mut sent = Vec::new();
        let mut sink = Vec::new();
        let request = serde_json::json!({});
        let (_peer, mut recv) = tokio::io::duplex(8);
        let start = tokio::time::Instant::now();
        let err = transfer_file(&mut sent, &mut recv, &mut sink, "testfile", 1, &request)
            .await
            .unwrap_err();
        assert!(err.is::<CarrierTransportFailure>());
        assert_eq!(start.elapsed(), Duration::from_secs(65));
        let detail = super::super::carrier_provider_public_invoke_error(0, &err);
        assert_eq!(detail, "ticket[0] in_transit");
        let err = anyhow::Error::new(super::super::ProviderError::Provider(detail));
        assert!(super::super::carrier_read_failed_in_transit(&err));
    }

    #[tokio::test]
    async fn legacy_reply_limit_plus_one() {
        let limit = CARRIER_BOUNDED_INVOKE_MAX_RESPONSE_BYTES;
        let encode = |n| legacy_content_line(&serde_json::Value::String("x".repeat(n)));
        assert_eq!(encode(limit as usize - 3).len() as u64, limit);
        let refused: serde_json::Value =
            serde_json::from_slice(&encode(limit as usize - 2)).unwrap();
        assert_eq!(refused["code"], "content_too_large");
        assert_eq!(
            refused["error"],
            "This file is too large for a single reply."
        );
    }

    #[tokio::test]
    async fn legacy_read_limit_plus_one() {
        let limit = CARRIER_BOUNDED_INVOKE_MAX_RESPONSE_BYTES;
        let line = vec![b'x'; limit as usize + 1];
        let err = read_provider_reply(
            &line[..],
            ("content", "fetch"),
            Some(limit),
            Duration::from_secs(1),
            |e| e,
        )
        .await
        .unwrap_err();
        assert_eq!(err.to_string(), "The reply exceeds 131072 bytes.");
    }

    #[tokio::test]
    async fn missing_receipt_preserves_file_for_cid_verification() {
        let cid = super::super::tests::raw_bytes_cid(b"shared");
        let nonce = serde_json::json!({"serve_nonce":"1234567890abcdef1234567890abcdef"});
        for (bytes, valid) in [(b"shared", true), (b"other!", false)] {
            let mut frame = (bytes.len() as u64).to_be_bytes().to_vec();
            frame.extend_from_slice(bytes);
            let mut file = tokio::fs::File::from_std(tempfile::tempfile().unwrap());
            let mut sent = Vec::new();
            let ((size, digest), receipt) =
                transfer_file(&mut sent, &mut frame.as_slice(), &mut file, &cid, 6, &nonce)
                    .await
                    .unwrap();
            let request: serde_json::Value = serde_json::from_slice(&sent).unwrap();
            assert_eq!(request["serve_nonce"], nonce["serve_nonce"]);
            assert_eq!(size, 6);
            assert!(receipt.is_none());
            let verified = crate::content::verified_peer_file(&cid, file, digest)
                .await
                .unwrap();
            assert_eq!(verified.is_some(), valid);
        }
    }

    #[tokio::test]
    async fn nonempty_receipt_requires_a_complete_line() {
        let nonce = serde_json::json!({"serve_nonce":"1234567890abcdef1234567890abcdef"});
        let mut frame = 0u64.to_be_bytes().to_vec();
        frame.extend_from_slice(b"{}");
        let read = transfer_file(
            &mut Vec::new(),
            &mut frame.as_slice(),
            &mut Vec::new(),
            "testfile",
            1,
            &nonce,
        )
        .await;
        assert_eq!(read.unwrap_err().to_string(), "Invalid file receipt.");
        frame.push(b'\n');
        let (_, receipt) = transfer_file(
            &mut Vec::new(),
            &mut frame.as_slice(),
            &mut Vec::new(),
            "testfile",
            1,
            &nonce,
        )
        .await
        .unwrap();
        assert_eq!(receipt, Some(serde_json::json!({})));
    }

    #[tokio::test]
    async fn receipt_limit_plus_one() {
        let mut frame = vec![0; 8 + 4097];
        frame[8..].fill(b'\n');
        let (mut tx, mut rx, mut file) = (Vec::new(), frame.as_slice(), Vec::new());
        let nonce = serde_json::json!({"serve_nonce":"1234567890abcdef1234567890abcdef"});
        let read = transfer_file(&mut tx, &mut rx, &mut file, "testfile", 1, &nonce).await;
        assert_eq!(read.unwrap_err().to_string(), "Invalid file receipt.");
    }

    #[tokio::test]
    async fn incomplete_provider_reply_is_a_transport_failure() {
        for bound in [None, Some(128)] {
            for bytes in [b"".as_slice(), b"{", b"{\"ok\":true,\"result\":{}}"] {
                let error = read_provider_reply(
                    bytes,
                    ("content", "fetch"),
                    bound,
                    Duration::from_secs(1),
                    |err| err,
                )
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
                ("content", "fetch"),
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
            ("content", "fetch"),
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
