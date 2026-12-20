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
