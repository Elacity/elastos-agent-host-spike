//! One listener and one provider registry per managed Runtime generation.
use super::super::{carrier_peer_attestation_exchange_config_from_env, start_carrier_plane};
use super::{events, proxy, ManagedStartup};
use anyhow::{ensure, Context, Result};
use elastos_runtime::capability::CapabilityManager;
use elastos_runtime::provider::{Provider, ProviderRegistry};
use elastos_server::carrier::{
    configured_carrier_bind_addr, CarrierAvailabilityProvider, CarrierGossipProvider,
    CarrierRuntimeService,
};
use elastos_server::collaboration_startup::{
    load_and_accept_collaboration_startup_configuration, start_collaboration_runtime_service,
    CollaborationStartupConfiguration,
};
use elastos_server::content::ContentProvider;
use elastos_server::managed::{CarrierEvent, CarrierStatus};
use elastos_server::provider_claims::{self, ClaimOwner};
use std::{future::Future, sync::Arc};
use tokio::{io::BufReader, net::UnixStream};

// Leave both restores dormant when the verified external helper owns
// availability. Local objects need the built-in route to be ready first.
async fn install_availability(
    registry: &ProviderRegistry,
    holders: impl Future<Output = Arc<dyn Provider>>,
    objects: impl Future<Output = ()>,
) -> Result<bool> {
    if registry
        .sub_provider_schemes()
        .await
        .iter()
        .any(|s| s == "availability")
    {
        return Ok(false);
    }
    registry
        .register_sub_provider("availability", holders.await)
        .await?;
    objects.await;
    Ok(true)
}

struct Collaboration {
    signer: elastos_runtime::signature::SigningKey,
    config: CollaborationStartupConfiguration,
    manager: Arc<CapabilityManager>,
}

impl ManagedStartup {
    pub(in crate::server_infra) async fn serve_carrier(
        self,
        registry: Arc<ProviderRegistry>,
        content: Option<&ContentProvider>,
        manager: Arc<CapabilityManager>,
    ) -> Result<()> {
        let mut channel = self.endpoint.accept_carrier().await?;
        let (signer, did) = elastos_identity::load_existing_did(&self.root)?;
        ensure!(did == self.did, "installed identity changed");
        let bind = configured_carrier_bind_addr(&self.root)?;
        let config = load_and_accept_collaboration_startup_configuration(&self.root)?;
        ensure!(
            !registry.carrier_invoker_registered().await,
            "Carrier already started"
        );
        let collaboration = Collaboration {
            signer,
            config,
            manager,
        };
        #[cfg(all(test, debug_assertions))]
        if let Some(peer) = super::super::managed_tests::collaboration::pending_peer() {
            return self
                .run_collaboration(&mut channel, &registry, collaboration, peer, None)
                .await;
        }
        let started = start_carrier_plane(
            &registry,
            &collaboration.signer,
            &did,
            &self.root,
            bind,
            &collaboration.config.community_bootstrap_node_ids(),
        )
        .await;
        let event = |status| CarrierEvent {
            runtime: self.runtime,
            status,
        };
        let node = match started {
            Ok(node) => node,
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
            registry.register_sub_provider("peer", gossip.clone()).await?;
            peer = true;
            let holders = async {
                let provider = Arc::new(
                    CarrierAvailabilityProvider::with_provider_registry_data_dir_and_peer_attestation_exchange_config(
                        state,
                        Arc::downgrade(&registry),
                        self.root.clone(),
                        carrier_peer_attestation_exchange_config_from_env(),
                    ),
                );
                provider.restore_persisted_local_holder_announcements().await;
                provider as Arc<dyn Provider>
            };
            let objects = async {
                if let Some(content) = content {
                    content.restore_complete_local_objects().await;
                }
            };
            availability = install_availability(&registry, holders, objects).await?;
            #[cfg(test)]
            super::super::managed_tests::carrier::observe(&service, &registry).await;
            self.run_collaboration(&mut channel, &registry, collaboration, gossip, Some(&service)).await
        }.await;
        // Close the endpoint shared with the invoker before retiring the
        // generation. An external availability claim belongs to its own helper.
        let stopped = service.shutdown().await;
        let withdrawn = if availability {
            registry.unregister_sub_provider("availability").await
        } else {
            Ok(())
        };
        if peer {
            registry.unregister_sub_provider("peer").await?;
        }
        withdrawn?;
        stopped?;
        result
    }

