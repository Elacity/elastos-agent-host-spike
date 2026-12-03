//! Backend-neutral context and reply completion for the bounded peer receiver.
//! Hooks retain server callbacks and transport-specific acknowledgement behaviour.
use super::*;

pub(super) struct CarrierPeerRequestContext<'a, H> {
    pub(super) data_dir: &'a std::path::Path,
    pub(super) provider_registry: Option<Weak<ProviderRegistry>>,
    pub(super) transport: &'a CarrierTransportObservation,
    pub(super) hooks: &'a H,
}

#[async_trait::async_trait]
pub(super) trait CarrierPeerRequestHooks<K, S, R>: Sync
where
    K: Copy + Ord + Send + Sync,
    S: tokio::io::AsyncWrite + Unpin + Send,
    R: tokio::io::AsyncRead + Unpin + Send,
{
    fn productive(&self) -> Box<dyn Send + Sync>;
    async fn finish(&self, send: &mut S, file_ack: bool) -> Result<()>;
    async fn invoke(
        &self,
        registry: Arc<ProviderRegistry>,
        data_dir: &std::path::Path,
        source: K,
        data: &serde_json::Value,
        transport: &CarrierTransportObservation,
    ) -> Result<serde_json::Value>;
    async fn serve(
        &self,
        context: &CarrierPeerRequestContext<'_, Self>,
        source: K,
        msg: CarrierMessage,
        send: &mut S,
        recv: R,
        buffered: Vec<u8>,
    ) -> Result<()>
    where
        Self: Sized;
}

pub(super) async fn reply<K, S, R, H>(
    send: &mut S,
    value: &serde_json::Value,
    hooks: &H,
) -> Result<()>
where
    K: Copy + Ord + Send + Sync,
    S: tokio::io::AsyncWrite + Unpin + Send,
    R: tokio::io::AsyncRead + Unpin + Send,
    H: CarrierPeerRequestHooks<K, S, R>,
{
    write_reply_chunks(send, value, REPLY_WRITE_IDLE).await?;
    tokio::time::timeout(REPLY_WRITE_IDLE, async {
        send.flush().await?;
        hooks.finish(send, false).await
    })
    .await
    .context("Carrier JSON reply completion deadline")?
}

pub(super) const REPLY_CHUNK_BYTES: usize = 64 * 1024;
pub(super) const REPLY_WRITE_IDLE: Duration = Duration::from_secs(30);

pub(super) async fn write_reply_chunks<S: tokio::io::AsyncWrite + Unpin>(
    send: &mut S,
    value: &serde_json::Value,
    idle: Duration,
) -> Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    for chunk in bytes.chunks(REPLY_CHUNK_BYTES) {
        tokio::time::timeout(idle, send.write_all(chunk))
            .await
            .context("Carrier JSON reply chunk write deadline")??;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{DuplexStream, ReadHalf, WriteHalf};

    struct Hooks(AtomicUsize);
    #[async_trait::async_trait]
    impl CarrierPeerRequestHooks<u8, WriteHalf<DuplexStream>, ReadHalf<DuplexStream>> for Hooks {
        fn productive(&self) -> Box<dyn Send + Sync> {
            Box::new(())
        }
        async fn finish(&self, send: &mut WriteHalf<DuplexStream>, _: bool) -> Result<()> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(send.shutdown().await?)
        }
        async fn invoke(
            &self,
            _: Arc<ProviderRegistry>,
            _: &std::path::Path,
            _: u8,
            _: &serde_json::Value,
            _: &CarrierTransportObservation,
        ) -> Result<serde_json::Value> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(serde_json::json!({"ok": true}))
        }
        async fn serve(
            &self,
            _: &CarrierPeerRequestContext<'_, Self>,
            _: u8,
            _: CarrierMessage,
            _: &mut WriteHalf<DuplexStream>,
            _: ReadHalf<DuplexStream>,
            _: Vec<u8>,
        ) -> Result<()> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }
    #[tokio::test]
    async fn carrier_neutral_receiver_refuses_oversize_before_dispatch() {
        let hooks = Hooks(AtomicUsize::new(0));
        let dir = tempfile::tempdir().unwrap();
        let transport = CarrierTransportObservation {
            sending_runtime_did: String::new(),
            did_messages: None,
        };
        // This valid stream request reaches serve() when the size gate is removed.
        let mut request = br#"{"op":"browser_engine_media","data":{}}"#.to_vec();
        request.resize(CARRIER_PEER_REQUEST_MAX_BYTES as usize + 1, b' ');
        request.push(b'\n');
        let (mut client, server) = tokio::io::duplex(request.len() + 1);
        client.write_all(&request).await.unwrap();
        client.shutdown().await.unwrap();
        let (recv, mut send) = tokio::io::split(server);
        let error = handle_file_stream(
            &mut send,
            recv,
            7u8,
            CarrierPeerRequestContext {
                data_dir: dir.path(),
                provider_registry: None,
                transport: &transport,
                hooks: &hooks,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::InvalidData
        );
        assert!(error.to_string().contains("Carrier peer line exceeds"));
        assert_eq!(hooks.0.load(Ordering::SeqCst), 0);
    }
}

