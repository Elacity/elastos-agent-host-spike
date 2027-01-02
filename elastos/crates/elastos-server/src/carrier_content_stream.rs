//! Whole-CID transfer. Only the local provider speaks base64.
use super::file_transfer::IDLE_TIMEOUT;
use super::peer_receive::{CarrierPeerRequestContext, CarrierPeerRequestHooks};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};

const CHUNK_SIZE: usize = 64 * 1024;
const ERROR_LIMIT: usize = 16 * 1024;
const MAX_BYTES: u64 = elastos_common::MAX_WHOLE_CONTENT_BYTES as u64;

// Allow 60 s for the local read and 5 s more for the header to reach the
// client (65 s total). Each subsequent read or write has 30 s of idle time.
const PREPARE_TIMEOUT: Duration = Duration::from_secs(60);
const HEADER_TIMEOUT: Duration = Duration::from_secs(65);

// The provider returns one encoded object per read. Each Home, named by its
// data folder, sends at most two objects and one per peer. A Home that shares
// the process never takes another Home's capacity. Check the authenticated
// peer first, then the two-object limit under one lock. Never hold it over I/O.
static READS: Mutex<BTreeSet<(PathBuf, String)>> = Mutex::new(BTreeSet::new());

pub(super) struct ReadSlot((PathBuf, String));

/// How a Home before 3.0 asks for a whole file: one reply with all of it. It
/// takes the same read capacity as a file stream, and no second copy in memory.
/// That Home names a limit only for a file that a contact shares, and never more
/// than such a file may have. Every other whole file it asks for without one.
pub(super) fn asks_for_one_reply(data: &serde_json::Value) -> bool {
    let request = &data["request"];
    data["transfer"] == "stream"
        && request["local_only"] == true
        && request.get("bounded_read").is_none()
        && request.get("whole_max_bytes").is_none_or(|max| {
            let shared = 1..=crate::content::HOME_SHARED_CONTENT_MAX_BYTES as u64;
            max.as_u64().is_some_and(|max| shared.contains(&max))
        })
}

pub(super) async fn write_one_reply(
    send: &mut (impl AsyncWrite + Unpin),
    reply: serde_json::Value,
) -> Result<()> {
    let (parts, mut ready) = tokio::sync::mpsc::channel(1);
    let writing = tokio::task::spawn_blocking(move || {
        let mut line = std::io::BufWriter::with_capacity(CHUNK_SIZE, Parts(parts));
        serde_json::to_writer(&mut line, &reply)?;
        std::io::Write::write_all(&mut line, b"\n")?;
        std::io::Write::flush(&mut line)
    });
    while let Some(part) = ready.recv().await {
        timeout(IDLE_TIMEOUT, send.write_all(&part)).await??;
    }
    Ok(writing.await??)
}

/// Hands on what is written, one part at a time. The writer ends with the reader.
struct Parts(tokio::sync::mpsc::Sender<Vec<u8>>);

