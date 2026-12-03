//! Iroh's mapped-location falsifier observes pre-TLS arrivals and joins handlers.
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
#[derive(Default)]
struct Barriers {
    incoming: AtomicUsize,
    terminal: AtomicUsize,
    changed: tokio::sync::Notify,
}
impl Barriers {
    async fn completed(&self, before: usize) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let changed = self.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                let incoming = self.incoming.load(Ordering::Acquire);
                if incoming > before && self.terminal.load(Ordering::Acquire) >= incoming {
                    break;
                }
                changed.await;
            }
        })
        .await
        .context("Iroh impostor terminal and handler barrier")?;
        Ok(())
    }
}
struct Hooks;
#[async_trait::async_trait]
impl
    peer_receive::CarrierPeerRequestHooks<
        iroh::PublicKey,
        iroh::endpoint::SendStream,
        iroh::endpoint::RecvStream,
    > for Hooks
{
    fn productive(&self) -> Box<dyn Send + Sync> {
        Box::new(())
    }
    async fn finish(&self, send: &mut iroh::endpoint::SendStream, _: bool) -> Result<()> {
        send.finish()?;
        send.stopped().await.ok();
        Ok(())
    }
    async fn invoke(
        &self,
        registry: Arc<ProviderRegistry>,
        data_dir: &Path,
        _: iroh::PublicKey,
        data: &serde_json::Value,
        transport: &CarrierTransportObservation,
    ) -> Result<serde_json::Value> {
        carrier_provider_invoke_registry(
            &registry,
            data,
            transport,
            CarrierProviderCaller::Peer {
                data_dir,
                network: None,
            },
            None,
        )
        .await
    }
    async fn serve(
        &self,
        _: &peer_receive::CarrierPeerRequestContext<'_, Self>,
        _: iroh::PublicKey,
        _: CarrierMessage,
        _: &mut iroh::endpoint::SendStream,
        _: iroh::endpoint::RecvStream,
        _: Vec<u8>,
    ) -> Result<()> {
        anyhow::bail!("fixture has no ongoing streams")
    }
}
struct Fixture {
    endpoint: Endpoint,
    barriers: Arc<Barriers>,
    inbox: Arc<std::sync::Mutex<Vec<DidMessageRecord>>>,
    task: tokio::task::JoinHandle<()>,
    stop: tokio::sync::oneshot::Sender<()>,
}
impl Fixture {
    async fn new(seed: u8, dir: PathBuf, registry: Arc<ProviderRegistry>) -> Result<Self> {
        let endpoint = bind_carrier_endpoint(
            SecretKey::from_bytes(&[seed; 32]),
            CarrierNodeNetwork::Isolated,
            None,
            "127.0.0.1:0".parse()?,
            false,
        )
        .await?;
        endpoint.set_alpns(vec![CARRIER_ALPN.to_vec()]);
        let barriers = Arc::new(Barriers::default());
        let inbox = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (stop, mut stopped) = tokio::sync::oneshot::channel();
        let ep = endpoint.clone();
        let observed = barriers.clone();
        let messages = inbox.clone();
        let task = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    _=&mut stopped=>break,
                    incoming=ep.accept()=>{
                        let Some(incoming)=incoming else {break;};
                        observed.incoming.fetch_add(1,Ordering::AcqRel);observed.changed.notify_waiters();
                        let observed=observed.clone();let registry=registry.clone();let dir=dir.clone();let messages=messages.clone();
                        connections.spawn(async move {
                            if let Ok(accepting)=incoming.accept() {
                                if let Ok(conn)=accepting.await {
                                    let mut streams=tokio::task::JoinSet::new();
                                    let mut transport=iroh_transport_observation(&conn.remote_id()).unwrap();transport.did_messages=Some(messages);
                                    while let Ok((mut send,recv))=conn.accept_bi().await {
                                        let transport=transport.clone();let dir=dir.clone();let registry=registry.clone();let source=conn.remote_id();
                                        streams.spawn(async move {let _=handle_file_stream(&mut send,recv,source,peer_receive::CarrierPeerRequestContext {data_dir:&dir,provider_registry:Some(Arc::downgrade(&registry)),transport:&transport,hooks:&Hooks}).await;});
                                    }
                                    while streams.join_next().await.is_some() {}
                                }
                            }
                            observed.terminal.fetch_add(1,Ordering::AcqRel);observed.changed.notify_waiters();
                        });
                    }
                    _=connections.join_next(),if !connections.is_empty()=>{}
                }
            }
            ep.close().await;
            while connections.join_next().await.is_some() {}
        });
        Ok(Self {
            endpoint,
            barriers,
            inbox,
            task,
            stop,
        })
    }
    async fn shutdown(self) {
        let _ = self.stop.send(());
        let _ = self.task.await;
    }
}
struct Counter(Arc<AtomicUsize>);
#[async_trait::async_trait]
impl Provider for Counter {
    async fn handle(
        &self,
        _: ResourceRequest,
    ) -> std::result::Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("typed only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec![]
    }
    fn name(&self) -> &'static str {
        "impostor-counter"
    }
    async fn send_raw(
        &self,
        _: &serde_json::Value,
    ) -> std::result::Result<serde_json::Value, ProviderError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(serde_json::json!({"status":"ok"}))
    }
}
#[tokio::test]
async fn mapped_address_impostor_falsifier_iroh_joins_terminal_attempt_and_handlers() {
    for target in ["collaboration-direct", DID_MESSAGE_TARGET] {
        let dirs = [
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        ];
        let registries: Vec<_> = (0..3).map(|_| Arc::new(ProviderRegistry::new())).collect();
        let mut nodes = Vec::new();
        let result: Result<()> = async {
            for (index, dir) in dirs.iter().enumerate() {
                nodes.push(
                    Fixture::new(
                        index as u8 + 60,
                        dir.path().into(),
                        registries[index].clone(),
                    )
                    .await?,
                );
            }
            let (a, b, t) = (&nodes[0], &nodes[1], &nodes[2]);
            let b_calls = Arc::new(AtomicUsize::new(0));
            let t_calls = Arc::new(AtomicUsize::new(0));
            registries[1]
                .register_sub_provider("collaboration-direct", Arc::new(Counter(b_calls.clone())))
                .await?;
            registries[2]
                .register_sub_provider("collaboration-direct", Arc::new(Counter(t_calls.clone())))
                .await?;
            let invoker = CarrierProviderInvoker::with_carrier_endpoint_and_registry(
                a.endpoint.clone(),
                Arc::downgrade(&registries[0]),
            );

            let before = b.barriers.incoming.load(Ordering::Acquire);
            let target_before = t.barriers.incoming.load(Ordering::Acquire);
            let wrong = iroh::EndpointAddr::from_parts(t.endpoint.id(), b.endpoint.addr().addrs);
            let invocation = ProviderInvocation {
                source: "impostor-proof".into(),
                target: target.into(),
                op: "deliver".into(),
                request: serde_json::Value::Null,
                transfer: ProviderTransfer::Json,
                range: None,
                progress: None,
                transport: ProviderInvocationTransport::Local,
            };
            let request = serde_json::json!({
                "op": "deliver",
                "body": "cHJvb2Y=",
                "_runtime_invocation": {
                    "schema": "elastos.provider.invocation/v1",
                    "source": "impostor-proof",
                    "target": target,
                    "op": "deliver",
                    "capability": format!("provider:impostor-proof->{target}:deliver"),
                    "transport": "carrier-provider-plane",
                    "carrier": null,
                    "transfer": "json",
                    "range": null,
                    "progress": null,
                }
            });
            let answer = async {
                let client = peer_route::Route(&invoker)
                    .connected_client(&a.endpoint, wrong, 2)
                    .await?;
                let opened = std::sync::atomic::AtomicBool::new(false);
                peer_wire::exchange::<CarrierProviderInvoker>(
                    &client,
                    &invocation,
                    request.clone(),
                    &opened,
                )
                .await
            }
            .await;
            b.barriers.completed(before).await?;
            anyhow::ensure!(answer.is_err(), "impostor accepted target identity");
            anyhow::ensure!(
                b_calls.load(Ordering::Acquire) == 0 && b.inbox.lock().unwrap().is_empty(),
                "impostor dispatched opaque bytes"
            );
            anyhow::ensure!(
                t.barriers.incoming.load(Ordering::Acquire) == target_before,
                "explicit address escaped to target"
            );
            drop(invoker);
            // Iroh's magicsock retains dialed candidate addresses per EndpointId
            // on the dialing Endpoint; use a fresh Endpoint for the honest target
            // control so the earlier impostor address cannot race the target.
            let old_a = nodes.remove(0);
            old_a.shutdown().await;
            nodes.insert(
                0,
                Fixture::new(60, dirs[0].path().into(), registries[0].clone()).await?,
            );
            let (a, b, t) = (&nodes[0], &nodes[1], &nodes[2]);
            let invoker = CarrierProviderInvoker::with_carrier_endpoint_and_registry(
                a.endpoint.clone(),
                Arc::downgrade(&registries[0]),
            );
            let client = peer_route::Route(&invoker)
                .connected_client(&a.endpoint, t.endpoint.addr(), 2)
                .await?;
            let opened = std::sync::atomic::AtomicBool::new(false);
            let restored = peer_wire::exchange::<CarrierProviderInvoker>(
                &client,
                &invocation,
                request,
                &opened,
            )
            .await?;
            anyhow::ensure!(restored["status"] == "ok", "restored target reply");
            client.conn.close(0u32.into(), b"fixture complete");
            let _ = client.conn.closed().await;
            peer_route::Route(&invoker)
                .forget_peer(t.endpoint.id())
                .await;
            anyhow::ensure!(
                b_calls.load(Ordering::Acquire) == 0 && b.inbox.lock().unwrap().is_empty(),
                "impostor dispatched during restored target call"
            );
            anyhow::ensure!(
                t_calls.load(Ordering::Acquire) == usize::from(target == "collaboration-direct")
                    && t.inbox.lock().unwrap().len() == usize::from(target == DID_MESSAGE_TARGET),
                "restored dispatch counts"
            );
            Ok(())
        }
        .await;
        for node in nodes {
            node.shutdown().await;
        }
        result.unwrap();
    }
}