    async fn run_collaboration(
        &self,
        channel: &mut BufReader<UnixStream>,
        registry: &Arc<ProviderRegistry>,
        collaboration: Collaboration,
        gossip: Arc<dyn Provider>,
        carrier: Option<&CarrierRuntimeService>,
    ) -> Result<()> {
        // One private registry per generation. Check ownership before startup
        // so even a partially registered service can be withdrawn safely.
        const CLAIMS: [&str; 4] = [
            "collaboration",
            "collaboration-direct",
            "collaboration-profile",
            "collaboration-custody",
        ];
        const TARGETS: [&str; 3] = [
            "collaboration.shared",
            "collaboration.history",
            "collaboration.link.status",
        ];
        let routes = registry.sub_provider_schemes().await;
        for name in CLAIMS {
            ensure!(
                !registry.has_provider(name).await && !routes.iter().any(|s| s == name),
                "collaboration route occupied"
            );
        }
        for target in TARGETS {
            ensure!(
                !registry
                    .has_runtime_provider_target_registration(target)
                    .await,
                "collaboration target occupied"
            );
        }
        let result = async {
            let mut service = start_collaboration_runtime_service(
                &self.root,
                collaboration.signer,
                collaboration.config,
                Some(gossip),
                registry.clone(),
                Some(collaboration.manager),
            )
            .await?;
            if let (Some(service), Some(carrier)) = (&service, carrier) {
                service.configure_browser_exit_carrier(carrier).await;
            }
            let delivery = events::publish(
                channel,
                self.runtime,
                self.did.clone(),
                service.as_ref(),
                carrier,
            )
            .await;
            if let Some(service) = &mut service {
                let stopped = service.shutdown().await;
                #[cfg(all(test, debug_assertions))]
                let stopped = super::super::managed_tests::collaboration::shutdown_result(stopped);
                stopped?;
            }
            delivery
        }
        .await;
        // History and the private message providers retain the registry.
        // Break these cycles before the caller closes the Carrier endpoint.
        let mut cleanup = Ok(());
        for target in TARGETS {
            cleanup = cleanup.and(registry.unregister_runtime_provider_target(target).await);
        }
        for name in CLAIMS {
            if name != "collaboration" {
                cleanup = cleanup.and(registry.unregister_sub_provider(name).await);
            }
            cleanup = cleanup
                .and(provider_claims::unregister(registry, &ClaimOwner::Builtin(name), name).await);
        }
        cleanup?;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_infra::{
        managed::Endpoint,
        managed_tests::{admit, fixture_capabilities, HOME, LIMIT, RUNTIME},
        register_content_plane,
    };
    use elastos_server::{documents::DocumentsProvider, managed::CarrierOpen};
    use std::{cell::Cell, fs, num::NonZeroU64, os::unix::net::UnixStream, path::Path};
    use tokio::time::timeout;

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
                .serve_carrier(registry.clone(), None, fixture_capabilities())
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
                startup.serve_carrier(registry.clone(), None, fixture_capabilities()),
                client.follow_carrier(HOME)
            )
        })
        .await
        .unwrap();
        served.unwrap();
        assert_eq!(event.unwrap(), None);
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
                assert!(registry.sub_provider_schemes().await.is_empty());
                assert_eq!(calls.replace(1), 0);
                provider() as Arc<dyn Provider>
            };
            let objects = async {
                assert_eq!(registry.sub_provider_schemes().await, ["availability"]);
                assert_eq!(calls.replace(2), 1);
            };
            assert_eq!(
                install_availability(&registry, holders, objects)
                    .await
                    .unwrap(),
                !external
            );
            assert_eq!(calls.get(), if external { 0 } else { 2 });
            assert_eq!(registry.sub_provider_schemes().await, ["availability"]);
        }
    }

    #[tokio::test]
    async fn carrier_disconnect_retires_only_the_local_routes() {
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
                assert_eq!(
                    client.follow_carrier(HOME).await.unwrap().as_ref(),
                    Some(&did)
                );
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
                drop(client);
            };
            let (served, ()) = timeout(LIMIT, async {
                tokio::join!(
                    startup.serve_carrier(registry.clone(), Some(&content), fixture_capabilities()),
                    inspect
                )
            })
            .await
            .unwrap();
            served.unwrap();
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
