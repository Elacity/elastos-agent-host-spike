//! Backend-neutral context and reply completion for the bounded peer receiver.
//! Hooks retain server callbacks and transport-specific acknowledgement behaviour.
use super::*;

/// How many requests of one sender this Home works on at once, over all of its
/// connections. An admitted relay does not count: it has limits of its own.
/// Before that it does, so all streams of a Browser grant can start together.
pub(crate) const SENDER_MAX_REQUESTS: usize = 100;
const _: () = assert!(SENDER_MAX_REQUESTS > EXIT_GRANT_MAX_STREAMS);
/// When this Home works on so many requests of all senders together, each
/// sender has one at a time. The number of senders has a limit at the door.
pub(crate) const FULL_AT_REQUESTS: usize = 1024;

/// Largest request line of a sender this Home gave no permission: 64 KiB of
/// content as base64, with its envelope.
pub(super) const UNKNOWN_SENDER_REQUEST_MAX_BYTES: u64 = (64 * 1024_u64).div_ceil(3) * 4 + 4 * 1024;

/// The requests this Home works on, counted for each sender by its key.
#[derive(Clone, Debug, Default)]
pub(crate) struct SenderPlaces(Arc<std::sync::Mutex<Counts>>);

#[derive(Debug, Default)]
struct Counts {
    of: BTreeMap<[u8; 32], usize>,
    all: usize,
}

impl SenderPlaces {
    /// A place for one more request, or `None` when the sender has all `max`.
    pub(crate) fn take(&self, sender: [u8; 32], max: usize) -> Option<SenderPlace> {
        let mut counts = self.0.lock().unwrap_or_else(|error| error.into_inner());
        let full = counts.all >= FULL_AT_REQUESTS;
        let count = counts.of.entry(sender).or_default();
        if *count >= if full { 1 } else { max } {
            return None;
        }
        *count += 1;
        counts.all += 1;
        Some(SenderPlace(self.clone(), sender))
    }
}

/// One request under way. The place is free again when this is dropped.
#[derive(Debug)]
pub(crate) struct SenderPlace(SenderPlaces, [u8; 32]);

impl Drop for SenderPlace {
    fn drop(&mut self) {
        let mut counts = self.0 .0.lock().unwrap_or_else(|error| error.into_inner());
        counts.all -= 1;
        if let Some(count) = counts.of.get_mut(&self.1) {
            *count -= 1;
            if *count == 0 {
                counts.of.remove(&self.1);
            }
        }
    }
}

/// Write to a peer in pieces that each have 30 seconds to leave. A slow peer
/// gets everything; one that takes nothing more ends the write.
pub(crate) async fn write_in_time<S: tokio::io::AsyncWrite + Unpin>(
    send: &mut S,
    bytes: &[u8],
) -> Result<()> {
    for piece in bytes.chunks(64 * 1024) {
        tokio::time::timeout(file_transfer::IDLE_TIMEOUT, send.write_all(piece))
            .await
            .context("Carrier peer stopped taking bytes")??;
    }
    Ok(())
}

/// Wait up to 30 seconds until a peer has a finished answer. What it does not
/// have by then still leaves while the connection lives; nobody waits for it.
pub(crate) async fn confirmed_in_time(stopped: impl std::future::Future) {
    let _ = tokio::time::timeout(file_transfer::IDLE_TIMEOUT, stopped).await;
}

/// Read one request line of at most `max` bytes within `wait`. More than
/// [`UNKNOWN_SENDER_REQUEST_MAX_BYTES`] is read only for a sender that `known`
/// names; for any other the answer is what `known` said.
pub(super) async fn read_request_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    max: u64,
    wait: Duration,
    known: impl std::future::Future<Output = Option<bool>>,
) -> std::io::Result<Result<String, Option<bool>>> {
    let mut line = Vec::new();
    let begun = tokio::time::Instant::now();
    read_line_part(reader, &mut line, UNKNOWN_SENDER_REQUEST_MAX_BYTES, wait).await?;
    if line.len() as u64 > UNKNOWN_SENDER_REQUEST_MAX_BYTES {
        // Looking up the sender takes nothing from the time it has to send.
        let left = wait.saturating_sub(begun.elapsed());
        let known = known.await;
        if known != Some(true) {
            return Ok(Err(known));
        }
        read_line_part(reader, &mut line, max, left).await?;
        if line.len() as u64 > max {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("Carrier peer line exceeds {max} bytes"),
            ));
        }
    }
    String::from_utf8(line)
        .map(Ok)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}

