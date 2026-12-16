//! One listener and one provider registry per managed Runtime generation.
use super::super::{carrier_peer_attestation_exchange_config_from_env, start_carrier_plane};
use super::{proxy, ManagedStartup};
use anyhow::{ensure, Context, Result};
use elastos_runtime::provider::{Provider, ProviderCarrierInvoker, ProviderRegistry};
use elastos_server::carrier::{
    configured_carrier_bind_addr, CarrierAvailabilityProvider, CarrierGossipProvider,
    CarrierRuntimeService,
};
use elastos_server::collaboration_startup::load_and_accept_collaboration_startup_configuration;
use elastos_server::content::ContentProvider;
use elastos_server::managed::{CarrierEvent, CarrierStatus};
use std::{future::Future, sync::Arc};
use tokio::io::{AsyncReadExt, BufReader};

// Leave both restores dormant when the verified external helper owns
// availability. Local objects need the built-in route to be ready first.
async fn install_availability(
    registry: &ProviderRegistry,
    provider: Arc<dyn Provider>,
    holders: impl Future<Output = ()>,
    objects: impl Future<Output = ()>,
) -> Result<Option<impl Future<Output = ()>>> {
    if registry
        .sub_provider_schemes()
        .await
        .iter()
        .any(|s| s == "availability")
    {
        return Ok(None);
    }
    registry
        .register_sub_provider("availability", provider)
        .await?;
    Ok(Some(async move {
        holders.await;
        objects.await;
    }))
}

impl ManagedStartup {
    pub(in crate::server_infra) async fn serve_carrier(
        self,
        registry: Arc<ProviderRegistry>,
        content: Option<&ContentProvider>,
    ) -> Result<()> {
        let mut channel = self.endpoint.accept_carrier().await?;
        let _owner = registry
            .try_claim_carrier()
            .context("Carrier already started")?;
        let (signer, did) = elastos_identity::load_existing_did(&self.root)?;
        ensure!(did == self.did, "installed identity changed");
        let bind = configured_carrier_bind_addr(&self.root)?;
        let config = load_and_accept_collaboration_startup_configuration(&self.root)?;
        ensure!(
            !registry.carrier_invoker_registered().await,
            "Carrier already started"
        );
        #[cfg(test)]
        if let Ok(gate) = tests::BIND_GATE.try_with(Arc::clone) {
            gate.0.notify_one();
            gate.1.notified().await;
        }
        let started = start_carrier_plane(
            &registry,
            &signer,
            &did,
            &self.root,
            bind,
            &config.community_bootstrap_node_ids(),
        )
        .await;
        drop(signer);
        let event = |status| CarrierEvent {
            runtime: self.runtime,
            status,
        };
        let (node, invoker) = match started {
            Ok(started) => started,
            Err(e) if bind.is_some() => {
                // Preserve the local bind cause even if Home already disconnected.
                let _ = proxy::send(channel.get_mut(), event(CarrierStatus::Failed)).await;
                return Err(e).context("Configured Carrier listener could not start");
            }
            Err(e) => {
                tracing::warn!("Carrier node failed: {e:#}");
                return proxy::send(channel.get_mut(), event(CarrierStatus::Unavailable)).await;
            }
        };

        let gossip = Arc::new(CarrierGossipProvider::new(node.gossip_state.clone()));
        let state = node.gossip_state.clone();
        let mut service = CarrierRuntimeService::new(node);
        let mut peer = false;
        let mut availability = false;
        let result = async {
            registry.register_sub_provider("peer", gossip).await?;
            peer = true;
            let provider = Arc::new(
                CarrierAvailabilityProvider::with_provider_registry_data_dir_and_peer_attestation_exchange_config(
                    state,
                    Arc::downgrade(&registry),
                    self.root.clone(),
                    carrier_peer_attestation_exchange_config_from_env(),
                ),
            );
            let restore = install_availability(
                &registry,
                provider.clone(),
                provider.restore_persisted_local_holder_announcements(),
                async {
                    if let Some(content) = content {
                        content.restore_complete_local_objects().await;
                    }
                },
            ).await?;
            availability = restore.is_some();
            #[cfg(test)]
            super::super::managed_tests::carrier::observe(&service, &registry).await;
            follow_session(channel, event(CarrierStatus::Online { did }), restore).await
        }.await;
        finish_carrier(
            &registry,
            &invoker,
            service.shutdown(),
            peer,
            availability,
            result,
        )
        .await
    }
}