impl std::io::Write for Parts {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        // A long string of the reply arrives here in one piece.
        let part = &bytes[..bytes.len().min(CHUNK_SIZE)];
        self.0
            .blocking_send(part.to_vec())
            .map_err(|_| std::io::ErrorKind::BrokenPipe)?;
        Ok(part.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl ReadSlot {
    pub(super) fn reserve(home: &Path, peer: &str) -> Result<Self, &'static str> {
        let mut active = READS.lock().unwrap_or_else(|e| e.into_inner());
        let key = (home.to_path_buf(), peer.to_owned());
        if active.contains(&key) {
            return Err(say!("server.this_home_is_already_sending_you_content"));
        }
        if active
            .iter()
            .filter(|(owner, _)| owner.as_path() == home)
            .count()
            >= 2
        {
            return Err(say!("server.this_home_is_busy_sending_content_try_again"));
        }
        active.insert(key.clone());
        Ok(Self(key))
    }
}

impl Drop for ReadSlot {
    fn drop(&mut self) {
        READS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

pub(super) async fn serve<K, S, R, H>(
    send: &mut S,
    source: K,
    context: &CarrierPeerRequestContext<'_, H>,
    msg: &super::CarrierMessage,
) -> Result<()>
where
    K: Copy + Ord + Send + Sync,
    S: AsyncWrite + Unpin + Send,
    R: AsyncRead + Unpin + Send,
    H: CarrierPeerRequestHooks<K, S, R>,
{
    let mut busy = None;
    let prepare = async {
        let registry = context
            .provider_registry
            .as_ref()
            .and_then(|r| r.upgrade())
            .context("Missing local provider")?;
        let cid = msg.data["cid"].as_str().context("Missing CID")?;
        super::validate_content_cid(cid).map_err(anyhow::Error::msg)?;
        ensure!(msg.path.is_empty() && cid == cid.trim(), "Expected one CID");
        let max = match msg.data.get("max_bytes") {
            None => MAX_BYTES,
            Some(n) => n.as_u64().context("Invalid size")?.min(MAX_BYTES),
        };
        let permit = ReadSlot::reserve(context.data_dir, &context.transport.sending_runtime_did)
            .map_err(|reason| {
                busy = Some(reason);
                anyhow::Error::msg(reason)
            })?;
        // Build a fresh fetch. The peer invocation owns local-only access,
        // admission before the read and the recheck after it (counted once).
        let fetch = json!({
            "source":"content-stream", "target":"content", "operation":"fetch", "transfer":"bytes",
            "request":{"op":"fetch", "cid":cid, "whole_max_bytes":max.max(1), "transfer":"bytes",
                "_runtime_invocation":{"schema":"elastos.provider.invocation/v1",
                    "source":"content-stream","target":"content","op":"fetch","transfer":"bytes",
                    "capability":"provider:content-stream->content:fetch",
                    "transport":"carrier-provider-plane","carrier":null}}
        });
        let mut answer = context
            .hooks
            .invoke(
                registry,
                context.data_dir,
                source,
                &fetch,
                context.transport,
            )
            .await?;
        ensure!(
            answer["ok"] == true && answer["result"]["status"] == "ok",
            "Read refused"
        );
        let Some(serde_json::Value::String(data)) = answer
            .pointer_mut("/result/data/data")
            .map(serde_json::Value::take)
        else {
            anyhow::bail!("Missing content");
        };
        ensure!(data.len().is_multiple_of(4), "Invalid content");
        let padding = data.ends_with('=') as usize + data.ends_with("==") as usize;
        let len = (data.len() / 4 * 3 - padding) as u64;
        ensure!(len <= max, "Content exceeds the requested size");
        Ok::<_, anyhow::Error>((permit, data, len))
    };
    let Ok(Ok((permit, data, len))) = timeout(PREPARE_TIMEOUT, prepare).await else {
        let error = match busy {
            Some(reason) => json!({"code":"busy","error":reason,"ok":false}),
            None => json!({"ok":false,"error":say!("server.this_home_cannot_send_the_content")}),
        };
        timeout(IDLE_TIMEOUT, super::write_json_line(send, &error)).await??;
        return timeout(IDLE_TIMEOUT, context.hooks.finish(send, false)).await?;
    };
    timeout(IDLE_TIMEOUT, send.write_u64(len)).await??;
    let mut buf = vec![0; CHUNK_SIZE];
    // Keep each base64 group intact, including the last group's padding.
    let mut remaining = len;
    for encoded in data.as_bytes().chunks(CHUNK_SIZE / 3 * 4) {
        let count = STANDARD.decode_slice(encoded, &mut buf)?;
        remaining = remaining
            .checked_sub(count as u64)
            .context("Invalid length")?;
        timeout(IDLE_TIMEOUT, send.write_all(&buf[..count])).await??;
    }
    ensure!(remaining == 0, "Incomplete content");
    // A slow acknowledgement no longer owns any payload or read capacity.
    drop(buf);
    drop(data);
    drop(permit);
    context.hooks.finish(send, true).await
}

/// Request one CID on a fresh bidirectional stream.
pub async fn request_content_stream(
    send: &mut (impl AsyncWrite + Unpin),
    recv: &mut (impl AsyncRead + Unpin),
    sink: &mut (impl AsyncWrite + Unpin),
    cid: &str,
    max_bytes: u64,
) -> Result<(u64, [u8; 32])> {
    super::validate_content_cid(cid).map_err(anyhow::Error::msg)?;
    ensure!(cid == cid.trim(), "Expected one CID");
    let max_bytes = max_bytes.min(MAX_BYTES);
    let request = json!({"op":"content_stream","cid":cid,"max_bytes":max_bytes});
    timeout(IDLE_TIMEOUT, super::write_json_line(send, &request)).await??;
    timeout(IDLE_TIMEOUT, send.shutdown()).await??;
    receive_content_stream(recv, sink, max_bytes).await
}

/// Write to a staging sink. Only commit it after success and a matching
/// content identity. The digest is over the raw file, not a UnixFS tree.
pub async fn receive_content_stream<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut R,
    sink: &mut W,
    max_bytes: u64,
) -> Result<(u64, [u8; 32])> {
    let mut header = [0; 8];
    timeout(HEADER_TIMEOUT, reader.read_exact(&mut header)).await??;
    if header[0] == b'{' {
        let mut line = header.to_vec();
        let mut limited = reader.take((ERROR_LIMIT - header.len()) as u64);
        timeout(IDLE_TIMEOUT, limited.read_to_end(&mut line)).await??;
        ensure!(line.ends_with(b"\n"), "Invalid error reply");
        let error: serde_json::Value = serde_json::from_slice(&line)?;
        if error["code"] == "busy" {
            anyhow::bail!(say!("server.the_other_home_is_busy_sending_content_try"));
        }
        anyhow::bail!(say!("server.the_other_home_could_not_send_the_content"));
    }
    let declared = u64::from_be_bytes(header);
    ensure!(
        declared <= max_bytes.min(MAX_BYTES),
        "Content exceeds the requested size"
    );
    let mut hash = Sha256::new();
    let mut remaining = declared;
    let mut buf = vec![0; CHUNK_SIZE];
    while remaining > 0 {
        let wanted = remaining.min(CHUNK_SIZE as u64) as usize;
        let n = timeout(IDLE_TIMEOUT, reader.read(&mut buf[..wanted])).await??;
        ensure!(n > 0, "Incomplete content");
        timeout(IDLE_TIMEOUT, sink.write_all(&buf[..n])).await??;
        hash.update(&buf[..n]);
        remaining -= n as u64;
    }
    let extra = timeout(IDLE_TIMEOUT, reader.read(&mut buf[..1])).await??;
    ensure!(extra == 0, "Content exceeds its declared size");
    timeout(IDLE_TIMEOUT, sink.flush()).await??;
    Ok((declared, hash.finalize().into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        pin::Pin,
        task::{Context, Poll},
    };

    #[derive(Default)]
    struct CountingWriter {
        bytes: u64,
        peak: usize,
    }

    impl AsyncWrite for CountingWriter {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            self.bytes += bytes.len() as u64;
            self.peak = self.peak.max(bytes.len());
            Poll::Ready(Ok(bytes.len()))
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            self.poll_flush(cx)
        }
    }

    #[tokio::test]
    async fn bounded_writes_and_digest() {
        let size = 8 * 65536 + 3u64;
        let header = size.to_be_bytes();
        let mut source = header.as_slice().chain(tokio::io::repeat(7).take(size));
        let mut sink = CountingWriter::default();
        let (len, sha) = receive_content_stream(&mut source, &mut sink, size)
            .await
            .unwrap();
        assert_eq!((len, sink.bytes), (size, size));
        assert!((1..=65536).contains(&sink.peak));
        let mut expected = Sha256::new();
        for _ in 0..8 {
            expected.update([7; 65536]);
        }
        expected.update([7; 3]);
        assert_eq!(sha.as_slice(), expected.finalize().as_slice());
    }

    #[tokio::test]
    async fn refuses_oversize_before_body() {
        for (declared, limit) in [(3u64, 2), (MAX_BYTES + 1, u64::MAX)] {
            let header = declared.to_be_bytes();
            let mut input = header.as_slice().chain(&b"abc"[..]);
            let mut sink = CountingWriter::default();
            assert!(receive_content_stream(&mut input, &mut sink, limit)
                .await
                .is_err());
            assert_eq!(input.get_ref().1.len(), 3);
            assert_eq!(sink.bytes, 0);
        }
    }

    #[tokio::test]
    async fn request_caps_size_and_bounds_refusals() {
        let mut request = Vec::new();
        let prefix = b"{\"error\":";
        let mut reply = prefix
            .as_slice()
            .chain(tokio::io::repeat(b' ').take(ERROR_LIMIT as u64));
        let mut sink = CountingWriter::default();
        assert!(request_content_stream(
            &mut request,
            &mut reply,
            &mut sink,
            "testobject",
            u64::MAX
        )
        .await
        .is_err());
        assert!(request.ends_with(b"\n"));
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&request).unwrap(),
            json!({"op":"content_stream","cid":"testobject","max_bytes":MAX_BYTES})
        );
        assert_eq!(reply.get_ref().1.limit(), prefix.len() as u64);
        assert_eq!(sink.bytes, 0);
    }