/// Read on to the end of the line, or to one byte more than `max`.
async fn read_line_part<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    line: &mut Vec<u8>,
    max: u64,
    wait: Duration,
) -> std::io::Result<()> {
    if line.ends_with(b"\n") {
        return Ok(());
    }
    let mut part = reader.take((max + 1).saturating_sub(line.len() as u64));
    tokio::time::timeout(wait, part.read_until(b'\n', line))
        .await
        .map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("Carrier peer did not send a complete line within {wait:?}"),
            )
        })??;
    Ok(())
}

pub(super) struct CarrierPeerRequestContext<'a, H> {
    pub(super) data_dir: &'a std::path::Path,
    pub(super) provider_registry: Option<Weak<ProviderRegistry>>,
    pub(super) transport: &'a CarrierTransportObservation,
    /// This Home seals what it hands over, and the request came readably.
    pub(super) readable: bool,
    pub(super) hooks: &'a H,
}

#[async_trait::async_trait]
pub(super) trait CarrierPeerRequestHooks<K, S, R>: Sync
where
    K: Copy + Ord + Send + Sync,
    S: tokio::io::AsyncWrite + Unpin + Send,
    R: tokio::io::AsyncRead + Unpin + Send,
{
    async fn finish(&self, send: &mut S, file_ack: bool) -> Result<()>;
    /// Whether this Home knows the sender, so that it may send a long request.
    /// `None` when this Home cannot tell now.
    async fn knows_sender(
        &self,
        _data_dir: &std::path::Path,
        _transport: &CarrierTransportObservation,
    ) -> Option<bool> {
        Some(false)
    }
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
    write_json_line(send, value).await?;
    hooks.finish(send, false).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{DuplexStream, ReadHalf, WriteHalf};

    struct Hooks(AtomicUsize);
    #[async_trait::async_trait]
    impl CarrierPeerRequestHooks<u8, WriteHalf<DuplexStream>, ReadHalf<DuplexStream>> for Hooks {
        async fn finish(&self, send: &mut WriteHalf<DuplexStream>, _: bool) -> Result<()> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(send.shutdown().await?)
        }
        // A contact: only the limit for everybody is left to refuse.
        async fn knows_sender(
            &self,
            _: &std::path::Path,
            _: &CarrierTransportObservation,
        ) -> Option<bool> {
            Some(true)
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
    async fn browser_exit_off_leaves_an_in_progress_file_reply_open() {
        let home = tempfile::tempdir().unwrap();
        commit_browser_exit(home.path(), true, || Ok(()))
            .await
            .unwrap();
        let artifacts = publisher_artifacts_path(home.path());
        std::fs::create_dir_all(&artifacts).unwrap();
        let bytes = [42; 128];
        std::fs::write(artifacts.join("artifact"), bytes).unwrap();
        let hooks = Hooks(AtomicUsize::new(0));
        let transport = CarrierTransportObservation {
            sending_runtime_did: String::new(),
            did_messages: None,
        };
        // The reply cannot fit until the reader resumes after Off.
        let (mut client, server) = tokio::io::duplex(64);
        client
            .write_all(b"{\"op\":\"file\",\"path\":\"artifact\"}\n")
            .await
            .unwrap();
        let (recv, mut send) = tokio::io::split(server);
        let serve = handle_file_stream(
            &mut send,
            recv,
            7u8,
            CarrierPeerRequestContext {
                data_dir: home.path(),
                provider_registry: None,
                transport: &transport,
                readable: false,
                hooks: &hooks,
            },
        );
        let read = async {
            let exit = BrowserExitPermit::admit(home.path()).unwrap();
            assert_eq!(client.read_u64().await.unwrap(), bytes.len() as u64);
            let drain = commit_browser_exit(home.path(), false, || Ok(()))
                .await
                .unwrap()
                .unwrap();
            assert!(exit.check().is_err());
            drop(exit);
            drain.wait().await.unwrap();
            let mut body = Vec::new();
            client.read_to_end(&mut body).await.unwrap();
            assert_eq!(body, bytes);
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            let (result, ()) = tokio::join!(serve, read);
            result.unwrap();
        })
        .await
        .expect("Off blocked an ordinary file reply");
        assert_eq!(hooks.0.load(Ordering::SeqCst), 1);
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
                readable: false,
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