// Restore only while Home is connected. Dropping the losing future stops
// the work before the registry or endpoint can be reused by a new session.
async fn follow_session(
    mut channel: BufReader<tokio::net::UnixStream>,
    ready: CarrierEvent,
    restore: Option<impl Future<Output = ()>>,
) -> Result<()> {
    proxy::send(channel.get_mut(), ready).await?;
    let mut byte = [0];
    let read = channel.read(&mut byte);
    tokio::pin!(read);
    let count = match restore {
        Some(work) => tokio::select! {
            biased;
            result = &mut read => result?,
            () = work => read.await?,
        },
        None => read.await?,
    };
    ensure!(count == 0, "unexpected Carrier request");
    Ok(())
}

async fn finish_carrier(
    registry: &ProviderRegistry,
    invoker: &Arc<dyn ProviderCarrierInvoker>,
    shutdown: impl Future<Output = Result<()>>,
    peer: bool,
    availability: bool,
    mut result: Result<()>,
) -> Result<()> {
    // Refuse new calls even if startup failed before claiming either route.
    registry.clear_carrier_invoker(invoker).await;
    let mut record = |cleanup: Result<()>| {
        if let Err(error) = cleanup {
            if result.is_ok() {
                result = Err(error);
            } else {
                tracing::warn!("Additional Carrier cleanup failure: {error:#}");
            }
        }
    };
    record(shutdown.await.context("Carrier shutdown failed"));
    for (route, owned) in [("availability", availability), ("peer", peer)] {
        if owned {
            record(
                registry
                    .unregister_sub_provider(route)
                    .await
                    .with_context(|| format!("Failed to remove Carrier route {route}")),
            );
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_infra::{
        managed::Endpoint,
        managed_tests::{admit, carrier::in_direct_runtime, HOME, LIMIT, RUNTIME},
        register_content_plane,
    };
    use elastos_runtime::provider::{
        ProviderCarrierRoute, ProviderInvocation, ProviderInvocationTransport, ProviderTransfer,
    };
    use elastos_server::{
        carrier::CarrierProviderInvoker, documents::DocumentsProvider, managed::CarrierOpen,
    };
    use std::{cell::Cell, fs, num::NonZeroU64, os::unix::net::UnixStream, path::Path};
    use tokio::{sync::Notify, time::timeout};

    // Pause only the first call between its registry check and binding.
    // The competing call must be refused even before an invoker exists.
    tokio::task_local! {
        pub(super) static BIND_GATE: Arc<(Notify, Notify)>;
    }

    fn pair(root: &Path) -> (ManagedStartup, Endpoint) {
        let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
        let (stream, peer) = UnixStream::pair().unwrap();
        (
            admit(root, &did, stream).unwrap(),
            Endpoint {
                peer: RUNTIME,
                stream: peer,
            },
        )
    }

    #[tokio::test]
    async fn concurrent_carrier_start_cannot_replace_the_owner() {
        if !in_direct_runtime(
            module_path!(),
            "concurrent_carrier_start_cannot_replace_the_owner",
        ) {
            return;
        }
        race_carrier_starts(true).await;
    }

    #[tokio::test]
    async fn concurrent_carrier_start_is_refused_even_before_a_failed_bind() {
        if in_direct_runtime(
            module_path!(),
            "concurrent_carrier_start_is_refused_even_before_a_failed_bind",
        ) {
            race_carrier_starts(false).await;
        }
    }

    async fn race_carrier_starts(bind: bool) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let config = if bind {
            "carrier_bind_addr = '127.0.0.1:0'"
        } else {
            // A relay with an ephemeral port fails locally before socket I/O.
            "carrier_relay_bind_addr = '127.0.0.1:0'"
        };
        fs::write(root.join("config.toml"), config).unwrap();
        let (owner, home) = pair(root);
        let (retry, other) = pair(root);
        let registry = Arc::new(ProviderRegistry::new());
        let gate = Arc::new((Notify::new(), Notify::new()));
        // Keep the two startup futures off the test thread's stack.
        let first = BIND_GATE.scope(
            gate.clone(),
            Box::pin(owner.serve_carrier(registry.clone(), None)),
        );
        let race = async {
            gate.0.notified().await;
            let mut channel = other.chain_stream().unwrap();
            proxy::send(channel.get_mut(), CarrierOpen::Carrier { home: HOME })
                .await
                .unwrap();
            let error = Box::pin(retry.serve_carrier(registry.clone(), None))
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "Carrier already started");
            gate.1.notify_one();
        };
        let inspect = async {
            let session = home.follow_carrier(HOME).await?;
            if !bind {
                assert!(session.is_none());
                return Ok::<_, anyhow::Error>(());
            }
            let session = session.unwrap();
            assert!(registry.carrier_invoker_registered().await);
            let status = registry
                .send_raw("availability", &serde_json::json!({"op":"status"}))
                .await
                .unwrap();
            assert_eq!(status["data"]["node_did"], session.did);
            drop(session);
            Ok(())
        };
        let (result, (), inspected) = timeout(LIMIT, async { tokio::join!(first, race, inspect) })
            .await
            .unwrap();
        result.unwrap();
        inspected.unwrap();
        assert!(registry.try_claim_carrier().is_some());
        assert!(!registry.carrier_invoker_registered().await);
        assert!(registry.sub_provider_schemes().await.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn carrier_home_accepts_delayed_local_readiness() {
        let dir = tempfile::tempdir().unwrap();
        let (startup, client) = pair(dir.path());
        let respond = async {
            let mut channel = startup.endpoint.accept_carrier().await.unwrap();
            tokio::time::advance(LIMIT * 2).await;
            tokio::task::yield_now().await;
            proxy::send(
                channel.get_mut(),
                CarrierEvent {
                    runtime: RUNTIME,
                    status: CarrierStatus::Online {
                        did: startup.did.clone(),
                    },
                },
            )
            .await
        };
        let (sent, session) = tokio::join!(respond, client.follow_carrier(HOME));
        assert_eq!(session.unwrap().unwrap().did, startup.did);
        sent.unwrap();
    }

    #[tokio::test]
    async fn carrier_starts_without_a_relay_reply() {
        const FIXTURE: &str = "ELASTOS_TEST_OFFLINE_CARRIER";
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        if std::env::var_os(FIXTURE).is_none() {
            let (_, module) = module_path!().split_once("::").unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .env_clear()
                .env(FIXTURE, "1")
                .env("HOME", root)
                .env("XDG_DATA_HOME", root)
                .env("ELASTOS_CARRIER_MDNS", "0")
                .env("ELASTOS_CARRIER_NETWORK", "relay")
                .env("ELASTOS_RELAY_URL", "https://127.0.0.1:1")
                .env("ELASTOS_RELAY_SPKI_SHA256", "00".repeat(32))
                .args([
                    "--exact",
                    &format!("{module}::carrier_starts_without_a_relay_reply"),
                    "--nocapture",
                ])
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{output:?}"
            );
            return;
        }
        fs::write(
            root.join("config.toml"),
            "carrier_bind_addr = '127.0.0.1:0'",
        )
        .unwrap();
        let (startup, client) = pair(root);
        let did = startup.did.clone();
        let registry = Arc::new(ProviderRegistry::new());
        let inspect = async {
            let session = timeout(LIMIT / 2, client.follow_carrier(HOME))
                .await??
                .context("offline listener unavailable")?;
            assert_eq!(session.did, did);
            assert!(registry.carrier_invoker_registered().await);
            for request in [
                serde_json::json!({"op": "get_ticket", "shared": true}),
                serde_json::json!({"op": "get_ticket", "exported": true}),
                serde_json::json!({"op": "get_ticket"}),
            ] {
                let error = registry.send_raw("peer", &request).await.unwrap_err();
                assert!(error.to_string().contains("relay address"), "{error}");
            }
            drop(session);
            Ok::<_, anyhow::Error>(())
        };
        let (served, inspected) =
            tokio::join!(startup.serve_carrier(registry.clone(), None), inspect);
        served.unwrap();
        inspected.unwrap();
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn carrier_starts_with_a_saved_object_while_import_is_pending() {
        use serde_json::Value;
        if !in_direct_runtime(
            module_path!(),
            "carrier_starts_with_a_saved_object_while_import_is_pending",
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("config.toml"),
            "carrier_bind_addr = '127.0.0.1:0'",
        )
        .unwrap();
        let (startup, client) = pair(root);
        let registry = Arc::new(ProviderRegistry::new());
        let content = register_content_plane(&registry, root).await.unwrap();
        let probe = saved_object_with_pending_import(root, &registry).await;
        let inspect = async {
            let mut reader = BufReader::new(probe);
            let session = client
                .follow_carrier(HOME)
                .await?
                .context("listener unavailable")?;
            let import: Value =
                serde_json::from_slice(&proxy::line(&mut reader).await.unwrap()).unwrap();
            assert_eq!(import["op"], "runtime_add_local_object");
            assert!(registry.carrier_invoker_registered().await);
            // Disconnect while the importer still has no reply.
            drop(session);
            Ok::<_, anyhow::Error>(reader)
        };
        let (served, inspected) = timeout(LIMIT, async {
            tokio::join!(
                startup.serve_carrier(registry.clone(), Some(&content)),
                inspect
            )
        })
        .await
        .unwrap();
        served.unwrap();
        inspected.unwrap();
        assert!(!registry.carrier_invoker_registered().await);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    async fn saved_object_with_pending_import(
        root: &Path,
        registry: &ProviderRegistry,
    ) -> tokio::io::DuplexStream {
        use elastos_runtime::provider::{CapsuleProvider, ProviderBridge};
        use serde_json::json;
        use sha2::Digest;
        let saved = root.join("held-object");
        fs::create_dir(&saved).unwrap();
        let body = b"saved";
        let digest = format!("{:x}", sha2::Sha256::digest(body));
        fs::write(saved.join("index.md"), body).unwrap();
        fs::write(
            saved.join(elastos_server::content::CONTENT_OBJECT_MANIFEST_PATH),
            json!({
                "schema":"elastos.content.object.manifest/v1", "kind":"directory",
                "content_digest":format!("sha256:{digest}"),
                "files":[{"path":"index.md", "sha256":digest, "size":body.len()}]
            })
            .to_string(),
        )
        .unwrap();
        let (io, probe) = tokio::io::duplex(8192);
        let (input, output) = tokio::io::split(io);
        let bridge = ProviderBridge::from_io(BufReader::new(input), output);
        registry
            .register_sub_provider(
                "ipfs",
                Arc::new(CapsuleProvider::with_scheme(Arc::new(bridge), "ipfs")),
            )
            .await
            .unwrap();
        probe
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn home_can_disconnect_during_a_saved_object_import() {
        let dir = tempfile::tempdir().unwrap();
        let (startup, client) = pair(dir.path());
        let registry = Arc::new(ProviderRegistry::new());
        let content = register_content_plane(&registry, dir.path()).await.unwrap();
        let mut reader =
            BufReader::new(saved_object_with_pending_import(dir.path(), &registry).await);
        let server = async {
            let channel = startup.endpoint.accept_carrier().await?;
            let restore = install_availability(
                &registry,
                content.clone(),
                async {},
                content.restore_complete_local_objects(),
            )
            .await?;
            let ready = CarrierEvent {
                runtime: RUNTIME,
                status: CarrierStatus::Online {
                    did: startup.did.clone(),
                },
            };
            follow_session(channel, ready, restore).await
        };
        let home = async {
            let session = client.follow_carrier(HOME).await.unwrap().unwrap();
            assert_eq!(session.did, startup.did);
            let import: serde_json::Value =
                serde_json::from_slice(&proxy::line(&mut reader).await.unwrap()).unwrap();
            assert_eq!(import["op"], "runtime_add_local_object");
            drop(session);
        };
        let (served, ()) = timeout(LIMIT, async { tokio::join!(server, home) })
            .await
            .unwrap();
        served.unwrap();
    }

    #[tokio::test]
    async fn carrier_refuses_wrong_generation_and_changed_identity_before_binding() {
        for case in ["stale", "missing", "changed"] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let (startup, client) = pair(root);
            let registry = Arc::new(ProviderRegistry::new());
            let key = root.join("identity/device.key");
            fs::remove_file(&key).unwrap();
            let mut home = HOME;
            if case == "stale" {
                home.generation = NonZeroU64::new(2).unwrap();
            } else if case == "changed" {
                elastos_identity::load_or_create_did(root).unwrap();
            }
            let mut channel = client.chain_stream().unwrap();
            proxy::send(channel.get_mut(), CarrierOpen::Carrier { home })
                .await
                .unwrap();
            let error = startup
                .serve_carrier(registry.clone(), None)
                .await
                .unwrap_err();
            match case {
                "stale" => assert_eq!(error.to_string(), "wrong Carrier peer"),
                "changed" => assert_eq!(error.to_string(), "installed identity changed"),
                _ => assert!(!key.exists()),
            }
            assert!(!registry.carrier_invoker_registered().await);
            assert!(registry.sub_provider_schemes().await.is_empty());
        }
    }

    #[tokio::test]
    async fn optional_failure_warns_and_disables_carrier() {
        if !in_direct_runtime(
            module_path!(),
            "optional_failure_warns_and_disables_carrier",
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (startup, client) = pair(root);
        // A rejected relay configuration fails inside start_carrier_plane
        // before opening a socket, with no configured listener.
        fs::write(
            root.join("config.toml"),
            "carrier_relay_bind_addr = '127.0.0.1:0'",
        )
        .unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let log = root.join("warnings");
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .with_writer(std::sync::Mutex::new(fs::File::create(&log).unwrap()))
            .finish();
        let _guard = crate::isolated_test_subscriber::with_isolated_test_subscriber(subscriber);
        let (served, event) = timeout(LIMIT, async {
            tokio::join!(
                startup.serve_carrier(registry.clone(), None),
                client.follow_carrier(HOME)
            )
        })
        .await
        .unwrap();
        served.unwrap();
        assert!(event.unwrap().is_none());
        let warning = fs::read_to_string(log).unwrap();
        assert!(
            warning.contains("Carrier node failed: Carrier relay requires"),
            "{warning}"
        );
        assert!(!registry.carrier_invoker_registered().await);
        assert!(registry.sub_provider_schemes().await.is_empty());
        for scheme in ["peer", "availability"] {
            assert!(registry
                .send_raw(scheme, &serde_json::json!({"op":"status"}))
                .await
                .is_err());
        }
    }

    #[tokio::test]
    async fn availability_override_suppresses_both_restores_otherwise_once_in_order() {
        for external in [false, true] {
            let registry = ProviderRegistry::new();
            let dir = tempfile::tempdir().unwrap();
            let provider = || {
                Arc::new(DocumentsProvider::new(
                    dir.path().to_owned(),
                    std::sync::Weak::new(),
                ))
            };
            if external {
                registry
                    .register_sub_provider("availability", provider())
                    .await
                    .unwrap();
            }
            let calls = Cell::new(0);
            let holders = async {
                assert_eq!(registry.sub_provider_schemes().await, ["availability"]);
                assert_eq!(calls.replace(1), 0);
            };
            let objects = async {
                assert_eq!(registry.sub_provider_schemes().await, ["availability"]);
                assert_eq!(calls.replace(2), 1);
            };
            let restore = install_availability(&registry, provider(), holders, objects)
                .await
                .unwrap();
            assert_eq!(restore.is_some(), !external);
            assert_eq!(calls.get(), 0, "registration must not wait for restore");
            if let Some(restore) = restore {
                restore.await;
            }
            assert_eq!(calls.get(), if external { 0 } else { 2 });
            assert_eq!(registry.sub_provider_schemes().await, ["availability"]);
        }
    }

    async fn assert_carrier_call_refused(registry: &ProviderRegistry, did: &str) {
        let error = registry
            .invoke_provider(ProviderInvocation {
                source: "content-provider".into(),
                target: "content".into(),
                op: "fetch".into(),
                request: serde_json::json!({"op":"fetch"}),
                transfer: ProviderTransfer::Bytes,
                range: None,
                progress: None,
                transport: ProviderInvocationTransport::Carrier(ProviderCarrierRoute::PeerDid {
                    peer_did: did.into(),
                    timeout_ms: Some(500),
                    reply_wait_ms: Some(500),
                }),
            })
            .await
            .expect_err("a retired Carrier must refuse dispatch");
        assert!(
            error
                .to_string()
                .contains("requires registered Carrier invoker"),
            "{error}"
        );
        assert!(!registry.carrier_invoker_registered().await);
    }

    #[tokio::test]
    async fn carrier_channel_disconnect_refuses_the_next_call() {
        let dir = tempfile::tempdir().unwrap();
        let (startup, client) = pair(dir.path());
        let registry = ProviderRegistry::new();
        let owner: Arc<dyn ProviderCarrierInvoker> = Arc::new(CarrierProviderInvoker::new());
        registry.set_carrier_invoker(owner.clone()).await;
        assert!(registry.carrier_invoker_registered().await);
        timeout(LIMIT, async {
            let ready = CarrierEvent {
                runtime: RUNTIME,
                status: CarrierStatus::Online {
                    did: startup.did.clone(),
                },
            };
            let serve = async {
                let channel = startup.endpoint.accept_carrier().await?;
                follow_session(channel, ready, Some(std::future::pending())).await
            };
            let close = async {
                let session = client.follow_carrier(HOME).await.unwrap().unwrap();
                assert_eq!(session.did, startup.did);
                drop(session);
            };
            let (result, ()) = tokio::join!(serve, close);
            finish_carrier(&registry, &owner, async { Ok(()) }, false, false, result).await
        })
        .await
        .unwrap()
        .unwrap();
        assert_carrier_call_refused(&registry, &startup.did).await;
    }

    #[tokio::test]
    async fn stale_carrier_cleanup_preserves_the_live_invoker() {
        let registry = ProviderRegistry::new();
        let stale: Arc<dyn ProviderCarrierInvoker> = Arc::new(CarrierProviderInvoker::new());
        let live: Arc<dyn ProviderCarrierInvoker> = Arc::new(CarrierProviderInvoker::new());
        registry.set_carrier_invoker(stale.clone()).await;
        registry.set_carrier_invoker(live.clone()).await;
        finish_carrier(&registry, &stale, async { Ok(()) }, false, false, Ok(()))
            .await
            .unwrap();
        assert!(registry.carrier_invoker_registered().await);
        registry.clear_carrier_invoker(&live).await;
        assert!(!registry.carrier_invoker_registered().await);
    }

    #[tokio::test]
    async fn failed_carrier_start_retires_invoker_before_shutdown() {
        let registry = ProviderRegistry::new();
        let owner: Arc<dyn ProviderCarrierInvoker> = Arc::new(CarrierProviderInvoker::new());
        registry.set_carrier_invoker(owner.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (_, did) = elastos_identity::load_or_create_did(dir.path()).unwrap();
        let shutdown = async {
            assert_carrier_call_refused(&registry, &did).await;
            anyhow::bail!("shutdown failed")
        };
        let result = Err(anyhow::anyhow!("startup failed"));
        let error = finish_carrier(&registry, &owner, shutdown, false, false, result)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "startup failed");
    }

    #[tokio::test]
    async fn carrier_peer_conflict_retires_invoker_and_preserves_peer() {
        if !in_direct_runtime(
            module_path!(),
            "carrier_peer_conflict_retires_invoker_and_preserves_peer",
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (startup, client) = pair(root);
        let did = startup.did.clone();
        fs::write(
            root.join("config.toml"),
            "carrier_bind_addr = '127.0.0.1:0'",
        )
        .unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let content = register_content_plane(&registry, root).await.unwrap();
        registry
            .register_sub_provider("peer", content.clone())
            .await
            .unwrap();
        let mut channel = client.chain_stream().unwrap();
        proxy::send(channel.get_mut(), CarrierOpen::Carrier { home: HOME })
            .await
            .unwrap();
        let error = timeout(LIMIT, startup.serve_carrier(registry.clone(), None))
            .await
            .unwrap()
            .unwrap_err();
        assert!(
            error.to_string().contains("'peer' is already registered"),
            "{error:#}"
        );
        assert_carrier_call_refused(&registry, &did).await;
        let peer = registry
            .registration_for_uri("elastos://peer/status")
            .await
            .unwrap();
        assert_eq!(peer.provider, content.name());
    }

    #[tokio::test]
    async fn carrier_disconnect_retires_only_the_local_routes() {
        if !in_direct_runtime(
            module_path!(),
            "carrier_disconnect_retires_only_the_local_routes",
        ) {
            return;
        }
        for external in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let (startup, client) = pair(root);
            let addr = std::net::UdpSocket::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap();
            fs::write(
                root.join("config.toml"),
                format!("carrier_bind_addr = '{addr}'"),
            )
            .unwrap();
            let did = startup.did.clone();
            let registry = Arc::new(ProviderRegistry::new());
            let content = register_content_plane(&registry, root).await.unwrap();
            if external {
                registry
                    .register_sub_provider("availability", content.clone())
                    .await
                    .unwrap();
            }
            let inspect = async {
                let session = client.follow_carrier(HOME).await.unwrap().unwrap();
                assert_eq!(session.did, did);
                assert!(registry.carrier_invoker_registered().await);
                let provider = registry
                    .registration_for_uri("elastos://availability/status")
                    .await
                    .unwrap();
                if external {
                    assert_eq!(provider.provider, content.name());
                } else {
                    assert_eq!(provider.provider, "carrier-availability");
                    let status = registry
                        .send_raw("availability", &serde_json::json!({"op":"status"}))
                        .await
                        .unwrap();
                    assert_eq!(status["data"]["node_did"], did);
                }
                drop(session);
            };
            let (served, ()) = timeout(LIMIT, async {
                tokio::join!(
                    startup.serve_carrier(registry.clone(), Some(&content)),
                    inspect
                )
            })
            .await
            .unwrap();
            served.unwrap();
            assert_carrier_call_refused(&registry, &did).await;
            let claims = registry.sub_provider_schemes().await;
            assert!(!claims.iter().any(|s| s == "peer"));
            assert_eq!(claims.iter().any(|s| s == "availability"), external);
            let retired = Arc::downgrade(&registry);
            drop(registry);
            assert!(retired.upgrade().is_none());
            crate::server_infra::managed_tests::carrier::wait_for_release(addr).await;
        }
    }
}