    #[tokio::test]
    async fn refuses_truncated_or_trailing_data() {
        for body in [b"a".as_slice(), b"abc"] {
            let header = 2u64.to_be_bytes();
            let mut input = header.as_slice().chain(body);
            assert!(
                receive_content_stream(&mut input, &mut tokio::io::sink(), 3)
                    .await
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn busy_reply_offers_retry_without_copying_peer_text() {
        let mut reply = &b"{\"code\":\"busy\",\"error\":\"untrusted\",\"ok\":false}\n"[..];
        let mut sink = Vec::new();
        let error = receive_content_stream(&mut reply, &mut sink, 1)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "The other Home is busy sending content. Try again soon."
        );
        assert!(sink.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn header_wait_outlasts_provider_preparation() {
        let (_tx, mut rx) = tokio::io::duplex(8);
        let start = tokio::time::Instant::now();
        // The 66 s watchdog catches a missing 65 s header deadline.
        let mut sink = tokio::io::sink();
        let read = receive_content_stream(&mut rx, &mut sink, 3);
        let err = timeout(Duration::from_secs(66), read)
            .await
            .expect("missing header deadline")
            .unwrap_err();
        assert!(err.is::<tokio::time::error::Elapsed>());
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(65));
    }

    #[tokio::test(start_paused = true)]
    async fn idle_body_expires_after_progress() {
        let (mut tx, mut rx) = tokio::io::duplex(65536 + 8);
        tx.write_u64(65537).await.unwrap();
        tx.write_all(&[0; 65536]).await.unwrap();
        let mut sink = CountingWriter::default();
        let start = tokio::time::Instant::now();
        let read = receive_content_stream(&mut rx, &mut sink, 65537);
        let result = timeout(IDLE_TIMEOUT * 2, read)
            .await
            .expect("missing body deadline");
        assert!(result.is_err());
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(30));
        assert_eq!(sink.bytes, 65536);
    }
}