#[cfg(test)]
mod reply_deadline_tests {
    use super::*;
    use std::{
        future::Future,
        pin::Pin,
        task::{Context as TaskContext, Poll},
    };
    struct SlowWriter {
        delay: Option<Pin<Box<tokio::time::Sleep>>>,
        wait: Duration,
        bytes: Vec<u8>,
        partial: bool,
    }
    impl tokio::io::AsyncWrite for SlowWriter {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut TaskContext<'_>,
            bytes: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            let wait = self.wait;
            let timer = self
                .delay
                .get_or_insert_with(|| Box::pin(tokio::time::sleep(wait)));
            if timer.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            self.delay = None;
            let count = if self.partial { 1 } else { bytes.len() };
            self.bytes.extend_from_slice(&bytes[..count]);
            Poll::Ready(Ok(count))
        }
        fn poll_flush(
            mut self: Pin<&mut Self>,
            cx: &mut TaskContext<'_>,
        ) -> Poll<std::io::Result<()>> {
            let wait = self.wait;
            let timer = self
                .delay
                .get_or_insert_with(|| Box::pin(tokio::time::sleep(wait)));
            if timer.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            self.delay = None;
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(
            self: Pin<&mut Self>,
            _: &mut TaskContext<'_>,
        ) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }
    #[tokio::test(start_paused = true)]
    async fn progressing_reply_uses_fresh_chunk_deadlines_beyond_total_bound() {
        let value = serde_json::json!({"bytes":"x".repeat(REPLY_CHUNK_BYTES*3)});
        let mut writer = SlowWriter {
            delay: None,
            wait: Duration::from_secs(20),
            bytes: Vec::new(),
            partial: false,
        };
        let start = tokio::time::Instant::now();
        write_reply_chunks(&mut writer, &value, REPLY_WRITE_IDLE)
            .await
            .unwrap();
        assert!(start.elapsed() > REPLY_WRITE_IDLE);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&writer.bytes).unwrap(),
            value
        );
        assert_eq!(writer.bytes.last(), Some(&b'\n'));
    }
    #[tokio::test(start_paused = true)]
    async fn partial_write_progress_keeps_original_chunk_deadline() {
        let mut writer = SlowWriter {
            delay: None,
            wait: Duration::from_secs(20),
            bytes: Vec::new(),
            partial: true,
        };
        let error =
            write_reply_chunks(&mut writer, &serde_json::json!({"a":"b"}), REPLY_WRITE_IDLE)
                .await
                .unwrap_err();
        assert!(error.to_string().contains("chunk write deadline"));
        assert_eq!(writer.bytes.len(), 1);
    }
    struct CompletionHooks(Duration);
    #[async_trait::async_trait]
    impl CarrierPeerRequestHooks<u8, SlowWriter, tokio::io::Empty> for CompletionHooks {
        fn productive(&self) -> Box<dyn Send + Sync> {
            Box::new(())
        }
        async fn finish(&self, _: &mut SlowWriter, _: bool) -> Result<()> {
            tokio::time::sleep(self.0).await;
            Ok(())
        }
        async fn invoke(
            &self,
            _: Arc<ProviderRegistry>,
            _: &Path,
            _: u8,
            _: &serde_json::Value,
            _: &CarrierTransportObservation,
        ) -> Result<serde_json::Value> {
            anyhow::bail!("unused invocation")
        }
        async fn serve(
            &self,
            _: &CarrierPeerRequestContext<'_, Self>,
            _: u8,
            _: CarrierMessage,
            _: &mut SlowWriter,
            _: tokio::io::Empty,
            _: Vec<u8>,
        ) -> Result<()> {
            anyhow::bail!("unused stream")
        }
    }
    #[tokio::test(start_paused = true)]
    async fn flush_and_backend_completion_share_one_separate_deadline() {
        let mut writer = SlowWriter {
            delay: None,
            wait: Duration::from_secs(20),
            bytes: Vec::new(),
            partial: false,
        };
        let start = tokio::time::Instant::now();
        let error = reply::<u8, _, tokio::io::Empty, _>(
            &mut writer,
            &serde_json::json!({"ok":true}),
            &CompletionHooks(Duration::from_secs(20)),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("completion deadline"));
        assert_eq!(start.elapsed(), Duration::from_secs(50));
    }
}
